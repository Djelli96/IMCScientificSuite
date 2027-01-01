//! CSV-/TXT-Import mit automatischer Erkennung von Trennzeichen und Dezimalzeichen.
//!
//! Die alte Version trennte gleichzeitig an Komma, Semikolon, Tab und Leerzeichen –
//! deutsche Dezimalzahlen wie `1,23` wurden dadurch in zwei Spalten zerlegt. Hier wird
//! jede Kombination (Trennzeichen × Dezimalzeichen) getestet und die gewählt, bei der
//! die meisten Zellen gültige Zahlen ergeben.

use super::tabular::{Cell, grid_to_table};
use crate::data::RawTable;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Delim {
    Char(char),
    Whitespace,
    Single,
}

pub fn read_text(bytes: &[u8]) -> anyhow::Result<RawTable> {
    let text = decode(bytes);
    let text = text.trim_matches(['\r', '\n']);
    anyhow::ensure!(!text.trim().is_empty(), tr!("Die Datei ist leer", "The file is empty"));
    // Exportierte Kanalnamen können selbst Zeilenumbrüche enthalten. Leere
    // Messzeilen bleiben dagegen als Lücken auf der Zeitachse erhalten.
    let lines: Vec<&str> = if text.contains('"') {
        let (records, unterminated) = split_quoted(text, '\n');
        anyhow::ensure!(!unterminated, tr!("Nicht geschlossenes Anführungszeichen", "Unterminated quoted field"));
        records
    } else {
        text.lines().collect()
    };

    let candidates = [
        (Delim::Char(';'), ','),
        (Delim::Char(';'), '.'),
        (Delim::Char('\t'), ','),
        (Delim::Char('\t'), '.'),
        (Delim::Char(','), '.'),
        // Only quotes can hide a decimal comma from a comma separator.
        (Delim::Char(','), ','),
        (Delim::Whitespace, '.'),
        (Delim::Whitespace, ','),
    ];
    // Stichprobe aus dem Dateiende (dort stehen sicher Daten, kein Kopf)
    let sample: Vec<&str> = lines.iter().rev().filter(|l| !l.trim().is_empty()).take(200).copied().collect();
    let mut best: Option<(usize, Delim, char)> = None;
    for (d, dec) in candidates {
        if (d, dec) == (Delim::Char(','), ',') && !text.contains('"') {
            continue;
        }
        let mut widths = std::collections::HashMap::new();
        let mut numeric = 0usize;
        for l in &sample {
            let fields = split(l, d);
            *widths.entry(fields.len()).or_insert(0usize) += 1;
            numeric += fields.iter().filter(|f| parse_num(f, dec).is_some()).count();
        }
        // Inkonsistente Spaltenzahl bestrafen
        let modal = widths.values().copied().max().unwrap_or(0);
        let score = if modal * 10 >= sample.len() * 9 { numeric } else { numeric / 4 };
        if best.map(|(s, _, _)| score > s).unwrap_or(true) {
            best = Some((score, d, dec));
        }
    }
    // A one-field header with numeric comma-decimal rows is not a two-column
    // table even though counting comma-separated numeric tokens scores higher.
    if let Some((header, data)) = lines.split_first()
        && !data.is_empty()
        && split(header, Delim::Char(',')).len() == 1
        && !header.contains([';', '\t'])
        && parse_num(header, ',').is_none()
        && data.iter().any(|row| row.contains(','))
        && data.iter().all(|row| missing(row.trim()) || parse_num(row, ',').is_some())
    {
        best = Some((data.len(), Delim::Single, ','));
    }
    let (score, delim, mut dec) = best.unwrap();
    anyhow::ensure!(
        score > 0,
        tr!(
            "Keine numerischen Daten gefunden – Format nicht erkannt",
            "No numeric data found; format not recognized"
        )
    );

    // Bei ganzzahligem Dateiende liefert die Stichprobe keine Information
    // zum Dezimalzeichen. Das erste eindeutige Zahlenfeld entscheidet dann.
    if !sample.iter().any(|line| split(line, delim).iter().any(|field| field.contains(['.', ','])))
        && let Some(mark) = lines
            .iter()
            .filter(|line| line.contains(['.', ',']))
            .flat_map(|line| split(line, delim))
            .find_map(|field| ['.', ','].into_iter().find(|&mark| field.contains(mark) && parse_num(field, mark).is_some()))
    {
        dec = mark;
    }

    let grid: Vec<Vec<Cell>> = lines
        .iter()
        .map(|l| {
            split(l, delim)
                .into_iter()
                .map(|f| {
                    let f = f.trim();
                    if missing(f) {
                        Cell::Empty
                    } else if let Some(v) = parse_num(f, dec) {
                        Cell::Num(v)
                    } else {
                        Cell::Text(match f.strip_prefix('"').and_then(|f| f.strip_suffix('"')) {
                            Some(quoted) => quoted.replace("\"\"", "\""),
                            None => f.to_string(),
                        })
                    }
                })
                .collect()
        })
        .collect();
    let mut t = grid_to_table(&grid)?;
    let dname = match delim {
        Delim::Char('\t') => tr!("Tabulator", "tab").to_string(),
        Delim::Char(c) => format!("'{c}'"),
        Delim::Whitespace => tr!("Leerzeichen", "whitespace").to_string(),
        Delim::Single => tr!("keines (eine Spalte)", "none (one column)").to_string(),
    };
    t.notes.insert(
        0,
        tr_fmt!(
            "Trennzeichen {dname}, Dezimalzeichen '{dec}' erkannt.",
            "Detected {dname} separator and '{dec}' decimal mark."
        ),
    );
    Ok(t)
}

