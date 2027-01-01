//! Gemeinsames Ergebnismodell: Jede Analyse liefert ein [`AnalysisOutput`] mit
//! Tabellen und Diagrammbeschreibungen ([`PlotSpec`]). Dieselben Daten werden in der
//! Oberfläche angezeigt und von allen Exportern (PDF, DOCX, PPTX, XLSX) verwendet.

use std::fmt::Write as _;

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Num(f64),
    Int(i64),
    Text(String),
    Bool(bool),
}

impl Value {
    pub fn display(&self) -> String {
        match self {
            Value::Num(v) => fmt_num(*v),
            Value::Int(v) => v.to_string(),
            Value::Text(s) => s.clone(),
            Value::Bool(b) => {
                if *b {
                    tr!("ja", "yes").into()
                } else {
                    tr!("nein", "no").into()
                }
            }
        }
    }
}

impl From<f64> for Value {
    fn from(v: f64) -> Self {
        Value::Num(v)
    }
}
impl From<usize> for Value {
    fn from(v: usize) -> Self {
        Value::Int(v as i64)
    }
}
impl From<i32> for Value {
    fn from(v: i32) -> Self {
        Value::Int(v as i64)
    }
}
impl From<i64> for Value {
    fn from(v: i64) -> Self {
        Value::Int(v)
    }
}
impl From<&str> for Value {
    fn from(v: &str) -> Self {
        Value::Text(v.to_string())
    }
}
impl From<String> for Value {
    fn from(v: String) -> Self {
        Value::Text(v)
    }
}
impl From<bool> for Value {
    fn from(v: bool) -> Self {
        Value::Bool(v)
    }
}

/// Zahl mit bis zu 6 signifikanten Stellen und lokalisiertem Dezimaltrennzeichen.
pub fn fmt_num(v: f64) -> String {
    localize(plain_num(v))
}

/// Wie [`fmt_num`], aber immer mit Dezimalpunkt.
pub(crate) fn plain_num(v: f64) -> String {
    if v.is_nan() {
        return "–".into();
    }
    if v.is_infinite() {
        return if v > 0.0 { "∞".into() } else { "-∞".into() };
    }
    if v == 0.0 {
        return "0".into();
    }
    let a = v.abs();
    if !(1e-3..1e7).contains(&a) {
        // Große Zahlen behalten alle 6 Stellen, 1.2340e-5 → 1,234e-5
        let s = if a < 1.0 { format!("{v:.4e}") } else { format!("{v:.5e}") };
        let (m, e) = s.split_once('e').unwrap();
        let m = trim_zeros(m);
        format!("{m}e{e}")
    } else {
        // Ganze Stellen werden nie gerundet weggelassen: 1000049 bleibt 1000049.
        let digits = (6 - (a.log10().floor() as i32 + 1)).clamp(0, 9) as usize;
        trim_zeros(&format!("{v:.digits$}"))
    }
}

/// Dezimalpunkt durch das Trennzeichen der Berichtssprache ersetzen.
pub(crate) fn localize(s: String) -> String {
    if crate::locale::Language::current() == crate::locale::Language::German {
        s.replace('.', ",")
    } else {
        s
    }
}

/// Zahl mit fester Zahl an Nachkommastellen, ohne überflüssige Nullen.
pub fn fmt_fixed(v: f64, decimals: usize) -> String {
    if !v.is_finite() {
        return fmt_num(v);
    }
    let s = trim_zeros(&format!("{v:.decimals$}"));
    localize(if s == "-0" { "0".into() } else { s })
}

/// Volle Genauigkeit: kürzeste Darstellung, die den Messwert eindeutig wiedergibt.
pub fn fmt_exact(v: f64) -> String {
    if !v.is_finite() {
        return fmt_num(v);
    }
    let a = v.abs();
    localize(if a == 0.0 || (1e-6..1e15).contains(&a) {
        v.to_string()
    } else {
        format!("{v:e}")
    })
}

/// Messwert und Grenzwert so, dass verschiedene Zahlen nie gleich aussehen:
/// 12.00004 gegen 12 ergibt „12,00004“ und „12“ statt zweimal „12“.
pub fn fmt_against(value: f64, limit: f64) -> (String, String) {
    let short = (fmt_num(value), fmt_num(limit));
    if short.0 != short.1 || value == limit || !value.is_finite() || !limit.is_finite() {
        return short;
    }
    let decimals = decimals_for(value - limit);
    let fixed = (fmt_fixed(value, decimals), fmt_fixed(limit, decimals));
    if decimals <= 12 && fixed.0 != fixed.1 {
        fixed
    } else {
        (fmt_exact(value), fmt_exact(limit))
    }
}

/// Nachkommastellen, mit denen ein Abstand `gap` sichtbar bleibt (eine Stelle Reserve).
fn decimals_for(gap: f64) -> usize {
    (1.0 - gap.abs().log10()).ceil().clamp(0.0, 17.0) as usize
}

