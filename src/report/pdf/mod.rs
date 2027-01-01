//! PDF-Bericht ohne externe Abhängigkeiten: Deckblatt, Inhaltsverzeichnis,
//! Kapitel mit Aufzählungen, Tabellen (Zeilenumbruch, Kopfzeile auf Folgeseiten
//! wiederholt) und Abbildungen, Kopf-/Fußzeile mit „Seite x von y“.

pub(super) mod font;
mod writer;

use std::path::Path;

use anyhow::{Context, Result};

use super::document::{Block, Composed, ReportData, column_widths, creation_stamp, split_columns};
use super::model::{Table, Value};
use crate::APP_NAME;

use font::{sanitize, text_width, wrap};
use writer::{Image, Info, PageContent};

const PAGE_W: f64 = 595.28;
const PAGE_H: f64 = 841.89;
const LEFT: f64 = 56.0;
const RIGHT: f64 = PAGE_W - 56.0;
const TOP: f64 = 790.0;
const BOTTOM: f64 = 62.0;
const ACCENT: (f64, f64, f64) = (0.11, 0.30, 0.52);
const TEXT: (f64, f64, f64) = (0.12, 0.12, 0.12);

#[derive(Clone, Copy, PartialEq)]
enum Font {
    Regular,
    Bold,
    Italic,
}

impl Font {
    fn name(self) -> &'static str {
        match self {
            Font::Regular => "F1",
            Font::Bold => "F2",
            Font::Italic => "F3",
        }
    }
    fn bold(self) -> bool {
        self == Font::Bold
    }
}

type ContentsEntry = (u8, String, usize);
type CompletedLayout = (Vec<PageContent>, Vec<Image>, Vec<ContentsEntry>);

struct Layout {
    pages: Vec<PageContent>,
    ops: Vec<u8>,
    page_images: Vec<usize>,
    images: Vec<Image>,
    y: f64,
    /// (Ebene, Text, Seitenindex) für das Inhaltsverzeichnis
    toc: Vec<ContentsEntry>,
}

impl Layout {
    fn new() -> Self {
        Self {
            pages: vec![],
            ops: vec![],
            page_images: vec![],
            images: vec![],
            y: TOP,
            toc: vec![],
        }
    }

    fn page_index(&self) -> usize {
        self.pages.len()
    }

    fn new_page(&mut self) {
        let ops = std::mem::take(&mut self.ops);
        let images = std::mem::take(&mut self.page_images);
        self.pages.push(PageContent { ops, images });
        self.y = TOP;
    }

    fn finish(mut self) -> CompletedLayout {
        if !self.ops.is_empty() {
            self.new_page();
        }
        (self.pages, self.images, self.toc)
    }

    fn ensure(&mut self, h: f64) {
        if self.y - h < BOTTOM && self.y < TOP - 1.0 {
            self.new_page();
        }
    }

    fn raw(&mut self, s: &str) {
        self.ops.extend_from_slice(s.as_bytes());
    }

    fn text(&mut self, x: f64, y: f64, size: f64, f: Font, color: (f64, f64, f64), s: &str) {
        self.raw(&format!(
            "BT /{} {size:.2} Tf {:.3} {:.3} {:.3} rg {x:.2} {y:.2} Td (",
            f.name(),
            color.0,
            color.1,
            color.2
        ));
        for b in font::encode(s) {
            match b {
                b'(' | b')' | b'\\' => {
                    self.ops.push(b'\\');
                    self.ops.push(b);
                }
                b'\r' | b'\n' => self.ops.push(b' '),
                _ => self.ops.push(b),
            }
        }
        self.raw(") Tj ET\n");
    }

    fn fill_rect(&mut self, x: f64, y: f64, w: f64, h: f64, c: (f64, f64, f64)) {
        self.raw(&format!("{:.3} {:.3} {:.3} rg {x:.2} {y:.2} {w:.2} {h:.2} re f\n", c.0, c.1, c.2));
    }