pub(super) fn missing(field: &str) -> bool {
    let value = field.trim_matches('"').trim();
    value.is_empty() || value.eq_ignore_ascii_case("nan")
}

fn decode(bytes: &[u8]) -> String {
    for (bom, encoding) in [([0xFF, 0xFE], encoding_rs::UTF_16LE), ([0xFE, 0xFF], encoding_rs::UTF_16BE)] {
        if let Some(payload) = bytes.strip_prefix(&bom) {
            return encoding.decode_without_bom_handling(payload).0.into_owned();
        }
    }
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => encoding_rs::WINDOWS_1252.decode(bytes).0.into_owned(),
    }
}

fn split(line: &str, d: Delim) -> Vec<&str> {
    let delimiter = match d {
        Delim::Char(delimiter) => delimiter,
        Delim::Whitespace => return line.split_whitespace().collect(),
        Delim::Single => return vec![line],
    };
    if !line.contains('"') {
        return line.split(delimiter).collect();
    }
    split_quoted(line, delimiter).0
}

fn split_quoted(line: &str, delimiter: char) -> (Vec<&str>, bool) {
    let mut fields = Vec::new();
    let mut start = 0;
    let mut quoted = false;
    let mut at_start = true;
    let mut chars = line.char_indices().peekable();
    while let Some((i, ch)) = chars.next() {
        if quoted {
            if ch == '"' && chars.next_if(|&(_, next)| next == '"').is_none() {
                quoted = false;
            }
        } else if ch == delimiter {
            fields.push(&line[start..i]);
            start = i + ch.len_utf8();
            at_start = true;
        } else if delimiter == '\n' && matches!(ch, ';' | ',' | '\t') {
            at_start = true;
        } else if at_start && !ch.is_whitespace() {
            quoted = ch == '"';
            at_start = false;
        }
    }
    fields.push(&line[start..]);
    (fields, quoted)
}

/// Zahl mit gegebenem Dezimalzeichen. Tausendertrennzeichen werden nur akzeptiert,
/// wenn sie eindeutig sind: `1.234,5` oder `1.234.567`, nicht aber `1.234`.
pub fn parse_num(s: &str, dec: char) -> Option<f64> {
    let s = s.trim().trim_matches('"').trim();
    if s.is_empty() {
        return None;
    }
    let other = if dec == ',' { '.' } else { ',' };
    let ungrouped = if s.contains(other) { Some(remove_thousands(s, other, dec)?) } else { None };
    let s = ungrouped.as_deref().unwrap_or(s);
    let normalized = if dec == ',' { s.replace(',', ".") } else { s.to_string() };
    let v: f64 = normalized.parse().ok()?;
    v.is_finite().then_some(v)
}

