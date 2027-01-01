//! Rendert [`PlotSpec`]s mit plotters als PNG im Speicher – ohne temporäre Dateien.
//! Dieselben Bilder landen im PDF-, Word-, PowerPoint- und Excel-Bericht.

use std::io::Cursor;

use anyhow::{Result, anyhow};
use plotters::coord::Shift;
use plotters::prelude::*;
use plotters::style::text_anchor::{HPos, Pos, VPos};

use super::model::{BoxStats, PlotSpec, Series, SeriesStyle, fmt_num, localize, plain_num};

pub const WIDTH: u32 = 1200;
pub const HEIGHT: u32 = 680;

const FONT: &str = "sans-serif";

/// Kategoriale Farben ohne Rot: Rot ist den Grenzwertlinien vorbehalten. Nachbarn
/// bleiben auch bei Farbfehlsichtigkeit unterscheidbar.
const PALETTE: [RGBColor; 8] = [
    RGBColor(0, 83, 166),
    RGBColor(224, 123, 0),
    RGBColor(0, 128, 88),
    RGBColor(214, 93, 177),
    RGBColor(122, 79, 192),
    RGBColor(125, 143, 0),
    RGBColor(23, 162, 184),
    RGBColor(138, 75, 0),
];
/// Grenzwertlinien
const LIMIT: RGBColor = RGBColor(200, 30, 30);
const INK: RGBColor = RGBColor(60, 60, 60);

/// Farbe der k-ten von n Datenreihen. Mehr als acht (Wasserfall) bilden eine
/// geordnete Farbreihe, statt Farben zu wiederholen.
fn series_color(k: usize, n: usize) -> RGBColor {
    if n <= PALETTE.len() {
        PALETTE[k]
    } else {
        lerp_color(&VIRIDIS, 0.85 * k as f64 / (n - 1) as f64)
    }
}

type Area<'a> = DrawingArea<BitMapBackend<'a>, Shift>;

/// Lineare Achse mit vorgegebenen Teilstrichen (für log-Achsen auf log10-Werten,
/// kategoriale Achsen und „schöne“ 1-2-5-Raster).
#[derive(Clone)]
struct Axis {
    lo: f64,
    hi: f64,
    ticks: Vec<f64>,
}

fn axis(r: std::ops::Range<f64>, ticks: Vec<f64>) -> Axis {
    Axis { lo: r.start, hi: r.end, ticks }
}

impl Ranged for Axis {
    type FormatOption = plotters::coord::ranged1d::NoDefaultFormatting;
    type ValueType = f64;

    fn map(&self, v: &f64, limit: (i32, i32)) -> i32 {
        let span = self.hi - self.lo;
        let f = if span != 0.0 { (v - self.lo) / span } else { 0.5 };
        limit.0 + (f * (limit.1 - limit.0) as f64).round() as i32
    }

    fn key_points<H: plotters::coord::ranged1d::KeyPointHint>(&self, hint: H) -> Vec<f64> {
        if hint.weight().allow_light_points() {
            return vec![];
        }
        self.ticks
            .iter()
            .copied()
            .filter(|t| *t >= self.lo.min(self.hi) && *t <= self.lo.max(self.hi))
            .collect()
    }

    fn range(&self) -> std::ops::Range<f64> {
        self.lo..self.hi
    }
}

impl plotters::coord::ranged1d::ValueFormatter<f64> for Axis {
    fn format(v: &f64) -> String {
        fmt_num(*v)
    }
}

fn e<E: std::fmt::Debug>(err: E) -> anyhow::Error {
    anyhow!(tr_fmt!("Diagramm konnte nicht gezeichnet werden: {err:?}", "Could not draw the plot: {err:?}"))
}

/// Rendert ein Diagramm als PNG-Datei im Speicher.
pub fn render_png(spec: &PlotSpec, w: u32, h: u32) -> Result<Vec<u8>> {
    let rgb = render_rgb(spec, w, h)?;
    let img = image::RgbImage::from_raw(w, h, rgb).ok_or_else(|| anyhow!(tr!("Bildpuffer ungültig", "Invalid image buffer")))?;
    let mut png = Vec::new();
    img.write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)?;
    Ok(png)
}

/// Rendert ein Diagramm als RGB-Rohdaten (für den PDF-Export ohne PNG-Umweg).
pub fn render_rgb(spec: &PlotSpec, w: u32, h: u32) -> Result<Vec<u8>> {
    let mut buf = vec![255u8; (w * h * 3) as usize];
    {
        let root = BitMapBackend::with_buffer(&mut buf, (w, h)).into_drawing_area();
        root.fill(&WHITE).map_err(e)?;
        match spec {
            PlotSpec::Xy {
                title,
                x_label,
                y_label,
                series,
                log_x,
                log_y,
                vlines,
                hlines,
            } => draw_xy(&root, title, x_label, y_label, series, *log_x, *log_y, vlines, hlines)?,
            PlotSpec::Heatmap {
                title,
                x_label,
                y_label,
                z_label,
                x,
                y,
                z,
                log_y,
            } => draw_heatmap(&root, title, x_label, y_label, z_label, x, y, z, *log_y)?,
            PlotSpec::Boxes { title, y_label, items } => draw_boxes(&root, title, y_label, items)?,
            PlotSpec::Matrix { title, labels, values } => draw_matrix(&root, title, labels, values)?,
        }
        root.present().map_err(e)?;
    }
    Ok(buf)
}

/// „Schöne“ Teilstriche (1-2-5-Raster) im Bereich [lo, hi].
pub fn nice_ticks(lo: f64, hi: f64, target: usize) -> Vec<f64> {
    if hi.partial_cmp(&lo) != Some(std::cmp::Ordering::Greater) || !lo.is_finite() || !hi.is_finite() {
        return vec![lo];
    }
    let raw = (hi - lo) / target.max(2) as f64;
    let mag = 10f64.powf(raw.log10().floor());
    let step = [1.0, 2.0, 2.5, 5.0, 10.0].iter().map(|m| m * mag).find(|s| *s >= raw).unwrap_or(10.0 * mag);
    let start = (lo / step).ceil() * step;
    let mut v = Vec::new();
    let mut t = start;
    while t <= hi + step * 1e-9 && v.len() < 100 {
        v.push(if t.abs() < step * 1e-9 { 0.0 } else { t });
        t += step;
    }
    v
}