    fn line(&mut self, x1: f64, y1: f64, x2: f64, y2: f64, width: f64, c: (f64, f64, f64)) {
        self.raw(&format!(
            "{:.3} {:.3} {:.3} RG {width:.2} w {x1:.2} {y1:.2} m {x2:.2} {y2:.2} l S\n",
            c.0, c.1, c.2
        ));
    }

    fn paragraph(&mut self, s: &str, size: f64, f: Font, indent: f64) {
        let lead = size * 1.35;
        for l in wrap(&sanitize(s), size, f.bold(), RIGHT - LEFT - indent) {
            self.ensure(lead);
            self.y -= lead;
            self.text(LEFT + indent, self.y + 0.25 * size, size, f, TEXT, &l);
        }
    }

    fn heading(&mut self, level: u8, s: &str) {
        let (size, space) = if level == 1 { (15.0, 18.0) } else { (12.0, 12.0) };
        // Überschrift nicht allein am Seitenende
        self.ensure(space + size + 90.0);
        if self.y < TOP - 1.0 {
            self.y -= space;
        }
        let s = sanitize(s);
        self.toc.push((level, s.clone(), self.page_index()));
        for l in wrap(&s, size, true, RIGHT - LEFT) {
            self.y -= size * 1.3;
            self.text(LEFT, self.y + 0.25 * size, size, Font::Bold, ACCENT, &l);
        }
        if level == 1 {
            self.y -= 4.0;
            self.line(LEFT, self.y, RIGHT, self.y, 0.8, ACCENT);
        }
        self.y -= 6.0;
    }

    fn bullets(&mut self, items: &[String]) {
        let size = 10.0;
        let lead = size * 1.35;
        for it in items {
            let lines = wrap(&sanitize(it), size, false, RIGHT - LEFT - 14.0);
            for (k, l) in lines.iter().enumerate() {
                self.ensure(lead);
                self.y -= lead;
                if k == 0 {
                    self.text(LEFT + 2.0, self.y + 2.5, size, Font::Regular, ACCENT, "•");
                }
                self.text(LEFT + 14.0, self.y + 2.5, size, Font::Regular, TEXT, l);
            }
            self.y -= 2.0;
        }
        self.y -= 4.0;
    }

