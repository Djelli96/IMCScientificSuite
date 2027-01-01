//! Gemeinsame Logik für CSV und Excel: Kopfzeile, Einheitenzeile und Datenbereich
//! in einem Zellraster erkennen.

use std::collections::{HashMap, HashSet};

use crate::data::RawTable;

#[derive(Clone, Debug, PartialEq)]
pub enum Cell {
    Num(f64),
    Text(String),
    Empty,
}

impl Cell {
    fn is_num(&self) -> bool {
        matches!(self, Cell::Num(_))
    }
    fn text(&self) -> String {
        match self {
            Cell::Num(v) => v.to_string(),
            Cell::Text(s) => s.clone(),
            Cell::Empty => String::new(),
        }
    }
}

/// Wandelt ein Zellraster in eine [`RawTable`] um.
pub fn grid_to_table(grid: &[Vec<Cell>]) -> anyhow::Result<RawTable> {
    grid_to_table_with_columns(grid).map(|(table, _)| table)
}

/// Also return the source column indices that survived numeric-column filtering.
pub(super) fn grid_to_table_with_columns(grid: &[Vec<Cell>]) -> anyhow::Result<(RawTable, Vec<usize>)> {
    let is_numeric_row = |row: &Vec<Cell>| {
        let n_num = row.iter().filter(|c| c.is_num()).count();
        let n_filled = row.iter().filter(|c| !matches!(c, Cell::Empty)).count();
        n_num > 0 && n_num * 2 >= n_filled
    };
    let is_empty_row = |row: &Vec<Cell>| row.iter().all(|c| matches!(c, Cell::Empty));

    // Datenbeginn: mehrere numerische Zeilen in Folge. Leere Messzeilen unterbrechen sie nicht.
    let data_start = (0..grid.len())
        .find(|&r| is_numeric_row(&grid[r]) && grid[r..].iter().filter(|row| !is_empty_row(row)).take(5).all(is_numeric_row))
        .ok_or_else(|| anyhow::anyhow!(tr!("Kein numerischer Datenbereich gefunden", "No numeric data range found")))?;

    // Spaltenanzahl = häufigste Anzahl numerischer Zellen im Datenbereich
    let width = {
        let mut counts = HashMap::new();
        for row in grid[data_start..].iter().take(500).filter(|r| is_numeric_row(r)) {
            let last = row.iter().rposition(|c| !matches!(c, Cell::Empty)).map(|p| p + 1).unwrap_or(0);
            *counts.entry(last).or_insert(0usize) += 1;
        }
        counts.into_iter().max_by_key(|&(w, c)| (c, w)).map(|(w, _)| w).unwrap_or(0)
    };
    anyhow::ensure!(width > 0, tr!("Keine Spalten erkannt", "No columns detected"));
    // Eine selten belegte letzte Messspalte gehört ebenfalls zur Tabelle. Einzelne Zahlen
    // hinter dem Datenraster (z. B. ein Wert in einer Fußnote) verbreitern es dagegen nicht.
    let width = grid[data_start..]
        .iter()
        .filter(|row| is_numeric_row(row))
        .filter(|row| row.iter().take(width).any(Cell::is_num))
        .filter_map(|row| row.iter().rposition(Cell::is_num).map(|p| p + 1))
        .max()
        .unwrap_or(width)
        .max(width);

    // Kopf- und Einheitenzeile oberhalb des Datenbereichs
    let text_rows: Vec<usize> = (0..data_start)
        .rev()
        .filter(|&r| grid[r].iter().any(|c| matches!(c, Cell::Text(_))))
        .take(2)
        .collect();
    let (header_row, unit_row) = match text_rows.as_slice() {
        [a, b, ..] if looks_like_unit_row(&grid[*a]) => (Some(*b), Some(*a)),
        [a, ..] => (Some(*a), None),
        [] => (None, None),
    };

    let mut headers = Vec::with_capacity(width);
    let mut units = Vec::with_capacity(width);
    for c in 0..width {
        let raw = header_row.and_then(|r| grid[r].get(c)).map(|c| c.text()).unwrap_or_default();
        let raw = raw.trim().to_string();
        let name = if raw.is_empty() { tr_fmt!("Spalte {}", "Column {}", c + 1) } else { raw };
        let mut unit = unit_row
            .and_then(|r| grid[r].get(c))
            .map(|c| c.text().trim().trim_matches(|ch| matches!(ch, '[' | ']' | '(' | ')' | '"')).trim().to_string())
            .unwrap_or_default();
        if unit.is_empty() {
            unit = bracket_unit(&name).unwrap_or_default();
        }
        headers.push(name);
        units.push(unit);
    }
    // Doppelte Namen umbenennen, ohne vorhandene Namen wie "U (2)" zu belegen.
    let mut reserved: HashSet<_> = headers.iter().cloned().collect();
    let mut occurrences = HashMap::new();
    for header in &mut headers {
        let suffix = occurrences.entry(header.clone()).or_insert(0);
        *suffix += 1;
        if *suffix == 1 {
            continue;
        }
        loop {
            let candidate = format!("{header} ({suffix})");
            if reserved.insert(candidate.clone()) {
                *header = candidate;
                break;
            }
            *suffix += 1;
        }
    }

    let mut columns = vec![Vec::with_capacity(grid.len() - data_start); width];
    for row in &grid[data_start..] {
        for (c, col) in columns.iter_mut().enumerate() {
            col.push(match row.get(c) {
                Some(Cell::Num(v)) => *v,
                _ => f64::NAN,
            });
        }
    }

    // Nicht lesbare Zellen dürfen nicht unbemerkt zu Messlücken werden. Text
    // unterhalb der letzten Messzeile (Fußnoten) zählt nicht dazu.
    let data_end = (data_start..grid.len()).rev().find(|&r| is_numeric_row(&grid[r])).map_or(data_start, |r| r + 1);
    let mut unreadable = vec![(0usize, String::new()); width];
    let mut number_like = vec![false; width];
    for row in &grid[data_start..data_end] {
        for ((cell, (count, example)), like) in row.iter().zip(&mut unreadable).zip(&mut number_like) {
            if let Cell::Text(text) = cell {
                if *count == 0 {
                    *example = text.chars().take(40).collect();
                }
                *count += 1;
                *like |= ambiguous_thousands(text);
            }
        }
    }

    // Reine Textspalten entfernen
    let mut notes = Vec::new();
    let keep: Vec<bool> = columns.iter().map(|c| c.iter().any(|v| v.is_finite())).collect();
    let mut t = RawTable::default();
    let mut retained_columns = Vec::new();
    for i in 0..width {
        // A text column is normal (comments, clock times) unless its header
        // declares a unit or its cells only fail because of their separators.
        let (count, example) = &unreadable[i];
        if *count > 0 && (keep[i] || !units[i].is_empty() || number_like[i]) {
            t.warnings.push(tr_fmt!(
                "Spalte '{}': {count} Zelle(n) im Messbereich nicht als Zahl lesbar (z. B. '{example}') – als fehlend behandelt.",
                "Column '{}': {count} cell(s) in the data range are not readable as numbers (e.g. '{example}'); treated as missing.",
                headers[i]
            ));
        }
        if keep[i] {
            retained_columns.push(i);
            t.headers.push(headers[i].clone());
            t.units.push(units[i].clone());
            t.columns.push(std::mem::take(&mut columns[i]));
        } else {
            notes.push(tr_fmt!(
                "Spalte '{}' enthält keine Zahlen und wurde ausgelassen.",
                "Column '{}' has no numeric data and was skipped.",
                headers[i]
            ));
        }
    }
    if data_start > 0 {
        notes.push(tr_fmt!(
            "{} Kopfzeile(n) erkannt, Daten ab Zeile {}.",
            "Detected {} header row(s); data starts at row {}.",
            data_start,
            data_start + 1
        ));
    }
    t.notes = notes;
    Ok((t, retained_columns))
}