/// Remove strictly grouped separators (1-3 digits, then groups of three). At least
/// a decimal mark or a second separator must rule out a decimal reading.
fn remove_thousands(s: &str, separator: char, dec: char) -> Option<String> {
    let (integer, fraction) = s.split_once(dec).map_or((s, None), |(integer, fraction)| (integer, Some(fraction)));
    let digits = integer.strip_prefix(['+', '-']).unwrap_or(integer);
    let groups: Vec<_> = digits.split(separator).collect();
    let (first, rest) = groups.split_first()?;
    let grouped = (1..=3).contains(&first.len())
        && !first.starts_with('0')
        && rest.iter().all(|group| group.len() == 3)
        && groups.iter().all(|group| group.bytes().all(|b| b.is_ascii_digit()));
    let unambiguous = rest.len() > 1 || (rest.len() == 1 && fraction.is_some());
    (grouped && unambiguous && !fraction.is_some_and(|f| f.contains(separator))).then(|| s.replace(separator, ""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_column_comma_decimals_are_not_split_into_fields() {
        let table = read_text("Spannung [V]\n1,25\n-2,5\n0,75\n".as_bytes()).unwrap();
        assert_eq!(table.headers, ["Spannung [V]"]);
        assert_eq!(table.columns, [vec![1.25, -2.5, 0.75]]);
    }

    #[test]
    fn single_column_blank_and_nan_rows_keep_sample_positions() {
        for text in ["U\n1.25\n\nNaN\n2\n", "U\r\n1,25\r\n\r\nNaN\r\n2\r\n"] {
            let t = read_text(text.as_bytes()).unwrap();
            assert_eq!(t.headers, ["U"]);
            let ds = t.to_dataset(&t.suggest_config()).unwrap();
            let u = &ds.channels[0];
            assert_eq!(u.len(), 4);
            assert_eq!((u.values[0], u.values[3]), (1.25, 2.0));
            assert!(u.values[1].is_nan() && u.values[2].is_nan());
            assert_eq!(u.x_at(3), 0.003);
        }
    }

    #[test]
    fn integer_tail_does_not_hide_fractional_measurements() {
        let csv = format!("Time [s];U\n0;0.25\n{}", "1;9\n".repeat(220));
        let t = read_text(csv.as_bytes()).unwrap();
        assert_eq!(t.columns[1][0], 0.25);
        assert_eq!(t.columns[1].len(), 221);
    }

    #[test]
    fn quoted_multiline_headers_are_one_record() {
        let csv = "\"Strom, \"\"A\"\"\noben: X [s]\",\"Strom, \"\"A\"\"\noben [A]\"\r\n0,1.5\r\n1,2.0\r\n";
        let t = read_text(csv.as_bytes()).unwrap();
        assert_eq!(t.headers, ["Strom, \"A\"\noben: X [s]", "Strom, \"A\"\noben [A]"]);
        assert_eq!(t.columns[1], [1.5, 2.0]);
        assert_eq!(t.declared_time_config().unwrap().time_column, Some(0));
        assert!(read_text(b"\"broken,header\n0,1\n1,2").is_err());
    }

    #[test]
    fn text_loader_accepts_utf16_bom_in_both_byte_orders() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("test.csv");
        let csv = "Zeit [s];Höhe\r\n0;1,5\r\n1;2,5\r\n";
        for (bom, encode) in [([0xFF, 0xFE], u16::to_le_bytes as fn(u16) -> [u8; 2]), ([0xFE, 0xFF], u16::to_be_bytes)] {
            let bytes: Vec<_> = bom.into_iter().chain(csv.encode_utf16().flat_map(encode)).collect();
            std::fs::write(&path, bytes).unwrap();
            let crate::io::Loaded::Table(table) = crate::io::load(&path).unwrap() else {
                panic!("expected text table")
            };
            assert_eq!(table.headers, ["Zeit [s]", "Höhe"]);
            assert_eq!(table.columns[1], [1.5, 2.5]);
        }
    }

    #[test]
    fn german_csv() {
        let csv = "Zeit [ms];xl;xr\r\n0;1,5;2,5\r\n0,5;1,25;-3\r\n1;1;2\r\n1,5;0;0\r\n2;1;1\r\n";
        let t = read_text(csv.as_bytes()).unwrap();
        assert_eq!(t.headers, ["Zeit [ms]", "xl", "xr"]);
        assert_eq!(t.columns[0], vec![0.0, 0.5, 1.0, 1.5, 2.0]);
        assert_eq!(t.columns[1][1], 1.25);
        let cfg = t.suggest_config();
        assert_eq!(cfg.time_column, Some(0));
        assert_eq!(cfg.time_unit_seconds, 1e-3);
    }

    #[test]
    fn english_csv_with_units_row() {
        let csv = "time,acc\ns,g\n0.0,0.1\n0.001,0.2\n0.002,0.3\n0.003,0.1\n0.004,0.0\n";
        let t = read_text(csv.as_bytes()).unwrap();
        assert_eq!(t.units, ["s", "g"]);
        assert_eq!(t.columns[1].len(), 5);
    }

    #[test]
    fn quoted_fields_keep_delimiters_and_escaped_quotes() {
        let csv = "Zeit,\"Strom, Phase \"\"A\"\"\"\n0,1.5\n1,2.0\n";
        let t = read_text(csv.as_bytes()).unwrap();
        assert_eq!(t.headers, ["Zeit", "Strom, Phase \"A\""]);
        assert_eq!(t.columns[1], vec![1.5, 2.0]);
    }

    #[test]
    fn whitespace_separated() {
        let txt = "t  u\n0 1.0\n1 2.0\n2 3.0\n3 4.0\n4 5.0\n";
        let t = read_text(txt.as_bytes()).unwrap();
        assert_eq!(t.columns.len(), 2);
        assert_eq!(t.columns[1], vec![1.0, 2.0, 3.0, 4.0, 5.0]);
    }

    #[test]
    fn quoted_comma_fields_with_decimal_commas_keep_both_columns() {
        let t = read_text(b"\"Zeit [s]\",\"U [V]\"\n\"0\",\"1,5\"\n\"1\",\"2,5\"\n\"2\",\"3,5\"\n").unwrap();
        assert_eq!(t.headers, ["Zeit [s]", "U [V]"]);
        assert_eq!(t.columns, [vec![0.0, 1.0, 2.0], vec![1.5, 2.5, 3.5]]);
        // The decimal mark may only appear before a long integer tail.
        let text = format!("\"Zeit [s]\",\"U\"\n\"0\",\"1,5\"\n{}", "\"1\",\"9\"\n".repeat(220));
        assert_eq!(read_text(text.as_bytes()).unwrap().columns[1][0], 1.5);
        // Quoted headers alone do not change unquoted decimal points.
        let t = read_text(b"\"Zeit\",\"U\"\n0,1.5\n1,2.5\n").unwrap();
        assert_eq!(t.columns[1], [1.5, 2.5]);
    }

    #[test]
    fn only_unambiguous_thousands_separators_are_removed() {
        for (text, dec, expected) in [
            ("1.234,5", ',', Some(1234.5)),
            ("-1.234.567,25", ',', Some(-1_234_567.25)),
            ("1.234.567", ',', Some(1_234_567.0)),
            ("1,234.5", '.', Some(1234.5)),
            ("1.234", ',', None),
            ("1,234", '.', None),
            ("1.23,5", ',', None),
            ("1234.567,5", ',', None),
            ("0.123,4", ',', None),
            ("1,234.5", ',', None),
            ("1.234,567.8", ',', None),
            ("01.01.2026", ',', None),
        ] {
            assert_eq!(parse_num(text, dec), expected, "{text} {dec}");
        }
        let t = read_text("Zeit [s];U [V]\n0;999,5\n1;1.000,5\n2;1.001,5\n".as_bytes()).unwrap();
        assert_eq!(t.columns[1], [999.5, 1000.5, 1001.5]);
        assert!(t.warnings.is_empty());
    }

    #[test]
    fn unreadable_cells_inside_the_data_are_counted_per_column() {
        let t = read_text("Zeit [s];U [V];I [A];Notiz\n0;1,5;1;ok\n1;OVL;1;ok\n2;1.234;1;ok\n3;;1;ok\n4;2,5;1;ok\nEnde der Messung;;;\n".as_bytes()).unwrap();
        assert_eq!(t.warnings.len(), 1, "{:?}", t.warnings);
        assert!(t.warnings[0].contains("'U [V]'") && t.warnings[0].contains(": 2 ") && t.warnings[0].contains("OVL"));
        let ds = t.to_dataset(&t.suggest_config()).unwrap();
        assert_eq!(ds.metadata.import_warnings, t.warnings);
        // A column lost entirely to ambiguous separators is reported as well.
        let t = read_text("Zeit [s];n\n0,5;1.234\n1,5;1.235\n2,5;1.236\n".as_bytes()).unwrap();
        assert!(t.warnings.iter().any(|w| w.contains("'n'")), "{:?}", t.warnings);
    }
}