    fn table(&mut self, t: &Table) {
        const MAX_COLUMNS: usize = 8;
        if t.headers.len() > MAX_COLUMNS {
            for (k, part) in split_columns(t, MAX_COLUMNS).iter().enumerate() {
                if k > 0 {
                    self.new_page();
                }
                self.table(part);
            }
            return;
        }
        let ncol = t.headers.len().max(1);
        let size = if ncol > 6 { 7.2 } else { 8.5 };
        let pad = 3.0;
        let lead = size * 1.25;
        let avail = RIGHT - LEFT;
        let headers: Vec<String> = t.headers.iter().map(|h| sanitize(h)).collect();
        let text: Vec<Vec<String>> = t.display_rows().iter().map(|r| r.iter().map(|s| sanitize(s)).collect()).collect();
        let widths = column_widths(&headers, &text, size, pad, avail);
        let rows: Vec<Vec<(String, bool)>> = text
            .into_iter()
            .zip(&t.rows)
            .map(|(cells, values)| {
                let mut cells = cells.into_iter().zip(values).map(|(s, v)| (s, matches!(v, Value::Num(_) | Value::Int(_))));
                (0..ncol).map(|_| cells.next().unwrap_or_default()).collect()
            })
            .collect();
        let total_w: f64 = widths.iter().sum();
        if !t.title.is_empty() {
            self.ensure(14.0 + 3.0 * lead + 2.0 * pad);
            self.y -= 13.0;
            self.text(LEFT, self.y + 2.0, 9.5, Font::Bold, TEXT, &sanitize(&t.title));
            self.y -= 3.0;
        }
        let line_limit = (((TOP - BOTTOM) / 2.0 - 2.0 * pad) / lead).floor() as usize;
        let wrap_cell = |text: &str, width: f64, bold: bool| {
            let mut lines = wrap(text, size, bold, width - 2.0 * pad);
            if lines.len() > line_limit {
                lines.truncate(line_limit);
                lines[line_limit - 1] = tr!("[gekürzt]", "[truncated]").into();
            }
            lines
        };
        let draw_row = |me: &mut Layout, cells: &[(String, bool)], header: bool, zebra: bool| {
            let f = if header { Font::Bold } else { Font::Regular };
            let wrapped: Vec<Vec<String>> = cells.iter().zip(&widths).map(|((s, _), w)| wrap_cell(s, *w, header)).collect();
            let nl = wrapped.iter().map(|l| l.len()).max().unwrap_or(1).max(1);
            let h = nl as f64 * lead + 2.0 * pad;
            let top = me.y;
            if header {
                me.fill_rect(LEFT, top - h, total_w, h, (0.86, 0.90, 0.95));
            } else if zebra {
                me.fill_rect(LEFT, top - h, total_w, h, (0.965, 0.97, 0.98));
            }
            let mut x = LEFT;
            for (c, lines) in wrapped.iter().enumerate() {
                let right = cells[c].1 && !header;
                for (k, l) in lines.iter().enumerate() {
                    let ty = top - pad - (k as f64 + 1.0) * lead + 0.28 * size;
                    let tx = if right { x + widths[c] - pad - text_width(l, size, false) } else { x + pad };
                    me.text(tx, ty, size, f, TEXT, l);
                }
                x += widths[c];
            }
            me.line(LEFT, top - h, LEFT + total_w, top - h, 0.4, (0.75, 0.75, 0.75));
            me.y = top - h;
            h
        };
        let header_cells: Vec<(String, bool)> = headers.iter().map(|h| (h.clone(), false)).collect();
        let row_h = |cells: &[(String, bool)], bold: bool| -> f64 {
            cells
                .iter()
                .zip(&widths)
                .map(|((s, _), w)| wrap_cell(s, *w, bold).len())
                .max()
                .unwrap_or(1)
                .max(1) as f64
                * lead
                + 2.0 * pad
        };
        let hh = row_h(&header_cells, true);
        self.ensure(hh + row_h(rows.first().map(|r| &r[..]).unwrap_or(&header_cells), false));
        draw_row(self, &header_cells, true, false);
        for (i, r) in rows.iter().enumerate() {
            let h = row_h(r, false);
            if self.y - h < BOTTOM {
                self.new_page();
                draw_row(self, &header_cells, true, false);
            }
            draw_row(self, r, false, i % 2 == 1);
        }
        if let Some(n) = &t.note {
            for l in wrap(&sanitize(n), 7.8, false, avail) {
                self.ensure(11.0);
                self.y -= 11.0;
                self.text(LEFT, self.y + 2.0, 7.8, Font::Italic, (0.35, 0.35, 0.35), &l);
            }
        }
        self.y -= 10.0;
    }

    fn figure(&mut self, png: &[u8], caption: &str) -> Result<()> {
        let img = image::load_from_memory(png).context(tr!("Abbildung lesen", "Read figure"))?.to_rgb8();
        let (iw, ih) = img.dimensions();
        let w = RIGHT - LEFT;
        let h = w * ih as f64 / iw as f64;
        let caption = wrap(&sanitize(caption), 8.5, false, w);
        let caption_h = 11.0 * caption.len() as f64;
        self.ensure(h + 15.0 + caption_h);
        let idx = self.images.len();
        self.images.push(Image {
            width: iw,
            height: ih,
            rgb: img.into_raw(),
        });
        self.page_images.push(idx);
        self.y -= h + 4.0;
        self.raw(&format!("q {w:.2} 0 0 {h:.2} {LEFT:.2} {:.2} cm /Im{idx} Do Q\n", self.y));
        self.y -= 2.0;
        for line in &caption {
            self.y -= 11.0;
            let x = LEFT + (w - text_width(line, 8.5, false)).max(0.0) / 2.0;
            self.text(x, self.y + 2.0, 8.5, Font::Italic, (0.3, 0.3, 0.3), line);
        }
        self.y -= 12.0;
        Ok(())
    }
}

