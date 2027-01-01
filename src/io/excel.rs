//! Excel-/ODS-Import: erstes Tabellenblatt mit Daten samt Fortsetzungsblättern.

use std::path::Path;

use calamine::{Data, ExcelDateTime, Range, Reader, open_workbook_auto};

use super::tabular::{Cell, grid_to_table, grid_to_table_with_columns};
use super::text::{missing, parse_num};
use crate::data::{RawTable, units};

pub fn read_excel(path: &Path) -> anyhow::Result<RawTable> {
    let mut wb =
        open_workbook_auto(path).map_err(|e| anyhow::anyhow!(tr_fmt!("Excel-Datei kann nicht geöffnet werden: {e}", "Could not open Excel file: {e}")))?;
    let sheets = wb.sheet_names().to_vec();
    let mut last_err = anyhow::anyhow!(tr!("Arbeitsmappe enthält keine Tabellenblätter", "The workbook has no worksheets"));
    for (position, name) in sheets.iter().enumerate() {
        let range = match wb.worksheet_range(name) {
            Ok(r) => r,
            Err(e) => {
                last_err = anyhow::anyhow!(tr_fmt!("Blatt '{name}': {e}", "Sheet '{name}': {e}"));
                continue;
            }
        };
        let mut first_dates = Vec::new();
        let mut grid = sheet_grid(&range, &mut first_dates);
        drop(range);
        let mut parsed = match grid_to_table_with_columns(&grid) {
            Ok(parsed) => parsed,
            Err(e) => {
                last_err = anyhow::anyhow!(tr_fmt!("Blatt '{name}': {e}", "Sheet '{name}': {e}"));
                continue;
            }
        };

        // Long exports continue on "<name> (2)", "<name> (3)" with the same header.
        let mut read = vec![name.clone()];
        let mut unread = Vec::new();
        for other in &sheets[position + 1..] {
            let continuation = *other == format!("{name} ({})", read.len() + 1);
            let range = match wb.worksheet_range(other) {
                Ok(range) => range,
                // Chart sheets have no cells; only a continuation must be readable.
                Err(_) if !continuation => continue,
                Err(e) => anyhow::bail!(tr_fmt!("Blatt '{other}': {e}", "Sheet '{other}': {e}")),
            };
            // Dates stay relative to the first value of the whole recording.
            let mut dates = first_dates.clone();
            let mut rows = sheet_grid(&range, &mut dates);
            let header = rows
                .iter()
                .zip(&grid)
                .take_while(|(a, b)| a == b && a.iter().any(|c| matches!(c, Cell::Text(_))))
                .count();
            if continuation && header > 0 {
                first_dates = dates;
                grid.extend(rows.drain(header..));
                read.push(other.clone());
            } else if grid_to_table(&rows).is_ok() {
                unread.push(other.clone());
            }
        }

        if read.len() > 1 {
            parsed = grid_to_table_with_columns(&grid)?;
        }
        drop(grid);
        let (mut t, columns) = parsed;
        t.source = path.to_path_buf();
        t.format = "Excel".into();
        for name in read.iter().rev() {
            t.notes.insert(0, tr_fmt!("Tabellenblatt '{name}' gelesen.", "Read worksheet '{name}'."));
        }
        if !unread.is_empty() {
            let names = unread.iter().map(|name| format!("'{name}'")).collect::<Vec<_>>().join(", ");
            t.warnings.push(tr_fmt!(
                "Weitere Tabellenblätter mit Daten wurden nicht gelesen: {names}.",
                "Further worksheets with data were not read: {names}."
            ));
        }
        for (column, source_column) in columns.into_iter().enumerate() {
            let Some(first) = first_dates[source_column] else { continue };
            let header = t.headers[column].clone();
            t.units[column] = "s".into();
            if units::detect_time_unit_in_header(&header).is_some_and(|(_, factor)| factor != 1.0)
                || (first.is_datetime() && !units::looks_like_time_header(&header))
            {
                let number = source_column + 1;
                let base = tr_fmt!("Zeitstempel [s] (Spalte {number})", "Timestamp [s] (column {number})");
                let mut replacement = base.clone();
                let mut suffix = 2;
                while t.headers.contains(&replacement) {
                    replacement = format!("{base} ({suffix})");
                    suffix += 1;
                }
                t.headers[column] = replacement;
            }
            let start = if first.is_datetime() {
                let (year, month, day, hour, minute, seconds, millis) = first.to_ymd_hms_milli();
                format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{seconds:02}.{millis:03}")
            } else {
                let seconds = first.as_f64() * 86_400.0;
                format!("{seconds} s")
            };
            t.notes.push(tr_fmt!(
                "Excel-Spalte '{header}': Sekunden relativ zum ersten Wert ({start}; keine Zeitzone aus der Datei bekannt).",
                "Excel column '{header}': seconds relative to the first value ({start}; no time zone declared in the file)."
            ));
        }
        return Ok(t);
    }
    Err(last_err)
}

/// Convert cells to numbers; `first_dates` holds the reference date per column.
fn sheet_grid(range: &Range<Data>, first_dates: &mut Vec<Option<ExcelDateTime>>) -> Vec<Vec<Cell>> {
    first_dates.resize(first_dates.len().max(range.width()), None);
    range
        .rows()
        .map(|row| {
            row.iter()
                .enumerate()
                .map(|(column, c)| match c {
                    Data::Float(v) => Cell::Num(*v),
                    Data::Int(v) => Cell::Num(*v as f64),
                    Data::Bool(b) => Cell::Num(if *b { 1.0 } else { 0.0 }),
                    Data::String(s) if missing(s) => Cell::Empty,
                    Data::String(s) => parse_num(s, ',')
                        .or_else(|| parse_num(s, '.'))
                        .map(Cell::Num)
                        .unwrap_or_else(|| Cell::Text(s.clone())),
                    Data::DateTime(d) if d.as_f64().is_finite() => {
                        let first = first_dates[column].get_or_insert(*d);
                        Cell::Num((d.as_f64() - first.as_f64()) * 86_400.0)
                    }
                    Data::DateTime(_) => Cell::Empty,
                    Data::Empty => Cell::Empty,
                    other => Cell::Text(other.to_string()),
                })
                .collect()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_xlsxwriter::{Format, Workbook};

    #[test]
    fn excel_timestamp_days_become_relative_seconds() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("time.xlsx");
        let mut workbook = Workbook::new();
        let sheet = workbook.add_worksheet();
        let format = Format::new().set_num_format("yyyy-mm-dd hh:mm:ss");
        sheet.write_string(0, 0, "Text").unwrap();
        sheet.write_string(0, 1, "Datum").unwrap();
        sheet.write_string(0, 2, "Spannung").unwrap();
        for offset in 0..5 {
            let row = offset + 1;
            sheet.write_string(row, 0, "Event").unwrap();
            sheet
                .write_number_with_format(row, 1, 45_000.0 + f64::from(offset) / 86_400.0, &format)
                .unwrap();
            sheet.write_number(row, 2, f64::from(offset)).unwrap();
        }
        workbook.save(&path).unwrap();

        let table = read_excel(&path).unwrap();
        assert_eq!(table.units[0], "s");
        assert_eq!(table.columns[0][0], 0.0);
        assert!(table.notes.iter().any(|line| line.contains("2023-03-15")));
        let dataset = table.to_dataset(&table.suggest_config()).unwrap();
        assert!((dataset.channels[0].sample_rate().unwrap() - 1.0).abs() < 1e-6);
    }
}