/// Zeitwert in Sekunden. Ab 1000 s zählen Nachkommastellen statt signifikanter
/// Stellen, sonst fielen lange Aufnahmen auf volle Sekunden zusammen.
pub fn fmt_time(v: f64, decimals: usize) -> String {
    let a = v.abs();
    if (1e3..1e12).contains(&a) {
        fmt_fixed(v, decimals.max(3))
    } else if decimals > 0 && (1e-3..1e3).contains(&a) {
        fmt_fixed(v, decimals.max((5.0 - a.log10().floor()) as usize))
    } else {
        fmt_num(v)
    }
}

/// Zeile, Spalte und Wert einer Zahlenzelle.
type NumberCell = (usize, usize, f64);

/// Zellen, deren Werte verschieden sind, aber gleich angezeigt würden, und die zur
/// Unterscheidung nötigen Nachkommastellen. Rundungsrauschen zählt nicht als Unterschied.
fn colliding(group: &mut [NumberCell], show: impl Fn(f64) -> String, noise: f64) -> (Vec<NumberCell>, usize) {
    group.sort_by(|a, b| a.2.total_cmp(&b.2));
    let mut hits = Vec::new();
    let mut decimals = 0;
    for pair in group.windows(2) {
        let (a, b) = (pair[0].2, pair[1].2);
        let tolerance = (4.0 * f64::EPSILON * a.abs().max(b.abs())).max(noise);
        if b - a > tolerance && show(a) == show(b) {
            decimals = decimals.max(decimals_for(b - a));
            hits.extend_from_slice(pair);
        }
    }
    (hits, decimals)
}

fn trim_zeros(s: &str) -> String {
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        s.to_string()
    }
}

#[derive(Clone, Debug, Default)]
pub struct Table {
    pub title: String,
    pub headers: Vec<String>,
    pub rows: Vec<Vec<Value>>,
    pub note: Option<String>,
}

impl Table {
    pub fn new(title: impl Into<String>, headers: &[&str]) -> Self {
        Self {
            title: title.into(),
            headers: headers.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        }
    }

    /// Zweispaltige Tabelle „Kennwert | Wert | Einheit“.
    pub fn key_values(title: impl Into<String>, rows: Vec<(&str, Value, &str)>) -> Self {
        let mut t = Table::new(title, &[tr!("Kennwert", "Metric"), tr!("Wert", "Value"), tr!("Einheit", "Unit")]);
        for (k, v, u) in rows {
            t.rows.push(vec![Value::Text(k.to_string()), v, Value::Text(u.to_string())]);
        }
        t
    }