/// Deckblatt als Inhaltsstrom.
fn title_page(data: &ReportData) -> Vec<u8> {
    let mut l = Layout::new();
    l.fill_rect(0.0, PAGE_H - 150.0, PAGE_W, 150.0, ACCENT);
    l.text(LEFT, PAGE_H - 60.0, 11.0, Font::Bold, (1.0, 1.0, 1.0), APP_NAME);
    l.text(
        LEFT,
        PAGE_H - 78.0,
        9.0,
        Font::Regular,
        (0.85, 0.9, 1.0),
        tr!("Messdatenanalyse und Prüfbericht", "Measurement data analysis and test report"),
    );
    let title = data.meta.title_or_default();
    l.y = PAGE_H - 230.0;
    for line in wrap(&sanitize(title), 26.0, true, RIGHT - LEFT) {
        l.y -= 32.0;
        l.text(LEFT, l.y, 26.0, Font::Bold, TEXT, &line);
    }
    if !data.meta.subtitle.trim().is_empty() {
        l.y -= 8.0;
        for line in wrap(&sanitize(&data.meta.subtitle), 14.0, false, RIGHT - LEFT) {
            l.y -= 19.0;
            l.text(LEFT, l.y, 14.0, Font::Regular, (0.3, 0.3, 0.3), &line);
        }
    }
    l.y -= 40.0;
    l.line(LEFT, l.y, RIGHT, l.y, 0.6, (0.7, 0.7, 0.7));
    l.y -= 10.0;
    for (k, v) in data.meta.rows() {
        if l.y - 18.0 < 75.0 {
            break;
        }
        let mut lines = wrap(&sanitize(&v), 11.0, false, RIGHT - LEFT - 160.0);
        let count = ((l.y - 18.0 - 75.0) / 15.0).floor() as usize + 1;
        if lines.len() > count {
            lines.truncate(count);
            lines[count - 1] = tr!("[gekürzt]", "[truncated]").into();
        }
        l.y -= 18.0;
        l.text(LEFT, l.y, 11.0, Font::Bold, (0.3, 0.3, 0.3), &sanitize(&k));
        for (i, line) in lines.iter().enumerate() {
            if i > 0 {
                l.y -= 15.0;
            }
            l.text(LEFT + 160.0, l.y, 11.0, Font::Regular, TEXT, line);
        }
    }
    let stamp = creation_stamp();
    l.text(LEFT, 50.0, 8.5, Font::Italic, (0.45, 0.45, 0.45), &sanitize(&stamp));
    l.ops
}