fn log_ticks(lo: f64, hi: f64) -> Vec<f64> {
    // Daten sind bereits log10-transformiert → ganze Dekaden, bei wenigen Dekaden auch 2 und 5
    let (a, b) = (lo.floor() as i32, hi.ceil() as i32);
    let mut v = Vec::new();
    for d in a..=b {
        for m in if b - a <= 3 { &[1.0, 2.0, 5.0][..] } else { &[1.0][..] } {
            let t = d as f64 + f64::log10(*m);
            if t >= lo - 1e-9 && t <= hi + 1e-9 {
                v.push(t);
            }
        }
    }
    if v.len() < 2 { nice_ticks(lo, hi, 6) } else { v }
}

/// Beschriftung der Teilstriche einer Achse. Liegt der Bereich weit vom Nullpunkt
/// entfernt, steht der gemeinsame Anteil einmal in der Achsenbezeichnung.
struct Ticks {
    at: Vec<f64>,
    text: Vec<String>,
    /// mit Vorzeichen, z. B. „+ 1700000000“
    offset: Option<String>,
}

impl Ticks {
    fn new(at: &[f64], log: bool, max_chars: usize) -> Self {
        let values: Vec<f64> = at.iter().map(|v| if log { 10f64.powf(*v) } else { *v }).collect();
        let (text, offset) = tick_texts(&values, log, max_chars);
        Self {
            at: at.to_vec(),
            text: text.into_iter().map(localize).collect(),
            offset: offset.map(localize),
        }
    }

    fn label(&self, v: f64) -> String {
        let nearest = (0..self.at.len()).min_by(|&a, &b| (self.at[a] - v).abs().total_cmp(&(self.at[b] - v).abs()));
        nearest.map(|i| self.text[i].clone()).unwrap_or_default()
    }

    fn axis_label(&self, label: &str) -> String {
        match &self.offset {
            Some(offset) => tr_fmt!("{label}   (Skala {offset})", "{label}   (scale {offset})"),
            None => label.to_string(),
        }
    }
}

/// Texte mit Dezimalpunkt und ggf. abgezogener Versatz.
fn tick_texts(values: &[f64], log: bool, max_chars: usize) -> (Vec<String>, Option<String>) {
    let step = values
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .filter(|d| *d > 0.0)
        .fold(f64::INFINITY, f64::min);
    let short: Vec<String> = values
        .iter()
        .map(|&v| {
            if log && v >= 1e6 {
                format!("{:e}", plain_num(v).parse::<f64>().unwrap_or(v))
            } else {
                plain_num(v)
            }
        })
        .collect();
    let exact = |texts: &[String], shift: f64| {
        texts
            .iter()
            .zip(values)
            .all(|(t, v)| t.parse::<f64>().is_ok_and(|t| (t + shift - v).abs() <= step * 0.02))
    };
    if !step.is_finite() || exact(&short, 0.0) {
        return (short, None);
    }
    // So viele Nachkommastellen, wie der Teilstrichabstand verlangt
    let fixed = |shift: f64| {
        (0..=12).find_map(|d: usize| {
            let texts: Vec<String> = values
                .iter()
                .map(|v| format!("{:.d$}", v - shift))
                .map(|t| {
                    if t.trim_start_matches('-').chars().all(|c| "0.".contains(c)) {
                        "0".into()
                    } else {
                        t
                    }
                })
                .collect();
            exact(&texts, shift).then_some(texts)
        })
    };
    if let Some(texts) = fixed(0.0).filter(|texts| texts.iter().all(|t| t.chars().count() <= max_chars)) {
        return (texts, None);
    }
    let (lo, hi) = (values[0], values[values.len() - 1]);
    let unit = 10f64.powf((hi - lo).abs().log10().ceil());
    let shift = (lo.min(hi) / unit).floor() * unit;
    let texts = fixed(shift).unwrap_or_else(|| values.iter().map(|v| plain_num(v - shift)).collect());
    (texts, Some(format!("{} {}", if shift < 0.0 { '-' } else { '+' }, shift.abs())))
}

/// Textbreite in Pixeln.
fn text_width(s: &str, size: u32) -> u32 {
    (FONT, size)
        .into_font()
        .box_size(s)
        .map(|b| b.0)
        .unwrap_or_else(|_| (s.chars().count() as f64 * size as f64 * 0.55) as u32)
}

/// Kürzt in der Mitte: Anfang und Ende langer Kanalnamen unterscheiden die Kanäle.
fn shorten(s: &str, max_w: u32, size: u32) -> String {
    if text_width(s, size) <= max_w {
        return s.to_string();
    }
    let chars: Vec<char> = s.chars().collect();
    let cut = |keep: usize| -> String {
        let head = keep / 2;
        chars[..head].iter().chain(&['…']).chain(&chars[chars.len() - (keep - head)..]).collect()
    };
    let (mut lo, mut hi) = (0, chars.len().saturating_sub(1).min(400));
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if text_width(&cut(mid), size) <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    cut(lo)
}

/// Kürzt mehrere Namen; gleich gewordene Namen erhalten ihre Nummer vorangestellt.
fn shorten_all(names: &[String], max_w: u32, size: u32) -> Vec<String> {
    let short: Vec<String> = names.iter().map(|n| shorten(n, max_w, size)).collect();
    (0..names.len())
        .map(|i| {
            if (0..names.len()).any(|j| names[j] != names[i] && short[j] == short[i]) {
                shorten(&format!("{}: {}", i + 1, names[i]), max_w, size)
            } else {
                short[i].clone()
            }
        })
        .collect()
}

/// Umbruch auf höchstens `max_lines` Zeilen, bevorzugt an Leer- und Trennzeichen
/// in Kanalnamen; der Rest wird gekürzt. `bool`: alles passte ungekürzt.
fn wrap_label(s: &str, max_w: u32, size: u32, max_lines: usize) -> (Vec<String>, bool) {
    let mut lines: Vec<String> = Vec::new();
    let mut line = String::new();
    let mut rest = s.split_inclusive([' ', '_', '.', '/', '-', '–', '\n']);
    while let Some(part) = rest.next() {
        let candidate = format!("{line}{part}");
        if text_width(candidate.trim_end(), size) <= max_w {
            line = candidate;
            continue;
        }
        if lines.len() + 1 == max_lines {
            let tail: String = std::iter::once(candidate.as_str()).chain(rest).collect();
            lines.push(shorten(tail.trim(), max_w, size));
            return (lines, false);
        }
        if !line.trim().is_empty() {
            lines.push(line.trim().to_string());
        }
        if text_width(part.trim_end(), size) > max_w {
            // Ein einzelnes zu langes Wort: mit dem ganzen Rest kürzen, nichts weglassen
            let tail: String = std::iter::once(part).chain(rest).collect();
            lines.push(shorten(tail.trim(), max_w, size));
            return (lines, false);
        }
        line = part.to_string();
    }
    if !line.trim().is_empty() || lines.is_empty() {
        lines.push(line.trim().to_string());
    }
    (lines, true)
}

