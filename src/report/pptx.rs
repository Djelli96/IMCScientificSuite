//! PowerPoint-Präsentation (.pptx, PresentationML) im Format 16:9.
//! Folien: Titel, Agenda, je Analyse eine Ergebnisfolie (Kernaussagen + Kennwerte),
//! je Diagramm eine Bildfolie. Was nicht auf eine Folie passt (Kernaussagen, lange
//! und breite Tabellen), läuft auf Folgefolien weiter.

use std::io::{Cursor, Write};
use std::ops::Range;
use std::path::Path;

use anyhow::{Context, Result};
use zip::write::SimpleFileOptions;

use super::document::{Composed, ReportData, chapters, column_widths, section_title, split_columns, text_lines, truncate_table, xml_escape as x};
use super::model::{Table, Value};
use super::pdf::font::wrap;
use crate::{APP_NAME, APP_VERSION};

const SW: i64 = 12_192_000;
const SH: i64 = 6_858_000;
const MARGIN: i64 = 457_200;
const ACCENT: &str = "1C4D85";
const WIDTH: i64 = SW - 2 * MARGIN;
/// EMU je Punkt
const PT: f64 = 12_700.0;
/// Inhaltsbereich zwischen Titellinie und Fußzeile
const TOP: i64 = 1_200_000;
const BOTTOM: i64 = SH - 430_000;
const ROW_H: i64 = 330_000;
const MAX_COLUMNS: usize = 10;
const BULLET_PT: f64 = 16.0;
const NOTE_PT: f64 = 11.0;

const NS: &str = r#"xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main""#;

struct Slide {
    xml: String,
    /// Bild-Index (in `composed.figures`) falls die Folie ein Bild enthält
    image: Option<usize>,
}

struct TextBoxBounds {
    x0: i64,
    y0: i64,
    w: i64,
    h: i64,
}

impl TextBoxBounds {
    fn new(x0: i64, y0: i64, w: i64, h: i64) -> Self {
        Self { x0, y0, w, h }
    }
}

fn text_box(id: u32, name: &str, bounds: TextBoxBounds, paras: &str, anchor: &str) -> String {
    let TextBoxBounds { x0, y0, w, h } = bounds;
    format!(
        r#"<p:sp><p:nvSpPr><p:cNvPr id="{id}" name="{}"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="{x0}" y="{y0}"/><a:ext cx="{w}" cy="{h}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom><a:noFill/></p:spPr><p:txBody><a:bodyPr wrap="square" lIns="0" tIns="0" rIns="0" bIns="0" anchor="{anchor}"><a:normAutofit/></a:bodyPr><a:lstStyle/>{paras}</p:txBody></p:sp>"#,
        x(name)
    )
}

/// Textlauf; Zeilenumbrüche werden zu `<a:br/>`.
fn runs(text: &str, rpr: &str) -> String {
    let lines: Vec<String> = text_lines(text).iter().map(|line| format!("<a:r>{rpr}<a:t>{}</a:t></a:r>", x(line))).collect();
    lines.join("<a:br/>")
}

fn p(text: &str, size_100: u32, bold: bool, color: &str) -> String {
    let rpr = format!(
        r#"<a:rPr lang="{}" sz="{size_100}" b="{}" dirty="0"><a:solidFill><a:srgbClr val="{color}"/></a:solidFill><a:latin typeface="Calibri"/></a:rPr>"#,
        tr!("de-DE", "en-US"),
        if bold { 1 } else { 0 },
    );
    format!("<a:p>{}</a:p>", runs(text, &rpr))
}

fn bullet(text: &str, size_100: u32) -> String {
    let rpr = format!(
        r#"<a:rPr lang="{}" sz="{size_100}" dirty="0"><a:solidFill><a:srgbClr val="262626"/></a:solidFill><a:latin typeface="Calibri"/></a:rPr>"#,
        tr!("de-DE", "en-US"),
    );
    format!(
        r#"<a:p><a:pPr marL="285750" indent="-285750"><a:spcBef><a:spcPts val="600"/></a:spcBef><a:buClr><a:srgbClr val="{ACCENT}"/></a:buClr><a:buFont typeface="Arial"/><a:buChar char="•"/></a:pPr>{}</a:p>"#,
        runs(text, &rpr)
    )
}

