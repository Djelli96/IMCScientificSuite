//! Excel-Export (.xlsx) mit rust_xlsxwriter:
//! * Bericht: Übersichtsblatt, je Analyse ein Blatt (Kernaussagen, Tabellen, Diagramme
//!   als Bild) und Datenblätter mit nativen Excel-Diagrammen (vollständige Spektren usw.)
//! * Datenexport: alle Kanäle eines Datensatzes mit Zeitachse.

use std::collections::HashSet;
use std::ops::Range;
use std::path::Path;

use anyhow::{Context, Result};
use rust_xlsxwriter::{Chart, ChartType, Color, Format, FormatAlign, FormatBorder, Image, Workbook, Worksheet, XlsxError};

use super::document::{Composed, ReportData, creation_stamp, section_title};
use super::model::{DataBlock, Table, Value};
use crate::data::Dataset;

const MAX_ROWS: usize = 1_048_000;
/// Native Diagramme nur bis zu dieser Punktzahl (Excel wird sonst sehr träge)
const CHART_MAX_POINTS: usize = 100_000;

struct Formats {
    title: Format,
    bold: Format,
    header: Format,
    num: Format,
    scientific: Format,
    text: Format,
    note: Format,
}

impl Formats {
    fn new() -> Self {
        let border = Color::RGB(0xC8D1DE);
        Self {
            title: Format::new().set_bold().set_font_size(16).set_font_color(Color::RGB(0x1C4D85)),
            bold: Format::new().set_bold(),
            header: Format::new()
                .set_bold()
                .set_font_color(Color::White)
                .set_background_color(Color::RGB(0x1C4D85))
                .set_border(FormatBorder::Thin)
                .set_border_color(border)
                .set_text_wrap()
                .set_align(FormatAlign::VerticalCenter),
            num: Format::new()
                .set_num_format("0.0######")
                .set_border(FormatBorder::Thin)
                .set_border_color(border),
            scientific: Format::new()
                .set_num_format("0.000E+00")
                .set_border(FormatBorder::Thin)
                .set_border_color(border),
            text: Format::new().set_border(FormatBorder::Thin).set_border_color(border),
            note: Format::new().set_italic().set_font_color(Color::RGB(0x666666)),
        }
    }
}

fn scientific_number(value: f64) -> bool {
    let magnitude = value.abs();
    magnitude > 0.0 && !(1e-3..1e7).contains(&magnitude)
}

fn row_windows(rows: usize, limit: usize) -> impl Iterator<Item = Range<usize>> {
    (0..rows.max(1)).step_by(limit).map(move |start| start..(start + limit).min(rows))
}

/// Gültiger, eindeutiger Blattname (max. 31 UTF-16-Einheiten, ohne []:*?/\).
fn sheet_prefix(text: &str, mut capacity: usize) -> String {
    text.chars()
        .take_while(|character| {
            let Some(remaining) = capacity.checked_sub(character.len_utf16()) else {
                return false;
            };
            capacity = remaining;
            true
        })
        .collect()
}

fn sheet_name(base: &str, used: &mut HashSet<String>) -> String {
    let clean: String = base.chars().filter(|c| !"[]:*?/\\'".contains(*c)).collect();
    let clean = clean.trim();
    let mut name = sheet_prefix(clean, 31);
    let mut k = 2;
    while used.contains(&name.to_lowercase()) || name.is_empty() {
        let suffix = format!(" ({k})");
        name = sheet_prefix(clean, 31 - suffix.encode_utf16().count()) + &suffix;
        k += 1;
    }
    used.insert(name.to_lowercase());
    name
}