/// Erzeugt den PDF-Bericht als Bytes.
pub fn render(data: &ReportData, composed: &Composed) -> Result<Vec<u8>> {
    let mut l = Layout::new();
    for b in &composed.blocks {
        match b {
            Block::Heading(level, s) => l.heading(*level, s),
            Block::Paragraph(s) => l.paragraph(s, 10.0, Font::Regular, 0.0),
            Block::Bullets(items) => l.bullets(items),
            Block::Table(t) => l.table(t),
            Block::Figure(i) => {
                let f = &composed.figures[*i];
                l.figure(&f.png, &f.caption)?
            }
            Block::PageBreak => l.new_page(),
        }
    }
    let (body, images, toc) = l.finish();

    // Inhaltsverzeichnis (Seitenzahlen erst nach dem Satz bekannt)
    let per_page = 38;
    let toc_pages = toc.len().div_ceil(per_page).max(1);
    let offset = 1 + toc_pages; // Deckblatt + Verzeichnis
    let mut toc_layout = Layout::new();
    for (k, chunk) in toc.chunks(per_page).enumerate() {
        if k > 0 {
            toc_layout.new_page();
        }
        if k == 0 {
            toc_layout.y -= 22.0;
            toc_layout.text(LEFT, toc_layout.y, 17.0, Font::Bold, ACCENT, tr!("Inhalt", "Contents"));
            toc_layout.y -= 14.0;
        }
        for (level, text, page) in chunk {
            toc_layout.y -= if *level == 1 { 20.0 } else { 15.5 };
            let indent = if *level == 1 { 0.0 } else { 16.0 };
            let f = if *level == 1 { Font::Bold } else { Font::Regular };
            let size = if *level == 1 { 10.5 } else { 9.5 };
            let num = (page + offset + 1).to_string();
            let nw = text_width(&num, size, f.bold());
            let max_w = RIGHT - LEFT - indent - nw - 20.0;
            let mut t = text.clone();
            while text_width(&t, size, f.bold()) > max_w && t.chars().count() > 4 {
                t.pop();
                t.pop();
                t.push('…');
            }
            toc_layout.text(LEFT + indent, toc_layout.y, size, f, TEXT, &t);
            // Führungspunkte
            let start = LEFT + indent + text_width(&t, size, f.bold()) + 6.0;
            let end = RIGHT - nw - 6.0;
            if end > start {
                let dots = ((end - start) / text_width(".", size, false)).floor() as usize;
                toc_layout.text(start, toc_layout.y, size, Font::Regular, (0.6, 0.6, 0.6), &".".repeat(dots));
            }
            toc_layout.text(RIGHT - nw, toc_layout.y, size, f, TEXT, &num);
        }
    }
    let (toc_pages_content, _, _) = toc_layout.finish();

    let mut pages = vec![PageContent {
        ops: title_page(data),
        images: vec![],
    }];
    pages.extend(toc_pages_content);
    pages.extend(body);
    let total = pages.len();
    let title = sanitize(data.meta.title_or_default());
    let date = sanitize(&data.meta.date);
    for (p, page) in pages.iter_mut().enumerate().skip(1) {
        let mut l = Layout::new();
        let mut t = title.clone();
        while text_width(&t, 8.0, false) > 300.0 && t.chars().count() > 4 {
            t.pop();
            t.pop();
            t.push('…');
        }
        l.text(LEFT, PAGE_H - 34.0, 8.0, Font::Regular, (0.4, 0.4, 0.4), &t);
        let app = sanitize(APP_NAME);
        l.text(RIGHT - text_width(&app, 8.0, true), PAGE_H - 34.0, 8.0, Font::Bold, ACCENT, &app);
        l.line(LEFT, PAGE_H - 40.0, RIGHT, PAGE_H - 40.0, 0.5, (0.75, 0.75, 0.75));
        l.line(LEFT, 42.0, RIGHT, 42.0, 0.5, (0.75, 0.75, 0.75));
        let s = tr_fmt!("Seite {} von {}", "Page {} of {}", p + 1, total);
        l.text(RIGHT - text_width(&s, 8.0, false), 30.0, 8.0, Font::Regular, (0.4, 0.4, 0.4), &s);
        if !date.is_empty() {
            l.text(LEFT, 30.0, 8.0, Font::Regular, (0.4, 0.4, 0.4), &date);
        }
        page.ops.extend_from_slice(&l.ops);
    }
    let info = Info {
        title: &data.meta.title,
        author: &data.meta.author,
        subject: &data.meta.project,
        creator: APP_NAME,
    };
    Ok(writer::write_pdf(&pages, &images, (PAGE_W, PAGE_H), &info))
}

pub fn export(data: &ReportData, composed: &Composed, path: &Path) -> Result<()> {
    let bytes = render(data, composed)?;
    crate::io::write_atomic(path, |temp| Ok(std::fs::write(temp, bytes)?))
        .with_context(|| tr_fmt!("PDF '{}' konnte nicht geschrieben werden", "Could not write PDF file '{}'", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oversized_pdf_rows_and_wide_tables_stay_within_page_layout() {
        let mut table = Table::new("Wide", &[]);
        table.headers = (0..15).map(|index| format!("column {index}")).collect();
        table.push((0..15).map(|_| "long value ".repeat(1200).into()).collect());
        let mut layout = Layout::new();
        layout.table(&table);
        assert!(layout.page_index() >= 1);
        assert!(layout.y >= BOTTOM - 10.1);
        let data = ReportData {
            meta: super::super::document::ReportMeta {
                comment: "Long comment ".repeat(2500),
                ..Default::default()
            },
            ..Default::default()
        };
        let cover = title_page(&data);
        assert!(cover.len() < 15_000);
    }
}