    pub fn push(&mut self, row: Vec<Value>) {
        self.rows.push(row);
    }

    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.note = Some(note.into());
        self
    }

    /// Alle Zellen als Text. Zeitwerte bleiben auch bei großem Zeitursprung
    /// unterscheidbar; in Kennwerttabellen mit Grenzwert sehen Messwert und Grenzwert
    /// nie gleich aus, wenn sie verschieden sind.
    pub fn display_rows(&self) -> Vec<Vec<String>> {
        let mut cells: Vec<Vec<String>> = self.rows.iter().map(|r| r.iter().map(Value::display).collect()).collect();
        let key_values = self.headers.len() == 3;
        let has_limit = self.rows.iter().any(|r| {
            let label = r.first().map(Value::display).unwrap_or_default().to_lowercase();
            ["grenzwert", "limit", "threshold"].iter().any(|word| label.contains(word))
        });
        // (Zeile, Spalte, Wert) je Einheit
        let mut times: Vec<NumberCell> = Vec::new();
        let mut units: Vec<(&str, Vec<NumberCell>)> = Vec::new();
        for (i, row) in self.rows.iter().enumerate() {
            let unit = match row.get(2) {
                Some(Value::Text(u)) if key_values => u.as_str(),
                _ => "",
            };
            for (c, value) in row.iter().enumerate() {
                let &Value::Num(v) = value else { continue };
                if !v.is_finite() {
                    continue;
                }
                if self.headers.get(c).is_some_and(|h| h.trim_end().ends_with("[s]")) || (c == 1 && unit == "s") {
                    times.push((i, c, v));
                } else if has_limit && c == 1 && !unit.is_empty() {
                    match units.iter_mut().find(|g| g.0 == unit) {
                        Some(g) => g.1.push((i, c, v)),
                        None => units.push((unit, vec![(i, c, v)])),
                    }
                }
            }
        }
        let decimals = colliding(&mut times, |v| fmt_time(v, 0), 1e-9).1.min(9);
        for (i, c, v) in times {
            cells[i][c] = fmt_time(v, decimals);
        }
        for (_, mut group) in units {
            let (hits, decimals) = colliding(&mut group, fmt_num, 0.0);
            for (i, c, v) in hits {
                cells[i][c] = if decimals <= 12 { fmt_fixed(v, decimals) } else { fmt_exact(v) };
            }
        }
        cells
    }

    /// Als ausgerichteter Text (für die Ergebnisanzeige).
    pub fn to_text(&self, max_rows: usize) -> String {
        let mut cells: Vec<Vec<String>> = vec![self.headers.clone()];
        cells.extend(self.display_rows().into_iter().take(max_rows));
        let ncol = self.headers.len();
        let widths: Vec<usize> = (0..ncol)
            .map(|c| cells.iter().map(|r| r.get(c).map(|s| s.chars().count()).unwrap_or(0)).max().unwrap_or(0))
            .collect();
        let mut out = String::new();
        if !self.title.is_empty() {
            let _ = writeln!(out, "── {} ──", self.title);
        }
        for (i, r) in cells.iter().enumerate() {
            for (c, w) in widths.iter().enumerate() {
                let s = r.get(c).cloned().unwrap_or_default();
                let pad = w - s.chars().count();
                let _ = write!(out, "{}{}  ", s, " ".repeat(pad));
            }
            out.push('\n');
            if i == 0 {
                let _ = writeln!(out, "{}", "─".repeat(widths.iter().sum::<usize>() + 2 * ncol));
            }
        }
        if self.rows.len() > max_rows {
            let _ = writeln!(out, "{}", tr_fmt!("… {} weitere Zeilen", "… {} more rows", self.rows.len() - max_rows));
        }
        if let Some(n) = &self.note {
            let _ = writeln!(out, "{}", tr_fmt!("Hinweis: {n}", "Note: {n}"));
        }
        out
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeriesStyle {
    Line,
    Points,
    Bars,
    Stems,
}

#[derive(Clone, Debug)]
pub struct Series {
    pub name: String,
    pub x: Vec<f64>,
    pub y: Vec<f64>,
    pub style: SeriesStyle,
}

impl Series {
    pub fn line(name: impl Into<String>, x: Vec<f64>, y: Vec<f64>) -> Self {
        Self {
            name: name.into(),
            x,
            y,
            style: SeriesStyle::Line,
        }
    }
    pub fn with_style(mut self, style: SeriesStyle) -> Self {
        self.style = style;
        self
    }
}

#[derive(Clone, Debug, Default)]
pub struct BoxStats {
    pub min: f64,
    pub q1: f64,
    pub median: f64,
    pub q3: f64,
    pub max: f64,
    pub whisker_lo: f64,
    pub whisker_hi: f64,
    pub mean: f64,
}

#[derive(Clone, Debug)]
pub enum PlotSpec {
    Xy {
        title: String,
        x_label: String,
        y_label: String,
        series: Vec<Series>,
        log_x: bool,
        log_y: bool,
        /// Senkrechte Markierungen (z. B. Lagerfrequenzen)
        vlines: Vec<(f64, String)>,
        /// Waagrechte Markierungen (z. B. Grenzwerte)
        hlines: Vec<(f64, String)>,
    },
    Heatmap {
        title: String,
        x_label: String,
        y_label: String,
        z_label: String,
        x: Vec<f64>,
        y: Vec<f64>,
        /// `z[y_index][x_index]`
        z: Vec<Vec<f64>>,
        log_y: bool,
    },
    Boxes {
        title: String,
        y_label: String,
        items: Vec<(String, BoxStats)>,
    },
    Matrix {
        title: String,
        labels: Vec<String>,
        values: Vec<Vec<f64>>,
    },
}

impl PlotSpec {
    pub fn title(&self) -> &str {
        match self {
            PlotSpec::Xy { title, .. } | PlotSpec::Heatmap { title, .. } | PlotSpec::Boxes { title, .. } | PlotSpec::Matrix { title, .. } => title,
        }
    }

    pub fn xy(title: impl Into<String>, x_label: impl Into<String>, y_label: impl Into<String>, series: Vec<Series>) -> Self {
        PlotSpec::Xy {
            title: title.into(),
            x_label: x_label.into(),
            y_label: y_label.into(),
            series,
            log_x: false,
            log_y: false,
            vlines: vec![],
            hlines: vec![],
        }
    }

    pub fn log_y(mut self) -> Self {
        if let PlotSpec::Xy { log_y, .. } | PlotSpec::Heatmap { log_y, .. } = &mut self {
            *log_y = true;
        }
        self
    }

    pub fn log_x(mut self) -> Self {
        if let PlotSpec::Xy { log_x, .. } = &mut self {
            *log_x = true;
        }
        self
    }

    pub fn with_vlines(mut self, lines: Vec<(f64, String)>) -> Self {
        if let PlotSpec::Xy { vlines, .. } = &mut self {
            *vlines = lines;
        }
        self
    }

    pub fn with_hlines(mut self, lines: Vec<(f64, String)>) -> Self {
        if let PlotSpec::Xy { hlines, .. } = &mut self {
            *hlines = lines;
        }
        self
    }
}

/// Ergebnis einer Analyse.
#[derive(Clone, Debug, Default)]
pub struct AnalysisOutput {
    /// Berichtskapitel, z. B. „Frequenzanalyse“
    pub section: String,
    pub title: String,
    pub channel: String,
    /// Kurze Aussagen für Anzeige und Bericht
    pub summary: Vec<String>,
    pub tables: Vec<Table>,
    pub plots: Vec<PlotSpec>,
    /// Vollständige Datenreihen für den Excel-Export (z. B. ganzes Spektrum)
    pub data: Vec<DataBlock>,
}

/// Spaltendaten für Excel (mit Diagramm).
#[derive(Clone, Debug)]
pub struct DataBlock {
    pub name: String,
    pub columns: Vec<(String, Vec<f64>)>,
    /// Diagramm aus Spalte 0 (x) gegen Spalten 1.. (y)
    pub chart: bool,
    pub log_y: bool,
}

impl AnalysisOutput {
    pub fn new(section: &str, title: impl Into<String>, channel: impl Into<String>) -> Self {
        Self {
            section: section.into(),
            title: title.into(),
            channel: channel.into(),
            ..Default::default()
        }
    }

    pub fn to_text(&self) -> String {
        let mut s = format!("═══ {} ({}) ═══\n", self.title, self.channel);
        for l in &self.summary {
            let _ = writeln!(s, "• {l}");
        }
        if !self.summary.is_empty() {
            s.push('\n');
        }
        for t in &self.tables {
            s.push_str(&t.to_text(60));
            s.push('\n');
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn number_format() {
        assert_eq!(fmt_num(1.5), "1,5");
        assert_eq!(fmt_num(1234.56789), "1234,57");
        assert_eq!(fmt_num(0.000012345), "1,2345e-5");
        assert_eq!(fmt_num(-0.25), "-0,25");
        assert_eq!(fmt_num(50.0), "50");
        assert_eq!(fmt_num(f64::NAN), "–");
        assert_eq!(fmt_num(1_000_049.0), "1000049");
        assert_eq!(fmt_num(1_234_567.8), "1234568");
        assert_eq!(fmt_num(16_777_217.0), "1,67772e7");
    }

    #[test]
    fn a_value_just_over_its_limit_never_looks_equal_to_it() {
        assert_eq!(fmt_against(12.00004, 12.0), ("12,00004".into(), "12".into()));
        assert_eq!(fmt_against(12.5, 12.0), ("12,5".into(), "12".into()));
        assert_eq!(fmt_against(12.0, 12.0), ("12".into(), "12".into()));
        for (v, l) in [(12.0f64.next_up(), 12.0), (3.2e-9f64.next_up(), 3.2e-9), (1e20f64.next_up(), 1e20)] {
            let (a, b) = fmt_against(v, l);
            assert_ne!(a, b);
        }
        let t = Table::key_values(
            "",
            vec![("Spitze", 12.00004.into(), "g"), ("RMS", 3.5.into(), "g"), ("Grenzwert", 12.0.into(), "g")],
        );
        let rows = t.display_rows();
        assert_eq!([&rows[0][1], &rows[1][1], &rows[2][1]], ["12,00004", "3,5", "12"]);
        // Ohne Grenzwert bleibt es bei sechs Stellen
        let t = Table::key_values("", vec![("RMS", 230.1032003.into(), "V"), ("Wechselanteil", 230.1032001.into(), "V")]);
        assert_eq!(t.display_rows()[0][1], "230,103");
    }

    #[test]
    fn event_times_stay_distinguishable_at_large_offsets() {
        for origin in [110_000.0, 1_767_225_600.0] {
            let mut t = Table::new("", &["Nr.", "Beginn [s]", "Ende [s]", "Dauer [s]"]);
            for k in 0..3 {
                let start = origin + k as f64 * 0.4;
                t.push(vec![k.into(), start.into(), (start + 0.26).into(), 0.26.into()]);
            }
            let rows = t.display_rows();
            let mut seen: Vec<_> = rows.iter().flat_map(|r| [r[1].clone(), r[2].clone()]).collect();
            seen.sort();
            seen.dedup();
            assert_eq!(seen.len(), 6, "{rows:?}");
            assert_eq!(rows[0][3], "0,26");
        }
        // Mikrosekundenabstand bei großem Ursprung
        let mut t = Table::new("", &["Zeitpunkt [s]"]);
        t.push(vec![100.000001.into()]);
        t.push(vec![100.000003.into()]);
        let rows = t.display_rows();
        assert_ne!(rows[0][0], rows[1][0]);
    }
}