/// Schriftgröße passend zur Bildbreite (Berichtsbild: 1200 Pixel).
fn scaled(size: u32, w: u32) -> u32 {
    (size * w / WIDTH).clamp(size * 3 / 5, size)
}

enum Symbol {
    Line,
    Dot,
    Bar,
    Marker,
}

struct LegendEntry {
    name: String,
    color: RGBColor,
    symbol: Symbol,
}

/// Zeichnet Titel und Legende über das Diagramm und liefert die Restfläche.
/// Die Legende liegt damit nie auf den Daten.
fn header<'a>(root: &Area<'a>, title: &str, legend: &[LegendEntry]) -> Result<Area<'a>> {
    let (w, h) = root.dim_in_pixel();
    let size = scaled(27, w);
    let (title_lines, _) = wrap_label(title, w.saturating_sub(36), size, 2);
    let mut y = 14;
    for line in &title_lines {
        root.draw(&Text::new(
            line.clone(),
            (w as i32 / 2, y),
            (FONT, size).into_font().color(&BLACK).pos(Pos::new(HPos::Center, VPos::Top)),
        ))
        .map_err(e)?;
        y += size as i32 * 6 / 5;
    }
    if !legend.is_empty() {
        let size = scaled(18, w);
        let (row_h, left, gap) = (size as i32 * 4 / 3, 24, 22);
        let max_rows = (h as i32 / 5 / row_h).max(1);
        let names: Vec<String> = legend.iter().map(|l| l.name.clone()).collect();
        let names = shorten_all(&names, w / 2 - 75, size);
        let widths: Vec<i32> = names.iter().map(|n| 30 + text_width(n, size) as i32 + gap).collect();
        y += 4;
        let (mut x, mut row) = (left, 1);
        for (k, (entry, name)) in legend.iter().zip(&names).enumerate() {
            if x > left && x + widths[k] > w as i32 - 18 {
                x = left;
                y += row_h;
                row += 1;
            }
            let more = tr_fmt!("… {} weitere", "… {} more", legend.len() - k);
            // In der letzten Zeile Platz für den Hinweis auf nicht gezeigte Einträge lassen
            let reserve = if k + 1 < legend.len() { text_width(&more, size) as i32 + gap } else { 0 };
            let fits_rest: i32 = widths[k..].iter().sum();
            let full = row == max_rows && x + fits_rest > w as i32 - 18 && x + widths[k] + reserve > w as i32 - 18;
            let style = (FONT, size).into_font().color(&INK).pos(Pos::new(HPos::Left, VPos::Center));
            let cy = y + row_h / 2;
            if full {
                root.draw(&Text::new(more, (x, cy), style)).map_err(e)?;
                break;
            }
            let c = entry.color;
            match entry.symbol {
                Symbol::Line => root.draw(&Rectangle::new([(x, cy - 1), (x + 22, cy + 1)], c.filled())),
                Symbol::Dot => root.draw(&Circle::new((x + 11, cy), 4, c.filled())),
                Symbol::Bar => root.draw(&Rectangle::new([(x + 2, cy - 5), (x + 20, cy + 5)], c.filled())),
                Symbol::Marker => root.draw(&Rectangle::new([(x + 10, cy - 7), (x + 12, cy + 7)], c.filled())),
            }
            .map_err(e)?;
            root.draw(&Text::new(name.clone(), (x + 30, cy), style)).map_err(e)?;
            x += widths[k];
        }
        y += row_h;
    }
    Ok(root.split_vertically((y - 8).max(0)).1)
}

/// Kanalnamen unter einer kategorialen x-Achse: umbrochen, sonst senkrecht.
struct CategoryLabels {
    lines: Vec<Vec<String>>,
    vertical: bool,
    size: u32,
    height: u32,
}

impl CategoryLabels {
    fn new(names: &[String], plot_w: u32, h: u32, size: u32) -> Self {
        let slot = (plot_w / names.len().max(1) as u32).saturating_sub(8).max(1);
        let wrapped: Vec<_> = names.iter().map(|n| wrap_label(n, slot, size, 3)).collect();
        if wrapped.iter().all(|w| w.1) {
            let lines: Vec<Vec<String>> = wrapped.into_iter().map(|w| w.0).collect();
            let rows = lines.iter().map(Vec::len).max().unwrap_or(1) as u32;
            return Self {
                lines,
                vertical: false,
                size,
                height: 30 + rows * size * 5 / 4,
            };
        }
        let size = size.min(slot + 6).max(8);
        let short = shorten_all(names, h / 3, size);
        let longest = short.iter().map(|n| text_width(n, size)).max().unwrap_or(0);
        Self {
            lines: short.into_iter().map(|n| vec![n]).collect(),
            vertical: true,
            size,
            height: longest + 24,
        }
    }

    /// `at` liefert die Pixelposition der k-ten Kategorie auf der Achse.
    fn draw(&self, root: &Area, at: impl Fn(usize) -> (i32, i32)) -> Result<()> {
        for (k, lines) in self.lines.iter().enumerate() {
            let (x, y) = at(k);
            let font = (FONT, self.size).into_font();
            if self.vertical {
                let style = font.transform(FontTransform::Rotate270).color(&INK).pos(Pos::new(HPos::Right, VPos::Center));
                root.draw(&Text::new(lines[0].clone(), (x, y + 12), style)).map_err(e)?;
                continue;
            }
            for (row, line) in lines.iter().enumerate() {
                let style = font.clone().color(&INK).pos(Pos::new(HPos::Center, VPos::Top));
                let dy = 12 + row as i32 * self.size as i32 * 5 / 4;
                root.draw(&Text::new(line.clone(), (x, y + dy), style)).map_err(e)?;
            }
        }
        Ok(())
    }
}