fn rect(id: u32, x0: i64, y0: i64, w: i64, h: i64, color: &str) -> String {
    let name = tr!("Balken", "Bar");
    format!(
        r#"<p:sp><p:nvSpPr><p:cNvPr id="{id}" name="{name} {id}"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="{x0}" y="{y0}"/><a:ext cx="{w}" cy="{h}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom><a:solidFill><a:srgbClr val="{color}"/></a:solidFill><a:ln><a:noFill/></a:ln></p:spPr></p:sp>"#
    )
}

/// Standardrahmen jeder Inhaltsfolie: Titel, Akzentlinie, Fußzeile mit Foliennummer.
fn frame(title: &str, number: usize, body: &str) -> String {
    let mut s = String::new();
    // Lange Titel (Kanalnamen) kleiner setzen, damit sie in das Titelfeld passen
    let size = [26.0, 20.0, 16.0]
        .into_iter()
        .find(|size| wrap(title, *size, true, WIDTH as f64 / PT).len() as f64 * size * 1.2 <= 640_000.0 / PT)
        .unwrap_or(13.0);
    s.push_str(&text_box(
        2,
        tr!("Titel", "Title"),
        TextBoxBounds::new(MARGIN, 300_000, WIDTH, 640_000),
        &p(title, (size * 100.0) as u32, true, ACCENT),
        "b",
    ));
    s.push_str(&rect(3, MARGIN, 990_000, SW - 2 * MARGIN, 22_860, ACCENT));
    s.push_str(body);
    s.push_str(&text_box(
        90,
        tr!("Fußzeile", "Footer"),
        TextBoxBounds::new(MARGIN, SH - 380_000, SW - 2 * MARGIN, 250_000),
        &format!(
            r#"<a:p><a:pPr algn="r"/><a:r><a:rPr lang="{}" sz="1000" dirty="0"><a:solidFill><a:srgbClr val="808080"/></a:solidFill></a:rPr><a:t>{} · {number}</a:t></a:r></a:p>"#,
            tr!("de-DE", "en-US"),
            x(APP_NAME)
        ),
        "ctr",
    ));
    wrap_slide(&s)
}

fn wrap_slide(shapes: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sld {NS}><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/><a:chOff x="0" y="0"/><a:chExt cx="0" cy="0"/></a:xfrm></p:grpSpPr>{shapes}</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sld>"#
    )
}

/// Gesetzte Tabelle: Texte, Spaltenbreiten und Zeilenhöhen stehen vor der Aufteilung fest.
struct TableLayout<'a> {
    table: &'a Table,
    cells: Vec<Vec<String>>,
    widths: Vec<i64>,
    size: f64,
    header_h: i64,
    heights: Vec<i64>,
}

impl<'a> TableLayout<'a> {
    fn new(table: &'a Table, w: i64, max_h: i64) -> Self {
        let size = if table.headers.len() > 5 { 11.0 } else { 13.0 };
        // 72000 EMU Zellrand
        let pad = 72_000.0 / PT;
        let mut cells = table.display_rows();
        let natural = column_widths(&table.headers, &cells, size, pad, w as f64 / PT);
        let scale = w as f64 / natural.iter().sum::<f64>();
        let widths: Vec<i64> = natural.iter().map(|n| (n * scale) as i64).collect();
        let line_h = size * 1.2 * PT;
        let limit = (((max_h / 2) as f64 - 72_000.0) / line_h).max(1.0) as usize;
        let lines = |text: &str, c: usize, bold: bool| wrap(text, size, bold, widths[c] as f64 / PT - 2.0 * pad);
        let height = |lines: usize| ROW_H.max((lines as f64 * line_h) as i64 + 72_000);
        let header = table.headers.iter().enumerate().map(|(c, h)| lines(h, c, true).len()).max().unwrap_or(1);
        let mut heights = Vec::with_capacity(cells.len());
        for row in &mut cells {
            let mut most = 1;
            for (c, text) in row.iter_mut().enumerate().take(widths.len()) {
                let mut wrapped = lines(text, c, false);
                if wrapped.len() > limit {
                    wrapped.truncate(limit);
                    wrapped[limit - 1] = tr!("[gekürzt]", "[truncated]").into();
                    *text = wrapped.join("\n");
                }
                most = most.max(wrapped.len());
            }
            heights.push(height(most));
        }
        Self {
            table,
            cells,
            widths,
            size,
            header_h: height(header),
            heights,
        }
    }