fn write_value(ws: &mut Worksheet, row: u32, col: u16, v: &Value, f: &Formats) -> Result<(), XlsxError> {
    match v {
        Value::Num(x) if x.is_finite() => {
            let style = if scientific_number(*x) { &f.scientific } else { &f.num };
            ws.write_number_with_format(row, col, *x, style).map(|_| ())
        }
        Value::Num(x) => ws
            .write_string_with_format(
                row,
                col,
                if x.is_nan() {
                    "–"
                } else if *x > 0.0 {
                    "∞"
                } else {
                    "-∞"
                },
                &f.text,
            )
            .map(|_| ()),
        Value::Int(i) => ws.write_number_with_format(row, col, *i as f64, &f.text).map(|_| ()),
        Value::Text(s) => ws.write_string_with_format(row, col, s, &f.text).map(|_| ()),
        Value::Bool(_) => ws.write_string_with_format(row, col, v.display(), &f.text).map(|_| ()),
    }
}

/// Schreibt eine Tabelle ab `row`; liefert die nächste freie Zeile.
fn write_table(ws: &mut Worksheet, mut row: u32, t: &Table, f: &Formats) -> Result<u32, XlsxError> {
    if !t.title.is_empty() {
        ws.write_string_with_format(row, 0, &t.title, &f.bold)?;
        row += 1;
    }
    for (c, h) in t.headers.iter().enumerate() {
        ws.write_string_with_format(row, c as u16, h, &f.header)?;
    }
    row += 1;
    for r in t.rows.iter().take(MAX_ROWS) {
        for (c, v) in r.iter().enumerate() {
            write_value(ws, row, c as u16, v, f)?;
        }
        row += 1;
    }
    if let Some(n) = &t.note {
        ws.write_string_with_format(row, 0, n, &f.note)?;
        row += 1;
    }
    Ok(row + 1)
}

fn write_data_block(ws: &mut Worksheet, sheet: &str, b: &DataBlock, f: &Formats, rows: Range<usize>, include_plots: bool) -> Result<(), XlsxError> {
    ws.write_string_with_format(0, 0, &b.name, &f.title)?;
    let n = rows.len();
    for (c, (name, vals)) in b.columns.iter().enumerate() {
        let col = c as u16;
        ws.write_string_with_format(2, col, name, &f.header)?;
        ws.set_column_width(col, 16)?;
        for (i, v) in vals.iter().skip(rows.start).take(n).enumerate() {
            if v.is_finite() {
                ws.write_number(3 + i as u32, col, *v)?;
            }
        }
    }
    ws.set_freeze_panes(3, 0)?;
    if !include_plots || !b.chart {
        return Ok(());
    }
    if b.columns.len() >= 2 && (2..=CHART_MAX_POINTS).contains(&n) {
        let mut chart = Chart::new(ChartType::ScatterStraight);
        let last = 2 + n as u32;
        for (c, (name, _)) in b.columns.iter().enumerate().skip(1) {
            chart
                .add_series()
                .set_name(name.as_str())
                .set_categories((sheet, 3, 0, last, 0))
                .set_values((sheet, 3, c as u16, last, c as u16));
        }
        chart.title().set_name(b.name.as_str());
        chart.x_axis().set_name(b.columns[0].0.as_str());
        if b.columns.len() == 2 {
            chart.y_axis().set_name(b.columns[1].0.as_str());
            chart.legend().set_hidden();
        }
        if positive_log_values(b, rows.clone()) {
            chart.y_axis().set_log_base(10);
        }
        chart.set_width(860).set_height(460);
        ws.insert_chart(2, b.columns.len() as u16 + 1, &chart)?;
    } else if n > CHART_MAX_POINTS {
        ws.write_string_with_format(
            1,
            0,
            tr_fmt!(
                "{n} Werte – zu viele für ein natives Excel-Diagramm; siehe Bild im Analyseblatt.",
                "{n} values – too many for a native Excel chart; see the image on the analysis sheet."
            ),
            &f.note,
        )?;
    }
    Ok(())
}

fn positive_log_values(data: &DataBlock, rows: Range<usize>) -> bool {
    data.log_y
        && data
            .columns
            .iter()
            .skip(1)
            .all(|(_, values)| values.iter().skip(rows.start).take(rows.len()).all(|value| value.is_finite() && *value > 0.0))
}