/// Linienzug in Pixeln. plotters füllt breite Linienzüge als ein Polygon, dessen Ecken
/// an Spitzen weit über die Daten hinausragen; daher wird jedes Teilstück einzeln
/// gezeichnet und auf die Zeichenfläche begrenzt.
fn draw_line(root: &Area, pixels: impl Iterator<Item = Option<(i32, i32)>>, color: RGBColor, x: (i32, i32), y: (i32, i32)) -> Result<()> {
    let dot = |p: (i32, i32)| root.draw(&Circle::new(p, 2, color.filled())).map_err(e);
    let mut last: Option<(i32, i32)> = None;
    let mut drawn = false;
    for p in pixels.chain(std::iter::once(None)) {
        let p = p.map(|p| (p.0.min(x.1 - 1).max(x.0 + 1), p.1.min(y.1 - 1).max(y.0 + 1)));
        match (last, p) {
            (Some(a), Some(b)) if a != b => {
                root.draw(&PathElement::new(vec![a, b], color.stroke_width(2))).map_err(e)?;
                drawn = true;
            }
            // einzelner Messwert zwischen zwei Lücken
            (Some(a), None) if !drawn => dot(a)?,
            _ => {}
        }
        drawn &= p.is_some();
        last = p;
    }
    Ok(())
}

fn finite_range(vals: impl Iterator<Item = f64>) -> Option<(f64, f64)> {
    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
    for v in vals.filter(|v| v.is_finite()) {
        lo = lo.min(v);
        hi = hi.max(v);
    }
    (lo <= hi).then_some((lo, hi))
}

