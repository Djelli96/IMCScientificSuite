//! Berichtsinhalt: Metadaten + Analyseergebnisse, aufbereitet als Folge von
//! [`Block`]s. PDF und Word setzen diese Blöcke fortlaufend, PowerPoint und Excel
//! greifen direkt auf die Abschnitte zu.

use anyhow::Result;

use super::model::{AnalysisOutput, PlotSpec, Table};
use super::pdf::font::text_width;
use super::plots;

#[derive(Clone, Debug, Default)]
pub struct ReportMeta {
    pub title: String,
    pub subtitle: String,
    pub author: String,
    pub company: String,
    pub project: String,
    pub test_object: String,
    pub date: String,
    pub comment: String,
}

impl ReportMeta {
    pub(crate) fn title_or_default(&self) -> &str {
        if self.title.trim().is_empty() {
            tr!("Messbericht", "Measurement report")
        } else {
            &self.title
        }
    }

    /// Kennwerte für das Deckblatt (nur ausgefüllte Felder).
    pub fn rows(&self) -> Vec<(String, String)> {
        [
            (tr!("Projekt", "Project"), &self.project),
            (tr!("Prüfling / Messobjekt", "Test specimen / measurement object"), &self.test_object),
            (tr!("Bearbeiter", "Author"), &self.author),
            (tr!("Firma / Abteilung", "Company / department"), &self.company),
            (tr!("Datum", "Date"), &self.date),
            (tr!("Bemerkung", "Comment"), &self.comment),
        ]
        .into_iter()
        .filter(|(_, v)| !v.trim().is_empty())
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect()
    }
}

pub(crate) fn creation_stamp() -> String {
    use crate::{APP_NAME, APP_VERSION};
    let now = chrono::Local::now();
    let date = now.format(tr!("%d.%m.%Y %H:%M", "%Y-%m-%d %H:%M"));
    tr_fmt!(
        "Erstellt mit {APP_NAME} {APP_VERSION} am {date}",
        "Created with {APP_NAME} {APP_VERSION} on {date}"
    )
}

#[derive(Clone, Debug)]
pub struct ReportOptions {
    pub include_plots: bool,
    /// Höchstzahl Tabellenzeilen im Fließtext-Bericht (PDF/Word)
    pub max_table_rows: usize,
    /// Bildgröße in Pixeln
    pub image_size: (u32, u32),
}