pub fn render(data: &ReportData, composed: &Composed) -> Result<Vec<u8>> {
    let f = Formats::new();
    let mut wb = Workbook::new();
    let mut used = HashSet::new();

    // Übersicht
    let overview = sheet_name(tr!("Übersicht", "Overview"), &mut used);
    let ws = wb.add_worksheet();
    ws.set_name(&overview)?;
    ws.set_tab_color(Color::RGB(0x1C4D85));
    let title = data.meta.title_or_default();
    ws.write_string_with_format(0, 0, title, &f.title)?;
    if !data.meta.subtitle.is_empty() {
        ws.write_string(1, 0, &data.meta.subtitle)?;
    }
    let mut row = 3;
    for (k, v) in data.meta.rows() {
        ws.write_string_with_format(row, 0, &k, &f.bold)?;
        ws.write_string(row, 1, &v)?;
        row += 1;
    }
    row += 1;
    ws.write_string_with_format(row, 0, tr!("Blätter dieser Arbeitsmappe", "Sheets in this workbook"), &f.bold)?;
    row += 1;
    let overview_list_row = row;
    ws.set_column_width(0, 34)?;
    ws.set_column_width(1, 60)?;
    let mut listing: Vec<(String, String)> = Vec::new();

    if !data.sources.is_empty() {
        let name = sheet_name(tr!("Datengrundlage", "Data sources"), &mut used);
        let ws = wb.add_worksheet();
        ws.set_name(&name)?;
        let mut r = 0;
        for t in &data.sources {
            r = write_table(ws, r, t, &f)?;
        }
        ws.autofit();
        listing.push((name, tr!("Dateien und Kanäle", "Files and channels").into()));
    }

    for (i, sec) in data.sections.iter().enumerate() {
        let name = sheet_name(&format!("{:02} {}", i + 1, sec.title), &mut used);
        let ws = wb.add_worksheet();
        ws.set_name(&name)?;
        ws.write_string_with_format(0, 0, section_title(sec), &f.title)?;
        ws.write_string_with_format(1, 0, &sec.section, &f.note)?;
        let mut r = 3;
        for s in &sec.summary {
            ws.write_string(r, 0, format!("• {s}"))?;
            r += 1;
        }
        if !sec.summary.is_empty() {
            r += 1;
        }
        let mut max_cols = 3usize;
        for t in &sec.tables {
            max_cols = max_cols.max(t.headers.len());
            r = write_table(ws, r, t, &f)?;
        }
        for c in 0..max_cols as u16 {
            ws.set_column_width(c, if c == 0 { 36 } else { 18 })?;
        }
        // Diagramme rechts neben den Tabellen untereinander
        let img_col = max_cols as u16 + 1;
        let mut img_row = 3u32;
        for fi in &composed.section_figures[i] {
            let fig = &composed.figures[*fi];
            let scale = 760.0 / fig.width as f64;
            let img = Image::new_from_buffer(&fig.png)?.set_scale_width(scale).set_scale_height(scale);
            ws.insert_image(img_row, img_col, &img)?;
            img_row += ((fig.height as f64 * scale) / 20.0).ceil() as u32 + 2;
        }
        listing.push((name.clone(), section_title(sec)));
        for (k, b) in sec.data.iter().enumerate() {
            let base = tr_fmt!(
                "{:02} Daten {}",
                "{:02} Data {}",
                i + 1,
                if sec.data.len() > 1 {
                    format!("{} {}", k + 1, b.name)
                } else {
                    b.name.clone()
                }
            );
            let total = b.columns.iter().map(|column| column.1.len()).max().unwrap_or(0);
            for rows in row_windows(total, MAX_ROWS) {
                let dname = sheet_name(&base, &mut used);
                let ws = wb.add_worksheet();
                ws.set_name(&dname)?;
                let description = if total > MAX_ROWS {
                    tr_fmt!(
                        "Daten: {} (Zeilen {}–{} von {total})",
                        "Data: {} (rows {}–{} of {total})",
                        b.name,
                        rows.start + 1,
                        rows.end
                    )
                } else {
                    tr_fmt!("Daten: {}", "Data: {}", b.name)
                };
                write_data_block(ws, &dname, b, &f, rows, data.options.include_plots)?;
                listing.push((dname, description));
            }
        }
    }

    let ws = wb.worksheet_from_name(&overview)?;
    for (k, (name, desc)) in listing.iter().enumerate() {
        let r = overview_list_row + k as u32;
        ws.write_url_with_text(r, 0, format!("internal:'{name}'!A1").as_str(), name)?;
        ws.write_string(r, 1, desc)?;
    }
    ws.write_string_with_format(overview_list_row + listing.len() as u32 + 2, 0, creation_stamp(), &f.note)?;
    Ok(wb.save_to_buffer()?)
}