    fn height(&self, rows: &Range<usize>) -> i64 {
        self.header_h + self.heights[rows.clone()].iter().sum::<i64>()
    }

    /// Zeilenbereiche, die jeweils in `max_h` passen.
    fn pages(&self, max_h: i64) -> Vec<Range<usize>> {
        let mut pages = Vec::new();
        let mut start = 0;
        let mut h = self.header_h;
        for (i, row) in self.heights.iter().enumerate() {
            if h + row > max_h && i > start {
                pages.push(start..i);
                start = i;
                h = self.header_h;
            }
            h += row;
        }
        pages.push(start..self.heights.len());
        pages
    }
}

fn table_frame(id: u32, x0: i64, y0: i64, layout: &TableLayout, rows: Range<usize>) -> String {
    let TableLayout { table: t, widths, .. } = layout;
    let ncol = t.headers.len().max(1);
    let w: i64 = widths.iter().sum();
    let size = (layout.size * 100.0) as u32;
    let lang = tr!("de-DE", "en-US");
    let cell = |text: &str, bold: bool, fill: &str, right: bool| -> String {
        let rpr = format!(
            r#"<a:rPr lang="{lang}" sz="{size}" b="{}" dirty="0"><a:solidFill><a:srgbClr val="{}"/></a:solidFill></a:rPr>"#,
            if bold { 1 } else { 0 },
            if bold { "FFFFFF" } else { "262626" },
        );
        format!(
            r#"<a:tc><a:txBody><a:bodyPr/><a:lstStyle/><a:p><a:pPr algn="{}"/>{}</a:p></a:txBody><a:tcPr marL="72000" marR="72000" marT="36000" marB="36000" anchor="ctr"><a:lnL w="6350"><a:solidFill><a:srgbClr val="C8D1DE"/></a:solidFill></a:lnL><a:lnR w="6350"><a:solidFill><a:srgbClr val="C8D1DE"/></a:solidFill></a:lnR><a:lnT w="6350"><a:solidFill><a:srgbClr val="C8D1DE"/></a:solidFill></a:lnT><a:lnB w="6350"><a:solidFill><a:srgbClr val="C8D1DE"/></a:solidFill></a:lnB><a:solidFill><a:srgbClr val="{fill}"/></a:solidFill></a:tcPr></a:tc>"#,
            if right { "r" } else { "l" },
            runs(text, &rpr)
        )
    };
    let name = tr!("Tabelle", "Table");
    let mut s = format!(
        r#"<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id="{id}" name="{name} {id}"/><p:cNvGraphicFramePr><a:graphicFrameLocks noGrp="1"/></p:cNvGraphicFramePr><p:nvPr/></p:nvGraphicFramePr><p:xfrm><a:off x="{x0}" y="{y0}"/><a:ext cx="{w}" cy="{}"/></p:xfrm><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/table"><a:tbl><a:tblPr firstRow="1" bandRow="1"/><a:tblGrid>"#,
        layout.height(&rows)
    );
    for wi in widths {
        s.push_str(&format!(r#"<a:gridCol w="{wi}"/>"#));
    }
    s.push_str("</a:tblGrid>");
    s.push_str(&format!(r#"<a:tr h="{}">"#, layout.header_h));
    for h in &t.headers {
        s.push_str(&cell(h, true, ACCENT, false));
    }
    s.push_str("</a:tr>");
    for i in rows {
        s.push_str(&format!(r#"<a:tr h="{}">"#, layout.heights[i]));
        let fill = if i % 2 == 0 { "FFFFFF" } else { "EEF2F7" };
        for c in 0..ncol {
            let right = matches!(t.rows[i].get(c), Some(Value::Num(_) | Value::Int(_)));
            s.push_str(&cell(layout.cells[i].get(c).map(String::as_str).unwrap_or_default(), false, fill, right));
        }
        s.push_str("</a:tr>");
    }
    s.push_str("</a:tbl></a:graphicData></a:graphic></p:graphicFrame>");
    s
}

fn picture(id: u32, w_px: u32, h_px: u32) -> String {
    let max_w = SW - 2 * MARGIN;
    let max_h = SH - 1_150_000 - 450_000;
    let (mut w, mut h) = (max_w, (max_w as f64 * h_px as f64 / w_px as f64) as i64);
    if h > max_h {
        h = max_h;
        w = (max_h as f64 * w_px as f64 / h_px as f64) as i64;
    }
    let x0 = (SW - w) / 2;
    let y0 = 1_120_000 + (max_h - h) / 2;
    let name = tr!("Diagramm", "Chart");
    format!(
        r#"<p:pic><p:nvPicPr><p:cNvPr id="{id}" name="{name}"/><p:cNvPicPr><a:picLocks noChangeAspect="1"/></p:cNvPicPr><p:nvPr/></p:nvPicPr><p:blipFill><a:blip r:embed="rIdImg"/><a:stretch><a:fillRect/></a:stretch></p:blipFill><p:spPr><a:xfrm><a:off x="{x0}" y="{y0}"/><a:ext cx="{w}" cy="{h}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr></p:pic>"#
    )
}

/// Hinweistext unter einer Tabelle und seine Höhe.
fn note_height(note: Option<&str>, w: i64) -> i64 {
    note.map_or(0, |n| {
        60_000 + (wrap(n, NOTE_PT, false, w as f64 / PT).len() as f64 * NOTE_PT * 1.25 * PT) as i64
    })
}

fn note_box(id: u32, x0: i64, y0: i64, w: i64, note: &str) -> String {
    let h = note_height(Some(note), w);
    text_box(
        id,
        tr!("Hinweis", "Note"),
        TextBoxBounds::new(x0, y0 + 60_000, w, h),
        &p(note, (NOTE_PT * 100.0) as u32, false, "666666"),
        "t",
    )
}

fn continued(title: &str, k: usize) -> String {
    if k == 0 {
        title.to_string()
    } else {
        tr_fmt!("{title} (Forts. {})", "{title} (continued {})", k + 1)
    }
}

fn push_slide(slides: &mut Vec<Slide>, title: &str, body: &str) {
    let n = slides.len() + 1;
    slides.push(Slide {
        xml: frame(title, n, body),
        image: None,
    });
}

/// Ganze Tabelle mit Hinweis, auf so viele Folien wie nötig.
fn table_slides(slides: &mut Vec<Slide>, title: &str, table: &Table, max_rows: usize) {
    let table = truncate_table(table, max_rows);
    let parts = split_columns(&table, MAX_COLUMNS);
    for part in &parts {
        // Blocktitel nennt den Spaltenbereich
        let title = match part.title.strip_prefix(table.title.as_str()) {
            Some(range) if parts.len() > 1 => format!("{title}{range}"),
            _ => title.to_string(),
        };
        let note_h = note_height(part.note.as_deref(), WIDTH).min((BOTTOM - TOP) / 2);
        let max_h = BOTTOM - TOP - note_h;
        let layout = TableLayout::new(part, WIDTH, max_h);
        let pages = layout.pages(max_h);
        for (k, rows) in pages.iter().enumerate() {
            let mut body = table_frame(11, MARGIN, TOP, &layout, rows.clone());
            if let Some(note) = part.note.as_deref().filter(|_| k + 1 == pages.len()) {
                body.push_str(&note_box(12, MARGIN, TOP + layout.height(rows), WIDTH, note));
            }
            push_slide(slides, &continued(&title, k), &body);
        }
    }
}

/// Wie viele der Kernaussagen in eine Fläche passen (mindestens eine).
fn fitting_bullets(items: &[String], w: i64, h: i64) -> usize {
    let width = (w - 285_750) as f64 / PT;
    let mut free = h as f64 / PT;
    let fits = items
        .iter()
        .take_while(|s| {
            free -= wrap(s, BULLET_PT, false, width).len() as f64 * BULLET_PT * 1.2 + 6.0;
            free >= 0.0
        })
        .count();
    fits.max(1).min(items.len())
}

fn bullet_box(items: &[String], w: i64) -> String {
    let bullets: String = items.iter().map(|b| bullet(b, (BULLET_PT * 100.0) as u32)).collect();
    text_box(
        10,
        tr!("Kernaussagen", "Key findings"),
        TextBoxBounds::new(MARGIN, TOP + 50_000, w, BOTTOM - TOP - 50_000),
        &bullets,
        "t",
    )
}

fn build_slides(data: &ReportData, composed: &Composed) -> Vec<Slide> {
    let max_rows = data.options.max_table_rows;
    let mut slides = Vec::new();
    // Titelfolie
    let title = data.meta.title_or_default();
    let mut s = rect(2, 0, 0, SW, SH, ACCENT);
    s.push_str(&text_box(
        3,
        "App",
        TextBoxBounds::new(800_000, 700_000, SW - 1_600_000, 400_000),
        &p(APP_NAME, 1600, true, "BFD3EE"),
        "t",
    ));
    let mut tp = p(title, 4000, true, "FFFFFF");
    if !data.meta.subtitle.trim().is_empty() {
        tp.push_str(&p(&data.meta.subtitle, 2000, false, "DCE6F2"));
    }
    s.push_str(&text_box(
        4,
        tr!("Titel", "Title"),
        TextBoxBounds::new(800_000, 2_000_000, SW - 1_600_000, 1_900_000),
        &tp,
        "b",
    ));
    let meta: String = data.meta.rows().iter().map(|(k, v)| p(&format!("{k}: {v}"), 1400, false, "FFFFFF")).collect();
    if !meta.is_empty() {
        s.push_str(&text_box(
            5,
            tr!("Angaben", "Details"),
            TextBoxBounds::new(800_000, 4_250_000, SW - 1_600_000, 1_800_000),
            &meta,
            "t",
        ));
    }
    slides.push(Slide {
        xml: wrap_slide(&s),
        image: None,
    });

    // Agenda
    let ch = chapters(data);
    if !ch.is_empty() {
        let body: String = ch
            .iter()
            .map(|(name, idx)| {
                let count = idx.len();
                let label = if count == 1 {
                    tr!("Auswertung", "analysis")
                } else {
                    tr!("Auswertungen", "analyses")
                };
                bullet(&format!("{name} ({count} {label})"), 2000)
            })
            .collect();
        let n = slides.len() + 1;
        let contents = tr!("Inhalt", "Contents");
        slides.push(Slide {
            xml: frame(
                contents,
                n,
                &text_box(10, contents, TextBoxBounds::new(MARGIN, 1_250_000, SW - 2 * MARGIN, 4_900_000), &body, "t"),
            ),
            image: None,
        });
    }
    // Datengrundlage
    for t in &data.sources {
        let title = if t.title.is_empty() {
            tr!("Datengrundlage", "Data sources")
        } else {
            &t.title
        };
        table_slides(&mut slides, title, t, max_rows);
    }
    for (_, idx) in ch {
        for i in idx {
            let sec = &data.sections[i];
            let st = section_title(sec);
            // Ergebnisfolie: Kernaussagen links, erste Kennwerttabelle rechts, wenn sie ganz daneben passt
            let half = WIDTH / 2;
            let first = sec.tables.iter().position(|t| !t.rows.is_empty());
            let height = BOTTOM - TOP - 50_000;
            let beside = first
                .map(|k| (k, &sec.tables[k]))
                .filter(|(_, t)| t.headers.len() <= 3 && !sec.summary.is_empty());
            let beside = beside.and_then(|(k, t)| {
                let caption_h = if t.title.is_empty() { 0 } else { 270_000 };
                let layout = TableLayout::new(t, half, height);
                let rows = 0..t.rows.len();
                let note_h = note_height(t.note.as_deref(), half);
                (caption_h + layout.height(&rows) + note_h <= height).then_some((k, t, layout, rows, caption_h))
            });
            let mut rest = &sec.summary[..];
            let mut used_first = None;
            let mut k = 0;
            if let Some((index, t, layout, rows, caption_h)) = beside {
                let fits = fitting_bullets(rest, half - 200_000, height);
                let (x0, mut y) = (MARGIN + half, TOP + 50_000);
                let mut body = bullet_box(&rest[..fits], half - 200_000);
                if caption_h > 0 {
                    body.push_str(&text_box(
                        13,
                        tr!("Tabellentitel", "Table title"),
                        TextBoxBounds::new(x0, y, half, caption_h),
                        &p(&t.title, 1300, true, "262626"),
                        "t",
                    ));
                    y += caption_h;
                }
                let table_h = layout.height(&rows);
                body.push_str(&table_frame(11, x0, y, &layout, rows));
                if let Some(note) = &t.note {
                    body.push_str(&note_box(12, x0, y + table_h, half, note));
                }
                push_slide(&mut slides, &st, &body);
                rest = &rest[fits..];
                used_first = Some(index);
                k = 1;
            }
            while !rest.is_empty() {
                let fits = fitting_bullets(rest, WIDTH, height);
                push_slide(&mut slides, &continued(&st, k), &bullet_box(&rest[..fits], WIDTH));
                rest = &rest[fits..];
                k += 1;
            }
            // weitere Tabellen
            for (ti, t) in sec.tables.iter().enumerate().filter(|(_, t)| !t.rows.is_empty()) {
                if Some(ti) != used_first {
                    let title = if t.title.is_empty() { st.clone() } else { format!("{st}: {}", t.title) };
                    table_slides(&mut slides, &title, t, max_rows);
                }
            }
            for f in &composed.section_figures[i] {
                let fig = &composed.figures[*f];
                let n = slides.len() + 1;
                let cap = fig.caption.split_once(": ").map(|c| c.1.to_string()).unwrap_or_else(|| fig.caption.clone());
                slides.push(Slide {
                    xml: frame(&cap, n, &picture(10, fig.width, fig.height)),
                    image: Some(*f),
                });
            }
        }
    }
    slides
}

const THEME: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" name="Suite"><a:themeElements><a:clrScheme name="Suite"><a:dk1><a:sysClr val="windowText" lastClr="000000"/></a:dk1><a:lt1><a:sysClr val="window" lastClr="FFFFFF"/></a:lt1><a:dk2><a:srgbClr val="1C4D85"/></a:dk2><a:lt2><a:srgbClr val="EEF2F7"/></a:lt2><a:accent1><a:srgbClr val="1F77B4"/></a:accent1><a:accent2><a:srgbClr val="FF7F0E"/></a:accent2><a:accent3><a:srgbClr val="2CA02C"/></a:accent3><a:accent4><a:srgbClr val="D62728"/></a:accent4><a:accent5><a:srgbClr val="9467BD"/></a:accent5><a:accent6><a:srgbClr val="8C564B"/></a:accent6><a:hlink><a:srgbClr val="0563C1"/></a:hlink><a:folHlink><a:srgbClr val="954F72"/></a:folHlink></a:clrScheme><a:fontScheme name="Suite"><a:majorFont><a:latin typeface="Calibri"/><a:ea typeface=""/><a:cs typeface=""/></a:majorFont><a:minorFont><a:latin typeface="Calibri"/><a:ea typeface=""/><a:cs typeface=""/></a:minorFont></a:fontScheme><a:fmtScheme name="Suite"><a:fillStyleLst><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:fillStyleLst><a:lnStyleLst><a:ln w="6350"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln><a:ln w="12700"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln><a:ln w="19050"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln></a:lnStyleLst><a:effectStyleLst><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle></a:effectStyleLst><a:bgFillStyleLst><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:bgFillStyleLst></a:fmtScheme></a:themeElements><a:objectDefaults/><a:extraClrSchemeLst/></a:theme>"#;

fn master() -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sldMaster {NS}><p:cSld><p:bg><p:bgRef idx="1001"><a:schemeClr val="bg1"/></p:bgRef></p:bg><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/><a:chOff x="0" y="0"/><a:chExt cx="0" cy="0"/></a:xfrm></p:grpSpPr></p:spTree></p:cSld><p:clrMap bg1="lt1" tx1="dk1" bg2="lt2" tx2="dk2" accent1="accent1" accent2="accent2" accent3="accent3" accent4="accent4" accent5="accent5" accent6="accent6" hlink="hlink" folHlink="folHlink"/><p:sldLayoutIdLst><p:sldLayoutId id="2147483649" r:id="rId1"/></p:sldLayoutIdLst><p:txStyles><p:titleStyle><a:lvl1pPr><a:defRPr sz="3200"/></a:lvl1pPr></p:titleStyle><p:bodyStyle><a:lvl1pPr><a:defRPr sz="1800"/></a:lvl1pPr></p:bodyStyle><p:otherStyle><a:lvl1pPr><a:defRPr sz="1800"/></a:lvl1pPr></p:otherStyle></p:txStyles></p:sldMaster>"#
    )
}

fn layout() -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sldLayout {NS} type="blank" preserve="1"><p:cSld name="Leer"><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/><a:chOff x="0" y="0"/><a:chExt cx="0" cy="0"/></a:xfrm></p:grpSpPr></p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sldLayout>"#
    )
}

const REL_NS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const R_OFFICE: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

pub fn render(data: &ReportData, composed: &Composed) -> Result<Vec<u8>> {
    let slides = build_slides(data, composed);
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opt = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let stored = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let put = |zip: &mut zip::ZipWriter<Cursor<Vec<u8>>>, name: &str, bytes: &[u8], o: SimpleFileOptions| -> Result<()> {
        zip.start_file(name, o)?;
        zip.write_all(bytes)?;
        Ok(())
    };

    let mut ct = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Default Extension="png" ContentType="image/png"/><Override PartName="/ppt/presentation.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml"/><Override PartName="/ppt/slideMasters/slideMaster1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideMaster+xml"/><Override PartName="/ppt/slideLayouts/slideLayout1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideLayout+xml"/><Override PartName="/ppt/theme/theme1.xml" ContentType="application/vnd.openxmlformats-officedocument.theme+xml"/><Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/><Override PartName="/docProps/app.xml" ContentType="application/vnd.openxmlformats-officedocument.extended-properties+xml"/>"#,
    );
    for i in 1..=slides.len() {
        ct.push_str(&format!(
            r#"<Override PartName="/ppt/slides/slide{i}.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slide+xml"/>"#
        ));
    }
    ct.push_str("</Types>");
    put(&mut zip, "[Content_Types].xml", ct.as_bytes(), opt)?;
    put(
        &mut zip,
        "_rels/.rels",
        format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="{REL_NS}"><Relationship Id="rId1" Type="{R_OFFICE}/officeDocument" Target="ppt/presentation.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/><Relationship Id="rId3" Type="{R_OFFICE}/extended-properties" Target="docProps/app.xml"/></Relationships>"#)
        .as_bytes(),
        opt,
    )?;

    let mut pres_rels = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="{REL_NS}"><Relationship Id="rIdMaster" Type="{R_OFFICE}/slideMaster" Target="slideMasters/slideMaster1.xml"/><Relationship Id="rIdTheme" Type="{R_OFFICE}/theme" Target="theme/theme1.xml"/>"#
    );
    let mut sld_ids = String::new();
    for i in 1..=slides.len() {
        pres_rels.push_str(&format!(r#"<Relationship Id="rIdS{i}" Type="{R_OFFICE}/slide" Target="slides/slide{i}.xml"/>"#));
        sld_ids.push_str(&format!(r#"<p:sldId id="{}" r:id="rIdS{i}"/>"#, 255 + i));
    }
    pres_rels.push_str("</Relationships>");
    put(&mut zip, "ppt/_rels/presentation.xml.rels", pres_rels.as_bytes(), opt)?;
    put(
        &mut zip,
        "ppt/presentation.xml",
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:presentation {NS} saveSubsetFonts="1"><p:sldMasterIdLst><p:sldMasterId id="2147483648" r:id="rIdMaster"/></p:sldMasterIdLst><p:sldIdLst>{sld_ids}</p:sldIdLst><p:sldSz cx="{SW}" cy="{SH}"/><p:notesSz cx="6858000" cy="9144000"/><p:defaultTextStyle><a:lvl1pPr><a:defRPr lang="{}"/></a:lvl1pPr></p:defaultTextStyle></p:presentation>"#,
            tr!("de-DE", "en-US")
        )
        .as_bytes(),
        opt,
    )?;
    put(&mut zip, "ppt/theme/theme1.xml", THEME.as_bytes(), opt)?;
    put(&mut zip, "ppt/slideMasters/slideMaster1.xml", master().as_bytes(), opt)?;
    put(
        &mut zip,
        "ppt/slideMasters/_rels/slideMaster1.xml.rels",
        format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="{REL_NS}"><Relationship Id="rId1" Type="{R_OFFICE}/slideLayout" Target="../slideLayouts/slideLayout1.xml"/><Relationship Id="rId2" Type="{R_OFFICE}/theme" Target="../theme/theme1.xml"/></Relationships>"#)
        .as_bytes(),
        opt,
    )?;
    put(&mut zip, "ppt/slideLayouts/slideLayout1.xml", layout().as_bytes(), opt)?;
    put(
        &mut zip,
        "ppt/slideLayouts/_rels/slideLayout1.xml.rels",
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="{REL_NS}"><Relationship Id="rId1" Type="{R_OFFICE}/slideMaster" Target="../slideMasters/slideMaster1.xml"/></Relationships>"#
        )
        .as_bytes(),
        opt,
    )?;
    for (k, s) in slides.iter().enumerate() {
        let i = k + 1;
        put(&mut zip, &format!("ppt/slides/slide{i}.xml"), s.xml.as_bytes(), opt)?;
        let mut rels = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="{REL_NS}"><Relationship Id="rIdLayout" Type="{R_OFFICE}/slideLayout" Target="../slideLayouts/slideLayout1.xml"/>"#
        );
        if let Some(img) = s.image {
            rels.push_str(&format!(
                r#"<Relationship Id="rIdImg" Type="{R_OFFICE}/image" Target="../media/image{}.png"/>"#,
                img + 1
            ));
        }
        rels.push_str("</Relationships>");
        put(&mut zip, &format!("ppt/slides/_rels/slide{i}.xml.rels"), rels.as_bytes(), opt)?;
    }
    for (i, f) in composed.figures.iter().enumerate() {
        put(&mut zip, &format!("ppt/media/image{}.png", i + 1), &f.png, stored)?;
    }
    let now = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ");
    let title = data.meta.title_or_default();
    put(
        &mut zip,
        "docProps/core.xml",
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:dcterms="http://purl.org/dc/terms/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><dc:title>{}</dc:title><dc:creator>{}</dc:creator><dcterms:created xsi:type="dcterms:W3CDTF">{now}</dcterms:created><dcterms:modified xsi:type="dcterms:W3CDTF">{now}</dcterms:modified></cp:coreProperties>"#,
            x(title),
            x(&data.meta.author)
        )
        .as_bytes(),
        opt,
    )?;
    put(
        &mut zip,
        "docProps/app.xml",
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/extended-properties"><Application>{} {APP_VERSION}</Application><Slides>{}</Slides></Properties>"#,
            x(APP_NAME),
            slides.len()
        )
        .as_bytes(),
        opt,
    )?;
    Ok(zip.finish()?.into_inner())
}