/// `1.234` may be a grouped integer or a decimal number in the other notation.
fn ambiguous_thousands(text: &str) -> bool {
    let digits = text.trim().trim_start_matches(['+', '-']);
    digits
        .split_once(['.', ','])
        .is_some_and(|(integer, rest)| (1..=3).contains(&integer.len()) && rest.len() == 3 && integer.bytes().chain(rest.bytes()).all(|b| b.is_ascii_digit()))
}

fn looks_like_unit_row(row: &[Cell]) -> bool {
    let texts: Vec<String> = row
        .iter()
        .filter_map(|c| if let Cell::Text(s) = c { Some(s.trim().to_string()) } else { None })
        .collect();
    !texts.is_empty()
        && texts.iter().all(|s| {
            crate::data::units::time_unit_to_seconds(s).is_some()
                || (s.len() <= 10 && (s.starts_with('[') || s.chars().all(|c| c.is_alphabetic() || "/^²³µ%°*·-1234".contains(c))))
        })
        && texts.iter().any(|s| {
            let t = s.trim_matches(|c| c == '[' || c == ']');
            crate::data::units::time_unit_to_seconds(t).is_some()
                || crate::data::units::si_prefix_split(t).is_some()
                || matches!(t, "g" | "°C" | "%" | "mm/s" | "rpm" | "1/min")
                || s.starts_with('[')
        })
}