pub fn export(data: &ReportData, composed: &Composed, path: &Path) -> Result<()> {
    let bytes = render(data, composed)?;
    crate::io::write_atomic(path, |temp| Ok(std::fs::write(temp, bytes)?)).with_context(|| {
        tr_fmt!(
            "Excel-Datei '{}' konnte nicht geschrieben werden",
            "Could not write Excel file '{}'",
            path.display()
        )
    })?;
    for data in data.sections.iter().flat_map(|section| &section.data) {
        let rows = data.columns.iter().map(|column| column.1.len()).max().unwrap_or(0);
        if rows > MAX_ROWS {
            let sheets = rows.div_ceil(MAX_ROWS);
            eprintln!(
                "{}",
                tr_fmt!(
                    "{}: {rows} Datenzeilen auf {sheets} Excel-Blätter verteilt.",
                    "{}: {rows} data rows split across {sheets} Excel sheets.",
                    data.name
                )
            );
        }
    }
    Ok(())
}

/// Exportiert alle Kanäle eines Datensatzes. Kanäle mit identischer Zeitachse teilen
/// sich eine Zeitspalte; andere bekommen eine eigene.
pub fn export_dataset(ds: &Dataset, path: &Path) -> Result<()> {
    let f = Formats::new();
    let mut wb = Workbook::new();
    let rows = ds.channels.iter().map(crate::data::Channel::len).max().unwrap_or(0);
    for (index, window) in row_windows(rows, MAX_ROWS).enumerate() {
        let ws = wb.add_worksheet();
        let base = tr!("Messdaten", "Measurement data");
        let name = if index == 0 { base.into() } else { format!("{base} ({})", index + 1) };
        ws.set_name(name)?;
        write_channel_rows(ws, ds, &f, window)?;
    }
    let info = wb.add_worksheet();
    info.set_name("Info")?;
    info.write_string_with_format(0, 0, tr!("Quelle", "Source"), &f.bold)?;
    info.write_string(0, 1, ds.source.display().to_string())?;
    info.write_string_with_format(1, 0, "Format", &f.bold)?;
    info.write_string(1, 1, &ds.format)?;
    if rows > MAX_ROWS {
        let sheets = rows.div_ceil(MAX_ROWS);
        info.write_string(
            2,
            0,
            tr_fmt!(
                "{rows} Messzeilen auf {sheets} Datenblätter verteilt.",
                "{rows} measurement rows split across {sheets} data sheets."
            ),
        )?;
    }
    for (k, n) in ds.notes.iter().enumerate() {
        info.write_string(3 + k as u32, 0, n)?;
    }
    info.set_column_width(0, 20)?;
    info.set_column_width(1, 80)?;
    crate::io::write_atomic(path, |temp| Ok(wb.save(temp)?)).with_context(|| {
        tr_fmt!(
            "Excel-Datei '{}' konnte nicht geschrieben werden",
            "Could not write Excel file '{}'",
            path.display()
        )
    })?;
    if rows > MAX_ROWS {
        let sheets = rows.div_ceil(MAX_ROWS);
        eprintln!(
            "{}",
            tr_fmt!(
                "{rows} Messzeilen auf {sheets} Excel-Blätter verteilt.",
                "{rows} measurement rows split across {sheets} Excel sheets."
            )
        );
    }
    Ok(())
}