pub fn export(data: &ReportData, composed: &Composed, path: &Path) -> Result<()> {
    let bytes = render(data, composed)?;
    crate::io::write_atomic(path, |temp| Ok(std::fs::write(temp, bytes)?)).with_context(|| {
        tr_fmt!(
            "PowerPoint-Datei '{}' konnte nicht geschrieben werden",
            "Could not write PowerPoint file '{}'",
            path.display()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::report::{AnalysisOutput, document::compose};

    #[test]
    fn leading_empty_table_does_not_duplicate_first_result_table() {
        let mut section = AnalysisOutput::new("Analyse", "Ergebnisse", "");
        section.tables.push(Table::new("Leer", &["Wert"]));
        let mut result = Table::new("Kennwert", &["Wert"]);
        result.push(vec!["Messwert".into()]);
        section.tables.push(result);
        let data = ReportData {
            sections: vec![section],
            ..ReportData::default()
        };

        let slides = build_slides(&data, &compose(&data).unwrap());
        assert_eq!(slides.len(), 3); // Titel, Inhalt, Ergebnis
        assert!(slides[2].xml.contains("<a:t>Messwert</a:t>"));
    }
}
#[test]
fn source_slides_name_the_file_and_list_every_channel() {
    let mut table = Table::new("source.raw", &["Channel"]);
    for index in 0..28 {
        table.push(vec![format!("channel {index}.").into()]);
    }
    let data = ReportData {
        sources: vec![table.with_note("recorded at noon")],
        ..Default::default()
    };
    let slides = build_slides(&data, &crate::report::document::compose(&data).unwrap());
    assert!(slides.iter().any(|slide| slide.xml.contains("source.raw")));
    for index in 0..28 {
        assert!(slides.iter().any(|slide| slide.xml.contains(&format!("channel {index}."))), "{index}");
    }
    assert!(slides.iter().any(|slide| slide.xml.contains("recorded at noon")));
}