fn bracket_unit(header: &str) -> Option<String> {
    let a = header.rfind('[')?;
    let b = header.rfind(']')?;
    (b > a + 1).then(|| header[a + 1..b].trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: &str) -> Cell {
        Cell::Text(s.into())
    }

    #[test]
    fn header_and_units() {
        let g = vec![
            vec![t("Messung 1")],
            vec![t("Zeit"), t("xl"), t("xr")],
            vec![t("s"), t("V"), t("V")],
            vec![Cell::Num(0.0), Cell::Num(1.0), Cell::Num(2.0)],
            vec![Cell::Num(0.1), Cell::Num(1.5), Cell::Num(2.5)],
        ];
        let tab = grid_to_table(&g).unwrap();
        assert_eq!(tab.headers, ["Zeit", "xl", "xr"]);
        assert_eq!(tab.units, ["s", "V", "V"]);
        assert_eq!(tab.columns[1], vec![1.0, 1.5]);
    }

    #[test]
    fn duplicate_names_do_not_replace_existing_names() {
        let g = vec![vec![t("U"), t("U"), t("U (2)"), t("U")], vec![Cell::Num(1.0); 4], vec![Cell::Num(2.0); 4]];
        let tab = grid_to_table(&g).unwrap();
        assert_eq!(tab.headers, ["U", "U (3)", "U (2)", "U (4)"]);
    }

    #[test]
    fn empty_measurement_rows_do_not_compress_the_timeline() {
        let g = vec![vec![t("U")], vec![Cell::Num(1.0)], vec![Cell::Empty], vec![Cell::Num(5.0)]];
        let tab = grid_to_table(&g).unwrap();
        assert!(tab.columns[0][1].is_nan());
        let ds = tab.to_dataset(&crate::data::TableConfig::default()).unwrap();
        let channel = &ds.channels[0];
        assert_eq!(channel.x_values(), [0.0, 0.001, 0.002]);
        assert_eq!((channel.values[0], channel.values[2]), (1.0, 5.0));
        assert!(channel.values[1].is_nan());
    }

    #[test]
    fn sparse_trailing_data_column_is_preserved() {
        let g = vec![
            vec![t("Zeit"), t("U"), t("I")],
            vec![Cell::Num(0.0), Cell::Num(1.0), Cell::Empty],
            vec![Cell::Num(1.0), Cell::Num(2.0), Cell::Empty],
            vec![Cell::Num(2.0), Cell::Num(3.0), Cell::Num(9.0)],
            vec![Cell::Num(3.0), Cell::Num(4.0), Cell::Empty],
            vec![Cell::Num(4.0), Cell::Num(5.0), Cell::Empty],
            vec![t("Fußnote"), Cell::Empty, Cell::Empty, Cell::Num(12.0)],
        ];
        let tab = grid_to_table(&g).unwrap();
        assert_eq!(tab.headers, ["Zeit", "U", "I"]);
        assert_eq!(tab.columns[2][2], 9.0);
    }
}