impl Default for ReportOptions {
    fn default() -> Self {
        Self {
            include_plots: true,
            max_table_rows: 150,
            image_size: (plots::WIDTH, plots::HEIGHT),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ReportData {
    pub meta: ReportMeta,
    /// Beschreibung der Datengrundlage (Dateien, Kanäle, Abtastraten)
    pub sources: Vec<Table>,
    pub sections: Vec<AnalysisOutput>,
    pub options: ReportOptions,
}

/// Ein gerendertes Diagramm.
#[derive(Clone, Debug)]
pub struct Figure {
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub caption: String,
}

#[derive(Clone, Debug)]
pub enum Block {
    /// Ebene 1 = Kapitel, 2 = Unterkapitel
    Heading(u8, String),
    Paragraph(String),
    Bullets(Vec<String>),
    Table(Table),
    Figure(usize),
    PageBreak,
}

/// Fertig aufbereiteter Bericht: Blöcke + gerenderte Abbildungen.
pub struct Composed {
    pub blocks: Vec<Block>,
    pub figures: Vec<Figure>,
    /// Abbildungen je Abschnitt (Index in `figures`), parallel zu `ReportData::sections`
    pub section_figures: Vec<Vec<usize>>,
}

/// Kapitel in Reihenfolge ihres ersten Auftretens; Abschnitte gleichen Kapitels gruppiert.
pub fn chapters(data: &ReportData) -> Vec<(String, Vec<usize>)> {
    let mut out: Vec<(String, Vec<usize>)> = Vec::new();
    for (i, s) in data.sections.iter().enumerate() {
        match out.iter_mut().find(|c| c.0 == s.section) {
            Some(c) => c.1.push(i),
            None => out.push((s.section.clone(), vec![i])),
        }
    }
    out
}

pub fn section_title(s: &AnalysisOutput) -> String {
    if s.channel.is_empty() {
        s.title.clone()
    } else {
        format!("{} – {}", s.title, s.channel)
    }
}

/// Kürzt eine Tabelle auf `max` Zeilen (mit Hinweis).
pub fn truncate_table(t: &Table, max: usize) -> Table {
    if t.rows.len() <= max {
        return t.clone();
    }
    let mut c = t.clone();
    c.rows.truncate(max);
    let note = tr_fmt!(
        "Gekürzt: {} von {} Zeilen dargestellt (vollständig im Excel-Export).",
        "Truncated: {} of {} rows shown (see the Excel export for all rows).",
        max,
        t.rows.len()
    );
    c.note = Some(match &t.note {
        Some(n) => format!("{n} {note}"),
        None => note,
    });
    c
}

/// Zerlegt breite Tabellen in Blöcke mit höchstens `max` Spalten; die erste Spalte
/// (Bezeichnung) steht in jedem Block.
pub fn split_columns(t: &Table, max: usize) -> Vec<Table> {
    let n = t.headers.len();
    if n <= max || max < 2 {
        return vec![t.clone()];
    }
    (1..n)
        .step_by(max - 1)
        .map(|start| {
            let end = (start + max - 1).min(n);
            let columns: Vec<usize> = std::iter::once(0).chain(start..end).collect();
            Table {
                title: if end == start + 1 {
                    tr_fmt!("{} (Spalte {end})", "{} (column {end})", t.title)
                } else {
                    tr_fmt!("{} (Spalten {}–{})", "{} (columns {}–{})", t.title, start + 1, end)
                },
                headers: columns.iter().map(|&i| t.headers[i].clone()).collect(),
                rows: t
                    .rows
                    .iter()
                    .map(|row| columns.iter().map(|&i| row.get(i).cloned().unwrap_or_else(|| "".into())).collect())
                    .collect(),
                note: if end == n { t.note.clone() } else { None },
            }
        })
        .collect()
}

/// Spaltenbreiten nach Inhalt (Punkt, einschließlich `pad` je Seite). Passt die
/// natürliche Breite nicht in `avail`, werden nur breite Textspalten schmaler.
pub(crate) fn column_widths(headers: &[String], rows: &[Vec<String>], size: f64, pad: f64, avail: f64) -> Vec<f64> {
    let ncol = headers.len().max(1);
    let mut natural = vec![20.0f64; ncol];
    // Mindestbreite: längstes Einzelwort, damit Wörter möglichst nicht getrennt werden
    let mut min_word = vec![2.0 * pad; ncol];
    let cells = headers.iter().enumerate().map(|(c, h)| (c, h, true));
    let cells = cells.chain(rows.iter().take(300).flat_map(|r| r.iter().take(ncol).enumerate().map(|(c, s)| (c, s, false))));
    for (c, text, bold) in cells {
        for line in text.split('\n') {
            natural[c] = natural[c].max(text_width(line, size, bold) + 2.0 * pad);
            let word = line.split(' ').map(|w| text_width(w, size, bold)).fold(0.0, f64::max);
            min_word[c] = min_word[c].max(word + 2.0 * pad);
        }
    }
    if natural.iter().sum::<f64>() <= avail {
        return natural;
    }
    let fair = avail / ncol as f64;
    let mut w: Vec<f64> = natural.iter().zip(&min_word).map(|(n, m)| n.min(fair.max(*m).min(1.8 * fair))).collect();
    let used: f64 = w.iter().sum();
    if used > avail {
        w.iter_mut().for_each(|x| *x *= avail / used);
    }
    let rest = avail - w.iter().sum::<f64>();
    let want: f64 = natural.iter().zip(&w).map(|(n, a)| n - a).sum();
    if want > 0.0 {
        for (wi, n) in w.iter_mut().zip(&natural) {
            *wi += rest * (n - *wi) / want;
        }
    }
    w
}

/// Rendert alle Diagramme (parallel) und erzeugt die Blockfolge.
pub fn compose(data: &ReportData) -> Result<Composed> {
    let (w, h) = data.options.image_size;
    let chapters = chapters(data);
    // Diagramme parallel rendern – bei vielen Abschnitten deutlich schneller
    let specs: Vec<(usize, &PlotSpec)> = if data.options.include_plots {
        chapters
            .iter()
            .flat_map(|(_, sections)| sections)
            .flat_map(|&i| data.sections[i].plots.iter().map(move |p| (i, p)))
            .collect()
    } else {
        vec![]
    };
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(8);
    let chunk = specs.len().div_ceil(threads).max(1);
    let language = crate::locale::Language::current();
    let rendered: Vec<Result<Vec<u8>>> = std::thread::scope(|sc| {
        let handles: Vec<_> = specs
            .chunks(chunk)
            .map(|part| {
                sc.spawn(move || {
                    language.set();
                    part.iter().map(|(_, p)| plots::render_png(p, w, h)).collect::<Vec<_>>()
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|hd| {
                hd.join().unwrap_or_else(|_| {
                    vec![Err(anyhow::anyhow!(tr!(
                        "Diagramm-Thread abgebrochen",
                        "Plot rendering thread stopped unexpectedly"
                    )))]
                })
            })
            .collect()
    });
    let mut figures = Vec::new();
    let mut section_figures = vec![Vec::new(); data.sections.len()];
    for ((sec, spec), png) in specs.iter().zip(rendered) {
        let png = png?;
        let n = figures.len() + 1;
        section_figures[*sec].push(figures.len());
        figures.push(Figure {
            png,
            width: w,
            height: h,
            caption: tr_fmt!("Abbildung {n}: {}", "Figure {n}: {}", spec.title()),
        });
    }

    let mut blocks = Vec::new();
    let mut chapter_no = 0;
    if !data.sources.is_empty() {
        chapter_no += 1;
        blocks.push(Block::Heading(1, tr_fmt!("{chapter_no} Datengrundlage", "{chapter_no} Data sources")));
        for t in &data.sources {
            blocks.push(Block::Table(truncate_table(t, data.options.max_table_rows)));
        }
    }
    for (name, idx) in chapters {
        chapter_no += 1;
        blocks.push(Block::Heading(1, format!("{chapter_no} {name}")));
        for (k, i) in idx.iter().enumerate() {
            let s = &data.sections[*i];
            blocks.push(Block::Heading(2, format!("{chapter_no}.{} {}", k + 1, section_title(s))));
            if !s.summary.is_empty() {
                blocks.push(Block::Bullets(s.summary.clone()));
            }
            for t in &s.tables {
                if !t.rows.is_empty() {
                    blocks.push(Block::Table(truncate_table(t, data.options.max_table_rows)));
                }
            }
            for f in &section_figures[*i] {
                blocks.push(Block::Figure(*f));
            }
        }
    }
    Ok(Composed {
        blocks,
        figures,
        section_figures,
    })
}

/// Zeilen eines Textes ohne Wagenrücklauf (CRLF, CR und LF gelten als Umbruch).
pub(crate) fn text_lines(s: &str) -> Vec<String> {
    s.replace("\r\n", "\n").split(['\n', '\r']).map(str::to_string).collect()
}

/// XML-Sonderzeichen maskieren (DOCX/PPTX) und unzulässige Steuerzeichen entfernen.
pub fn xml_escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&apos;"),
            c if (c as u32) < 0x20 && c != '\t' && c != '\n' && c != '\r' => {}
            c => o.push(c),
        }
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn figures_are_numbered_in_chapter_order() {
        let sections = [("A", "A1"), ("B", "B1"), ("A", "A2")]
            .into_iter()
            .map(|(chapter, title)| {
                let mut section = AnalysisOutput::new(chapter, title, "");
                section.plots.push(PlotSpec::xy(title, "", "", vec![]));
                section
            })
            .collect();
        let report = ReportData {
            sections,
            options: ReportOptions {
                image_size: (640, 480),
                ..ReportOptions::default()
            },
            ..ReportData::default()
        };
        let composed = compose(&report).unwrap();
        let captions: Vec<_> = composed
            .blocks
            .iter()
            .filter_map(|b| match b {
                Block::Figure(i) => Some(composed.figures[*i].caption.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(captions, ["Abbildung 1: A1", "Abbildung 2: A2", "Abbildung 3: B1"]);
        assert_eq!(composed.section_figures, [vec![0], vec![2], vec![1]]);
    }
}