fn pad(lo: f64, hi: f64, frac: f64) -> (f64, f64) {
    if hi > lo {
        let d = (hi - lo) * frac;
        (lo - d, hi + d)
    } else {
        let d = if lo == 0.0 { 1.0 } else { lo.abs() * 0.1 };
        (lo - d, hi + d)
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_xy(
    root: &Area,
    title: &str,
    x_label: &str,
    y_label: &str,
    series: &[Series],
    log_x: bool,
    log_y: bool,
    vlines: &[(f64, String)],
    hlines: &[(f64, String)],
) -> Result<()> {
    let tf = |v: f64, log: bool| if log { if v > 0.0 { v.log10() } else { f64::NAN } } else { v };
    let data: Vec<Vec<(f64, f64)>> = series
        .iter()
        .map(|s| s.x.iter().zip(&s.y).map(|(x, y)| (tf(*x, log_x), tf(*y, log_y))).collect())
        .collect();
    let Some((x0, x1)) = finite_range(data.iter().flatten().filter(|p| p.1.is_finite()).map(|p| p.0)) else {
        return empty(root, title);
    };
    let has_bars = series.iter().any(|s| matches!(s.style, SeriesStyle::Bars | SeriesStyle::Stems));
    let hl: Vec<f64> = hlines.iter().map(|h| tf(h.0, log_y)).filter(|v| v.is_finite()).collect();
    let Some((mut y0, mut y1)) = finite_range(data.iter().flatten().filter(|p| p.0.is_finite()).map(|p| p.1).chain(hl.iter().copied())) else {
        return empty(root, title);
    };
    if has_bars && !log_y {
        y0 = y0.min(0.0);
        y1 = y1.max(0.0);
    }
    let bar_width = |pts: &[(f64, f64)]| {
        let mut xs: Vec<f64> = pts.iter().map(|p| p.0).filter(|v| v.is_finite()).collect();
        xs.sort_by(f64::total_cmp);
        let gap = xs.windows(2).map(|w| w[1] - w[0]).filter(|d| *d > 0.0).fold(f64::INFINITY, f64::min);
        0.8 * if gap.is_finite() { gap } else { ((x1 - x0) / 20.0).max(0.1) }
    };
    let bar_margin = series
        .iter()
        .zip(&data)
        .filter(|(s, _)| s.style == SeriesStyle::Bars)
        .map(|(_, pts)| bar_width(pts) * 0.6)
        .fold(0.0, f64::max);
    let (x0, x1) = if has_bars {
        let (a, b) = pad(x0, x1, 0.03);
        (a.min(x0 - bar_margin), b.max(x1 + bar_margin))
    } else if x1 > x0 {
        (x0, x1)
    } else {
        pad(x0, x1, 0.05)
    };
    let (y0, y1) = pad(y0, y1, 0.05);
    let xk = if log_x { log_ticks(x0, x1) } else { nice_ticks(x0, x1, 10) };
    let yk = if log_y { log_ticks(y0, y1) } else { nice_ticks(y0, y1, 8) };
    let (xt, yt) = (Ticks::new(&xk, log_x, 9), Ticks::new(&yk, log_y, 9));

    // Markierungen gruppieren: gleiche Beschriftung (z. B. BPFO 1×–3×) = gleiche Farbe, ein Legendeneintrag
    let mut groups: Vec<&str> = Vec::new();
    for (_, label) in vlines {
        if !groups.contains(&label.as_str()) {
            groups.push(label.as_str());
        }
    }
    let named = groups.iter().filter(|g| !g.is_empty()).count();
    // Reichen die Farben nicht (Ordnungen 1–10), steht der Name direkt über der Linie.
    let direct = named > 0 && series.len() + groups.len() > PALETTE.len();
    let group_color = |g: usize| if direct { RGBColor(120, 120, 120) } else { PALETTE[series.len() + g] };
    let mut legend: Vec<LegendEntry> = Vec::new();
    if series.len() > 1 || named > 0 {
        legend.extend(series.iter().enumerate().map(|(k, s)| LegendEntry {
            name: s.name.clone(),
            color: series_color(k, series.len()),
            symbol: match s.style {
                SeriesStyle::Line => Symbol::Line,
                SeriesStyle::Points | SeriesStyle::Stems => Symbol::Dot,
                SeriesStyle::Bars => Symbol::Bar,
            },
        }));
    }
    if !direct {
        legend.extend(groups.iter().enumerate().filter(|(_, g)| !g.is_empty()).map(|(k, g)| LegendEntry {
            name: g.to_string(),
            color: group_color(k),
            symbol: Symbol::Marker,
        }));
    }
    let body = header(root, title, &legend)?;
    let mut chart = ChartBuilder::on(&body)
        .margin(18)
        .margin_top(if direct { 30 } else { 18 })
        .x_label_area_size(62)
        .y_label_area_size(110)
        .build_cartesian_2d(axis(x0..x1, xk), axis(y0..y1, yk))
        .map_err(e)?;
    chart
        .configure_mesh()
        .x_desc(xt.axis_label(x_label))
        .y_desc(yt.axis_label(y_label))
        .x_label_formatter(&|v| xt.label(*v))
        .y_label_formatter(&|v| yt.label(*v))
        .label_style((FONT, 18))
        .axis_desc_style((FONT, 20))
        .bold_line_style(RGBColor(215, 220, 226))
        .light_line_style(RGBColor(238, 241, 245))
        .draw()
        .map_err(e)?;

    let base = if log_y { y0 } else { 0.0f64.clamp(y0, y1) };
    let (left, bottom) = chart.backend_coord(&(x0, y0));
    let (right, top) = chart.backend_coord(&(x1, y1));
    for (k, (s, pts)) in series.iter().zip(&data).enumerate() {
        let color = series_color(k, series.len());
        let pts: Vec<(f64, f64)> = pts.clone();
        match s.style {
            SeriesStyle::Line => {
                let pixels = pts.iter().map(|p| (p.0.is_finite() && p.1.is_finite()).then(|| chart.backend_coord(p)));
                draw_line(root, pixels, color, (left, right), (top, bottom))?;
            }
            SeriesStyle::Points => {
                // Einzelpunkte benennt die Legende; direkt nur, wenn sie nicht alle fassen kann
                if (series.len() == 1 || series.len() > PALETTE.len()) && pts.len() == 1 && pts[0].0.is_finite() && pts[0].1.is_finite() {
                    let hp = if pts[0].0 > (x0 + x1) / 2.0 { HPos::Right } else { HPos::Left };
                    let vp = if pts[0].1 > (y0 + y1) / 2.0 { VPos::Top } else { VPos::Bottom };
                    chart
                        .draw_series(std::iter::once(Text::new(
                            s.name.clone(),
                            pts[0],
                            (FONT, 15).into_font().color(&color).pos(Pos::new(hp, vp)),
                        )))
                        .map_err(e)?;
                }
                chart
                    .draw_series(
                        pts.into_iter()
                            .filter(|p| p.0.is_finite() && p.1.is_finite())
                            .map(|p| Circle::new(p, 4, color.filled())),
                    )
                    .map_err(e)?;
            }
            SeriesStyle::Bars => {
                let w = bar_width(&pts);
                chart
                    .draw_series(
                        pts.into_iter()
                            .filter(|p| p.0.is_finite() && p.1.is_finite())
                            .map(|(x, y)| Rectangle::new([(x - w / 2.0, base), (x + w / 2.0, y)], color.mix(0.85).filled())),
                    )
                    .map_err(e)?;
            }
            SeriesStyle::Stems => {
                let ok: Vec<(f64, f64)> = pts.into_iter().filter(|p| p.0.is_finite() && p.1.is_finite()).collect();
                chart
                    .draw_series(ok.iter().map(|(x, y)| PathElement::new(vec![(*x, base), (*x, *y)], color.stroke_width(2))))
                    .map_err(e)?;
                chart.draw_series(ok.iter().map(|p| Circle::new(*p, 4, color.filled()))).map_err(e)?;
            }
        }
    }
    for (g, label) in groups.iter().enumerate() {
        let color = if label.is_empty() { LIMIT } else { group_color(g) };
        let xs = vlines
            .iter()
            .filter(|v| v.1 == *label)
            .map(|v| tf(v.0, log_x))
            .filter(|v| v.is_finite() && *v >= x0 && *v <= x1);
        chart
            .draw_series(xs.map(|v| PathElement::new(vec![(v, y0), (v, y1)], color.mix(0.8).stroke_width(2))))
            .map_err(e)?;
    }
    if direct {
        let size = scaled(16, root.dim_in_pixel().0);
        let mut marks: Vec<(i32, &str)> = vlines
            .iter()
            .map(|v| (tf(v.0, log_x), v.1.as_str()))
            .filter(|v| v.0.is_finite() && v.0 >= x0 && v.0 <= x1)
            .map(|v| (chart.backend_coord(&(v.0, y1)).0, v.1))
            .collect();
        marks.sort_by_key(|m| m.0);
        let mut free = i32::MIN;
        for (x, label) in marks {
            let half = text_width(label, size) as i32 / 2;
            if x - half > free {
                let style = (FONT, size).into_font().color(&INK).pos(Pos::new(HPos::Center, VPos::Bottom));
                root.draw(&Text::new(label.to_string(), (x, top - 4), style)).map_err(e)?;
                free = x + half + 4;
            }
        }
    }
    for ((_, label), v) in hlines.iter().zip(hlines.iter().map(|h| tf(h.0, log_y))) {
        if v.is_finite() && v >= y0 && v <= y1 {
            chart
                .draw_series(std::iter::once(PathElement::new(vec![(x0, v), (x1, v)], LIMIT.mix(0.7).stroke_width(2))))
                .map_err(e)?;
            if !label.is_empty() {
                chart
                    .draw_series(std::iter::once(Text::new(
                        label.clone(),
                        (x0 + 0.01 * (x1 - x0), v),
                        (FONT, scaled(16, root.dim_in_pixel().0))
                            .into_font()
                            .color(&LIMIT)
                            .pos(Pos::new(HPos::Left, VPos::Bottom)),
                    )))
                    .map_err(e)?;
            }
        }
    }
    Ok(())
}

fn empty(root: &Area, title: &str) -> Result<()> {
    let w = root.dim_in_pixel().0;
    let text = tr_fmt!("{title}: keine darstellbaren Daten", "{title}: no data to display");
    for (row, line) in wrap_label(&text, w.saturating_sub(80), 22, 3).0.into_iter().enumerate() {
        root.draw(&Text::new(line, (40, 40 + 28 * row as i32), (FONT, 22).into_font())).map_err(e)?;
    }
    Ok(())
}

/// Farbe zu t ∈ [0, 1] aus einer Stützstellen-Farbskala.
pub fn lerp_color(stops: &[(u8, u8, u8)], t: f64) -> RGBColor {
    let t = if t.is_finite() { t.clamp(0.0, 1.0) } else { 0.0 };
    let pos = t * (stops.len() - 1) as f64;
    let i = (pos.floor() as usize).min(stops.len() - 2);
    let f = pos - i as f64;
    let (a, b) = (stops[i], stops[i + 1]);
    let m = |x: u8, y: u8| (x as f64 + (y as f64 - x as f64) * f).round() as u8;
    RGBColor(m(a.0, b.0), m(a.1, b.1), m(a.2, b.2))
}

pub const VIRIDIS: [(u8, u8, u8); 6] = [(68, 1, 84), (65, 68, 135), (42, 120, 142), (34, 168, 132), (122, 209, 81), (253, 231, 37)];
pub const DIVERGING: [(u8, u8, u8); 3] = [(59, 76, 192), (245, 245, 245), (180, 4, 38)];

/// Zellgrenzen aus Zellmitten.
fn edges(c: &[f64]) -> Vec<f64> {
    let n = c.len();
    if n == 0 {
        return vec![];
    }
    if n == 1 {
        return vec![c[0] - 0.5, c[0] + 0.5];
    }
    let mut e = Vec::with_capacity(n + 1);
    e.push(c[0] - (c[1] - c[0]) / 2.0);
    for w in c.windows(2) {
        e.push((w[0] + w[1]) / 2.0);
    }
    e.push(c[n - 1] + (c[n - 1] - c[n - 2]) / 2.0);
    e
}

#[allow(clippy::too_many_arguments)]
fn draw_heatmap(root: &Area, title: &str, x_label: &str, y_label: &str, z_label: &str, x: &[f64], y: &[f64], z: &[Vec<f64>], log_y: bool) -> Result<()> {
    if x.is_empty() || y.is_empty() || z.is_empty() {
        return empty(root, title);
    }
    // y-Zeilen ggf. log-transformieren, Zeilen mit y <= 0 entfallen
    let rows: Vec<_> = y.iter().copied().zip(z).filter(|(y, _)| y.is_finite() && (!log_y || *y > 0.0)).collect();
    let yc: Vec<f64> = rows.iter().map(|(y, _)| if log_y { y.log10() } else { *y }).collect();
    let xe = edges(x);
    let ye = edges(&yc);
    let Some((zmin, zmax)) = finite_range(rows.iter().flat_map(|(_, row)| row.iter().take(x.len()).copied())) else {
        return empty(root, title);
    };
    let zspan = if zmax > zmin { zmax - zmin } else { 1.0 };
    let (x0, x1) = (xe[0], xe[xe.len() - 1]);
    let (y0, y1) = (ye[0], ye[ye.len() - 1]);
    let xk = nice_ticks(x0, x1, 10);
    let yk = if log_y { log_ticks(y0, y1) } else { nice_ticks(y0, y1, 8) };
    let (xt, yt) = (Ticks::new(&xk, false, 9), Ticks::new(&yk, log_y, 9));
    let (main, bar) = header(root, title, &[])?.split_horizontally(root.dim_in_pixel().0 as i32 - 130);
    let mut chart = ChartBuilder::on(&main)
        .margin(18)
        .x_label_area_size(62)
        .y_label_area_size(110)
        .build_cartesian_2d(axis(x0..x1, xk), axis(y0..y1, yk))
        .map_err(e)?;
    chart
        .configure_mesh()
        .disable_mesh()
        .x_desc(xt.axis_label(x_label))
        .y_desc(yt.axis_label(y_label))
        .x_label_formatter(&|v| xt.label(*v))
        .y_label_formatter(&|v| yt.label(*v))
        .label_style((FONT, 18))
        .axis_desc_style((FONT, 20))
        .draw()
        .map_err(e)?;
    let mut cells = Vec::with_capacity(rows.len() * x.len());
    for (ri, (_, row)) in rows.iter().enumerate() {
        for (j, &v) in row.iter().take(x.len()).enumerate() {
            if v.is_finite() {
                let c = lerp_color(&VIRIDIS, (v - zmin) / zspan);
                cells.push(Rectangle::new([(xe[j], ye[ri]), (xe[j + 1], ye[ri + 1])], c.filled()));
            }
        }
    }
    chart.draw_series(cells).map_err(e)?;
    colorbar(&bar, zmin, zmax, z_label, &VIRIDIS, 80)
}

fn colorbar(area: &Area, zmin: f64, zmax: f64, label: &str, stops: &[(u8, u8, u8)], bottom: u32) -> Result<()> {
    let (zmin, zmax) = if zmax > zmin { (zmin, zmax) } else { pad(zmin, zmax, 0.05) };
    let ticks = nice_ticks(zmin, zmax, 6);
    let zt = Ticks::new(&ticks, false, 8);
    let mut cb = ChartBuilder::on(area)
        .margin_top(18)
        .margin_bottom(bottom)
        .margin_right(10)
        .y_label_area_size(75)
        .set_label_area_size(LabelAreaPosition::Left, 0)
        .set_label_area_size(LabelAreaPosition::Right, 75)
        .build_cartesian_2d(0.0..1.0, axis(zmin..zmax, ticks))
        .map_err(e)?;
    cb.configure_mesh()
        .disable_mesh()
        .disable_x_axis()
        .y_label_formatter(&|v| zt.label(*v))
        .label_style((FONT, 13))
        .y_desc(zt.axis_label(label))
        .axis_desc_style((FONT, 14))
        .draw()
        .map_err(e)?;
    let n = 120;
    let dz = (zmax - zmin) / n as f64;
    cb.draw_series((0..n).map(|k| {
        let a = zmin + k as f64 * dz;
        Rectangle::new([(0.0, a), (1.0, a + dz)], lerp_color(stops, (k as f64 + 0.5) / n as f64).filled())
    }))
    .map_err(e)?;
    Ok(())
}

fn box_has_data(stats: &BoxStats) -> bool {
    stats.min.is_finite() && stats.max.is_finite()
}

fn draw_boxes(root: &Area, title: &str, y_label: &str, items: &[(String, BoxStats)]) -> Result<()> {
    if items.is_empty() {
        return empty(root, title);
    }
    let Some((lo, hi)) = finite_range(
        items
            .iter()
            .filter(|(_, b)| box_has_data(b))
            .flat_map(|(_, b)| [b.min, b.max, b.whisker_lo, b.whisker_hi]),
    ) else {
        return empty(root, title);
    };
    let (y0, y1) = pad(lo, hi, 0.08);
    let n = items.len();
    let names: Vec<String> = items
        .iter()
        .map(|(name, stats)| {
            if box_has_data(stats) {
                name.clone()
            } else {
                tr_fmt!("{name}: keine Daten", "{name}: no data")
            }
        })
        .collect();
    let body = header(root, title, &[])?;
    let (w, h) = body.dim_in_pixel();
    let labels = CategoryLabels::new(&names, w.saturating_sub(146), h, 18);
    let yk = nice_ticks(y0, y1, 8);
    let yt = Ticks::new(&yk, false, 9);
    let mut chart = ChartBuilder::on(&body)
        .margin(18)
        .x_label_area_size(labels.height)
        .y_label_area_size(110)
        .build_cartesian_2d(axis(-0.5..n as f64 - 0.5, (0..n).map(|i| i as f64).collect()), axis(y0..y1, yk))
        .map_err(e)?;
    chart
        .configure_mesh()
        .x_label_formatter(&|_| String::new())
        .y_label_formatter(&|v| yt.label(*v))
        .y_desc(yt.axis_label(y_label))
        .label_style((FONT, 18))
        .axis_desc_style((FONT, 20))
        .bold_line_style(RGBColor(230, 230, 230))
        .draw()
        .map_err(e)?;
    labels.draw(root, |k| chart.backend_coord(&(k as f64, y0)))?;
    for (i, (_, b)) in items.iter().enumerate() {
        if !box_has_data(b) {
            continue;
        }
        // Die Achse benennt jeden Kanal; eine Farbe genügt.
        let c = PALETTE[0];
        let x = i as f64;
        let hw = 0.3;
        chart
            .draw_series(std::iter::once(Rectangle::new([(x - hw, b.q1), (x + hw, b.q3)], c.mix(0.35).filled())))
            .map_err(e)?;
        chart
            .draw_series(std::iter::once(Rectangle::new([(x - hw, b.q1), (x + hw, b.q3)], c.stroke_width(2))))
            .map_err(e)?;
        let lines = vec![
            vec![(x - hw, b.median), (x + hw, b.median)],
            vec![(x, b.q3), (x, b.whisker_hi)],
            vec![(x, b.q1), (x, b.whisker_lo)],
            vec![(x - hw / 2.0, b.whisker_hi), (x + hw / 2.0, b.whisker_hi)],
            vec![(x - hw / 2.0, b.whisker_lo), (x + hw / 2.0, b.whisker_lo)],
        ];
        chart
            .draw_series(lines.into_iter().map(|l| PathElement::new(l, BLACK.stroke_width(2))))
            .map_err(e)?;
        if b.mean.is_finite() {
            chart
                .draw_series(std::iter::once(TriangleMarker::new((x, b.mean), 7, PALETTE[1].filled())))
                .map_err(e)?;
        }
        // Ausreißerbereich (Min/Max außerhalb der Whisker)
        let out: Vec<f64> = [b.min, b.max].into_iter().filter(|v| *v < b.whisker_lo || *v > b.whisker_hi).collect();
        chart
            .draw_series(out.into_iter().map(|v| Circle::new((x, v), 4, BLACK.stroke_width(1))))
            .map_err(e)?;
    }
    Ok(())
}

fn draw_matrix(root: &Area, title: &str, labels: &[String], values: &[Vec<f64>]) -> Result<()> {
    let n = labels.len();
    if n == 0 {
        return empty(root, title);
    }
    let body = header(root, title, &[])?;
    let (w, h) = body.dim_in_pixel();
    let (main, bar) = body.split_horizontally(w as i32 - 130);
    let ly = shorten_all(labels, w * 3 / 10, 14);
    let y_area = ly.iter().map(|l| text_width(l, 14)).max().unwrap_or(0) + 20;
    let columns = CategoryLabels::new(labels, w.saturating_sub(166 + y_area), h, 14);
    let keys: Vec<f64> = (0..n).map(|i| i as f64).collect();
    let mut chart = ChartBuilder::on(&main)
        .margin(18)
        .x_label_area_size(columns.height)
        .y_label_area_size(y_area)
        .build_cartesian_2d(axis(-0.5..n as f64 - 0.5, keys.clone()), axis(-0.5..n as f64 - 0.5, keys))
        .map_err(e)?;
    // Zeile 0 oben
    let yf = move |v: &f64| {
        let i = v.round() as i64;
        if i < 0 || i as usize >= n {
            String::new()
        } else {
            ly[n - 1 - i as usize].clone()
        }
    };
    chart
        .configure_mesh()
        .disable_mesh()
        .x_label_formatter(&|_| String::new())
        .y_label_formatter(&yf)
        .label_style((FONT, 14))
        .draw()
        .map_err(e)?;
    columns.draw(root, |k| chart.backend_coord(&(k as f64, -0.5)))?;
    let font_size = if n <= 6 {
        18
    } else if n <= 12 {
        13
    } else {
        0
    };
    for i in 0..n {
        for j in 0..n {
            let v = values.get(i).and_then(|r| r.get(j)).copied().unwrap_or(f64::NAN);
            let yy = (n - 1 - i) as f64;
            let c = if v.is_finite() {
                lerp_color(&DIVERGING, (v + 1.0) / 2.0)
            } else {
                RGBColor(220, 220, 220)
            };
            chart
                .draw_series(std::iter::once(Rectangle::new(
                    [(j as f64 - 0.5, yy - 0.5), (j as f64 + 0.5, yy + 0.5)],
                    c.filled(),
                )))
                .map_err(e)?;
            if font_size > 0 && v.is_finite() {
                let tc = if v.abs() > 0.6 { WHITE } else { BLACK };
                chart
                    .draw_series(std::iter::once(Text::new(
                        fmt_num(v),
                        (j as f64, yy),
                        (FONT, font_size).into_font().color(&tc).pos(Pos::new(HPos::Center, VPos::Center)),
                    )))
                    .map_err(e)?;
            }
        }
    }
    colorbar(&bar, -1.0, 1.0, tr!("Korrelation", "Correlation"), &DIVERGING, 18 + columns.height)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::report::model::Series;

    #[test]
    fn ticks() {
        assert_eq!(nice_ticks(0.0, 10.0, 5), vec![0.0, 2.0, 4.0, 6.0, 8.0, 10.0]);
        let t = nice_ticks(-0.013, 0.021, 6);
        assert!(t.len() >= 4 && t.len() <= 10, "{t:?}");
    }

    #[test]
    fn tick_labels_stay_distinct_at_large_offsets() {
        for (lo, hi) in [
            (0.0, 2.0),
            (259_200.0, 259_201.0),
            (1.7e9, 1.7e9 + 1.8),
            (1_013_247.0, 1_013_253.0),
            (-5e8, 5e8),
            (2e-7, 9e-7),
            (-100_000.4, -100_000.1),
        ] {
            let at = nice_ticks(lo, hi, 10);
            let ticks = Ticks::new(&at, false, 9);
            let mut text = ticks.text.clone();
            text.sort();
            text.dedup();
            assert_eq!(text.len(), at.len(), "{lo}..{hi}: {:?}", ticks.text);
            assert!(ticks.text.iter().all(|t| t.chars().count() <= 9), "{:?}", ticks.text);
        }
        let epoch = Ticks::new(&nice_ticks(1.7e9, 1.7e9 + 1.8, 10), false, 9);
        assert_eq!(epoch.axis_label("Zeit [s]"), "Zeit [s]   (Skala + 1700000000)");
        assert_eq!(epoch.text[1], "0,2");
        assert_eq!(
            Ticks::new(&log_ticks(0.0, 6.0), true, 9).text,
            ["1", "10", "100", "1000", "10000", "100000", "1e6"]
        );
    }

    #[test]
    fn long_names_are_shortened_but_stay_distinct() {
        let names: Vec<String> = (1..=8)
            .map(|k| format!("Pruefstand3.Antriebsstrang.Lager_{k}_Seite.Beschleunigung_radial"))
            .collect();
        let short = shorten_all(&names, 200, 14);
        assert!(short.iter().all(|s| text_width(s, 14) <= 200), "{short:?}");
        assert_eq!(short.iter().collect::<std::collections::HashSet<_>>().len(), 8, "{short:?}");
        let (lines, complete) = wrap_label("Beschleunigung_Lager_1", text_width("Beschleunigung_", 18) + 2, 18, 3);
        assert!(complete && lines.len() == 2, "{lines:?}");
        let (lines, complete) = wrap_label("Beschleunigung_Lager_1", 60, 18, 3);
        assert!(!complete && lines.concat().ends_with('1'), "{lines:?}");
    }

    #[test]
    fn heatmap_handles_missing_rows_and_nonpositive_log_coordinates() {
        let spec = |y| PlotSpec::Heatmap {
            title: "Lücken".into(),
            x_label: "x".into(),
            y_label: "y".into(),
            z_label: "z".into(),
            x: vec![1.0, 2.0],
            y,
            z: vec![vec![3.0, 4.0]],
            log_y: true,
        };
        for y in [vec![0.0], vec![1.0, 2.0]] {
            assert!(render_png(&spec(y), WIDTH, HEIGHT).is_ok());
        }
    }

    #[test]
    fn renders_all_kinds() {
        let x: Vec<f64> = (0..500).map(|i| i as f64 * 0.01).collect();
        let y: Vec<f64> = x.iter().map(|v| (v * 6.0).sin()).collect();
        let specs = [
            PlotSpec::xy(
                "Zeitverlauf",
                "Zeit [s]",
                "Spannung [V]",
                vec![
                    Series::line("a", x.clone(), y.clone()),
                    Series::line("b", x.clone(), y.iter().map(|v| v * 0.5).collect()),
                ],
            )
            .with_vlines(vec![(1.0, "BPFO".into())])
            .with_hlines(vec![(0.7, "Grenze".into())]),
            PlotSpec::xy(
                "Spektrum",
                "f [Hz]",
                "A",
                vec![Series::line("s", x[1..].to_vec(), y[1..].iter().map(|v| v.abs() + 1e-3).collect())],
            )
            .log_x()
            .log_y(),
            PlotSpec::xy(
                "Balken",
                "Ordnung",
                "%",
                vec![Series::line("h", vec![2.0, 3.0, 5.0], vec![1.0, 5.0, 3.0]).with_style(SeriesStyle::Bars)],
            ),
            PlotSpec::Heatmap {
                title: "Spektrogramm".into(),
                x_label: "Zeit [s]".into(),
                y_label: "f [Hz]".into(),
                z_label: "dB".into(),
                x: (0..40).map(|i| i as f64).collect(),
                y: (0..30).map(|i| i as f64 + 1.0).collect(),
                z: (0..30).map(|i| (0..40).map(|j| (i * j) as f64).collect()).collect(),
                log_y: true,
            },
            PlotSpec::Boxes {
                title: "Boxplot".into(),
                y_label: "V".into(),
                items: vec![(
                    "a".into(),
                    BoxStats {
                        min: -3.0,
                        q1: -1.0,
                        median: 0.0,
                        q3: 1.0,
                        max: 4.0,
                        whisker_lo: -2.0,
                        whisker_hi: 2.5,
                        mean: 0.1,
                    },
                )],
            },
            PlotSpec::Matrix {
                title: "Korrelation".into(),
                labels: vec!["xl".into(), "xr".into()],
                values: vec![vec![1.0, -0.3], vec![-0.3, 1.0]],
            },
        ];
        let dir = std::env::var("SUITE_PLOT_DIR").ok();
        for (k, s) in specs.iter().enumerate() {
            let png = render_png(s, WIDTH, HEIGHT).unwrap();
            assert!(png.len() > 1000, "{}", s.title());
            assert_eq!(&png[1..4], b"PNG");
            if let Some(d) = &dir {
                std::fs::write(format!("{d}/plot{k}.png"), &png).unwrap();
            }
        }
    }
}
#[test]
fn box_plot_omits_channel_with_no_finite_samples() {
    let stats = crate::analysis::statistics::describe(&[f64::NAN], 0.95);
    let missing = stats.box_stats(&[]);
    assert!(!box_has_data(&missing));
    let zero = crate::analysis::statistics::describe(&[0.0, 0.0], 0.95).box_stats(&[0.0, 0.0]);
    assert!(box_has_data(&zero));
    let spec = PlotSpec::Boxes {
        title: "Test".into(),
        y_label: "V".into(),
        items: vec![("missing".into(), missing), ("zero".into(), zero)],
    };
    assert!(render_rgb(&spec, 440, 320).is_ok());
}