fn write_channel_rows(ws: &mut Worksheet, ds: &Dataset, f: &Formats, rows: Range<usize>) -> Result<()> {
    let mut col: u16 = 0;
    let mut i = 0;
    while i < ds.channels.len() {
        // Gruppe von Kanälen mit gleicher Zeitachse
        let base = &ds.channels[i];
        let mut group = vec![i];
        let mut j = i + 1;
        while let Some(ch) = ds.channels.get(j)
            && ch.x_is_time == base.x_is_time
            && ch.x_unit == base.x_unit
            && ch.len() == base.len()
            && ch.x == base.x
        {
            group.push(j);
            j += 1;
        }
        let xname = if base.x_is_time {
            tr!("Zeit [s]", "Time [s]").to_string()
        } else {
            format!("x [{}]", base.x_unit)
        };
        let end = rows.end.min(base.len());
        ws.write_string_with_format(0, col, &xname, &f.header)?;
        for (r, i) in (rows.start..end).enumerate() {
            let v = base.x_at(i);
            if v.is_finite() {
                ws.write_number(1 + r as u32, col, v)?;
            }
        }
        ws.set_column_width(col, 14)?;
        col += 1;
        for &k in &group {
            let ch = &ds.channels[k];
            ws.write_string_with_format(0, col, ch.label(), &f.header)?;
            for (r, v) in ch.values.iter().take(end).skip(rows.start).enumerate() {
                if v.is_finite() {
                    ws.write_number(1 + r as u32, col, *v)?;
                }
            }
            ws.set_column_width(col, 16)?;
            col += 1;
        }
        i = j;
    }
    ws.set_freeze_panes(1, 0)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use calamine::{Data, Reader, Xlsx, open_workbook};

    #[test]
    fn excel_selects_scientific_format_for_tiny_and_large_values() {
        assert!(scientific_number(3.2e-9));
        assert!(scientific_number(-1e7));
        assert!(!scientific_number(0.0));
        assert!(!scientific_number(0.001));
    }

    #[test]
    fn excel_windows_preserve_all_rows_of_a_million_value_channel() {
        let windows: Vec<_> = row_windows(1_100_000, MAX_ROWS).collect();
        assert_eq!(windows, [0..1_048_000, 1_048_000..1_100_000]);
        let mut workbook = Workbook::new();
        let f = Formats::new();
        let data = DataBlock {
            name: "Ordinate".into(),
            columns: vec![("Y".into(), vec![1.0, 2.0, 3.0])],
            chart: false,
            log_y: false,
        };
        for (index, window) in row_windows(3, 2).enumerate() {
            let name = format!("Block {index}");
            let sheet = workbook.add_worksheet();
            sheet.set_name(&name).unwrap();
            write_data_block(sheet, &name, &data, &f, window, true).unwrap();
        }
        let mut workbook = Xlsx::new(Cursor::new(workbook.save_to_buffer().unwrap())).unwrap();
        assert_eq!(workbook.worksheet_range("Block 0").unwrap().get_value((4, 0)), Some(&Data::Float(2.0)));
        assert_eq!(workbook.worksheet_range("Block 1").unwrap().get_value((3, 0)), Some(&Data::Float(3.0)));
    }

    use super::*;
    use crate::data::{Channel, XAxis};
    use crate::report::{AnalysisOutput, document::compose};

    #[test]
    fn excluding_charts_omits_native_excel_charts_but_keeps_their_data() {
        let mut section = AnalysisOutput::new("Analyse", "Werte", "");
        section.data.push(DataBlock {
            name: "XY".into(),
            columns: vec![("X".into(), vec![0.0, 1.0]), ("Y".into(), vec![1.0, 2.0])],
            chart: true,
            log_y: false,
        });
        let mut data = ReportData {
            sections: vec![section],
            ..Default::default()
        };
        for include in [false, true] {
            data.options.include_plots = include;
            let bytes = render(&data, &compose(&data).unwrap()).unwrap();
            let archive = zip::ZipArchive::new(Cursor::new(&bytes)).unwrap();
            assert_eq!(archive.file_names_raw().any(|name| name.starts_with(b"xl/charts/")), include);
            let mut workbook = Xlsx::new(Cursor::new(&bytes)).unwrap();
            let sheet = workbook.worksheet_range("01 Daten XY").unwrap();
            assert_eq!(sheet.get_value((4, 1)), Some(&Data::Float(2.0)));
        }
    }

    #[test]
    fn overview_footer_follows_all_listed_sheets() {
        let mut section = AnalysisOutput::new("Analyse", "Werte", "");
        section.data = (1..=4)
            .map(|i| DataBlock {
                name: format!("Messreihe {i}"),
                columns: vec![],
                chart: false,
                log_y: false,
            })
            .collect();
        let data = ReportData {
            sections: vec![section],
            ..ReportData::default()
        };

        let bytes = render(&data, &compose(&data).unwrap()).unwrap();
        let mut workbook = Xlsx::new(Cursor::new(bytes)).unwrap();
        let overview = workbook.worksheet_range("Übersicht").unwrap();
        let row_labels: Vec<_> = overview.rows().filter_map(|row| row.first()).collect();
        assert!(row_labels.contains(&&Data::String("01 Daten 4 Messreihe 4".into())));
        assert!(matches!(row_labels.last(), Some(Data::String(s)) if s.starts_with("Erstellt mit ")));
    }

    #[test]
    fn identical_coordinates_with_different_units_keep_separate_axes() {
        let channel = |name: &str, x_unit: &str, x_is_time| Channel {
            name: name.into(),
            unit: "V".into(),
            comment: String::new(),
            values: vec![1.0, 2.0],
            x: XAxis::Uniform { dx: 1.0, x0: 0.0 },
            x_is_time,
            x_unit: x_unit.into(),
            source_x_unit: x_unit.into(),
            metadata: Default::default(),
        };
        let data = Dataset {
            channels: vec![channel("Zeitkanal", "s", true), channel("Spektrum", "Hz", false)],
            ..Dataset::default()
        };
        let path = std::env::temp_dir().join(format!("scientific-suite-axes-{}.xlsx", std::process::id()));
        export_dataset(&data, &path).unwrap();
        let mut workbook: Xlsx<_> = open_workbook(&path).unwrap();
        let measurements = workbook.worksheet_range("Messdaten").unwrap();
        drop(workbook);
        std::fs::remove_file(path).unwrap();

        assert_eq!(measurements.get_value((0, 0)), Some(&Data::String("Zeit [s]".into())));
        assert_eq!(measurements.get_value((0, 2)), Some(&Data::String("x [Hz]".into())));
        assert_eq!(measurements.get_value((0, 3)), Some(&Data::String("Spektrum [V]".into())));
    }
}
#[test]
fn excel_log_requires_positive_values_and_names_fit_utf16_limit() {
    let mut block = DataBlock {
        name: "XY".into(),
        columns: vec![("X".into(), vec![0.0, 1.0]), ("Y".into(), vec![1.0, 2.0])],
        chart: true,
        log_y: true,
    };
    assert!(positive_log_values(&block, 0..2));
    block.columns[1].1[1] = 0.0;
    assert!(!positive_log_values(&block, 0..2));
    let mut used = HashSet::new();
    let input = "😀".repeat(22);
    let first = sheet_name(&input, &mut used);
    let second = sheet_name(&input, &mut used);
    assert_ne!(first, second);
    assert!(first.encode_utf16().count() <= 31 && second.encode_utf16().count() <= 31);
}
