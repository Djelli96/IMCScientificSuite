//! Tabellarische Rohdaten (CSV/TXT/Excel) und deren Umwandlung in Kanäle.
//!
//! Tabellen haben – anders als IMC-Dateien – keine verlässliche Metainformation zur
//! Zeitachse. Deshalb wird die Zeit-Spalte samt Einheit (s/ms/µs) explizit gewählt
//! bzw. aus dem Spaltenkopf erkannt. Ohne Zeit-Spalte gilt die eingegebene Abtastrate.

use std::path::PathBuf;

use super::{Channel, Dataset, XAxis, units};

#[derive(Clone, Debug, Default)]
pub struct RawTable {
    pub source: PathBuf,
    pub format: String,
    pub headers: Vec<String>,
    /// Einheit je Spalte (aus Einheitenzeile oder `[..]` im Kopf), sonst leer
    pub units: Vec<String>,
    /// Spaltenweise Werte; nicht numerische Zellen sind `NaN`
    pub columns: Vec<Vec<f64>>,
    pub notes: Vec<String>,
    /// Import problems that affect measurement values, separate from notes.
    pub warnings: Vec<String>,
}

/// Value columns that share one axis column, as written by the suite's exports.
struct AxisGroup {
    axis: usize,
    /// Conversion to seconds; `None` for frequency, distance or index axes.
    factor: Option<f64>,
    values: std::ops::Range<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TableConfig {
    /// Index der Zeit-Spalte; `None` = Zeilenindex mit `fallback_rate`
    pub time_column: Option<usize>,
    /// Umrechnungsfaktor der Zeit-Spalte in Sekunden (1.0 = s, 1e-3 = ms …)
    pub time_unit_seconds: f64,
    /// Abtastrate in Hz, wenn keine Zeit-Spalte gewählt ist
    pub fallback_rate: f64,
}

impl Default for TableConfig {
    fn default() -> Self {
        Self {
            time_column: None,
            time_unit_seconds: 1.0,
            fallback_rate: 1000.0,
        }
    }
}

impl RawTable {
    pub fn n_rows(&self) -> usize {
        self.columns.iter().map(|c| c.len()).max().unwrap_or(0)
    }

    /// Für automatisierte Prüfungen muss die Zeitachse ausdrücklich benannt,
    /// vollständig und eindeutig sein. Mehrere exportierte X-Spalten sind
    /// nur dann austauschbar, wenn sie in Sekunden dasselbe Raster beschreiben.
    pub fn declared_time_config(&self) -> Option<TableConfig> {
        let cfg = self.suggest_config();
        let index = cfg.time_column?;
        if !units::looks_like_time_header(&self.headers[index]) {
            return None;
        }
        let (_, factor) = self.column_time_unit(index)?;
        let time = &self.columns[index];
        if time.len() != self.n_rows() || !time.iter().all(|t| (t * factor).is_finite()) {
            return None;
        }
        for (i, header) in self.headers.iter().enumerate() {
            if i == index || !units::looks_like_time_header(header) {
                continue;
            }
            if let Some((_, scale)) = self.column_time_unit(i)
                && !time.iter().map(|t| t * factor).eq(self.columns[i].iter().map(|t| t * scale))
            {
                return None;
            }
        }
        Some(cfg)
    }

    /// Schlägt eine sinnvolle Konfiguration vor: Zeit-Spalte anhand des Kopfes bzw.
    /// streng monoton steigender erster Spalte, Zeiteinheit aus dem Kopf.
    pub fn suggest_config(&self) -> TableConfig {
        let mut cfg = TableConfig::default();
        if self.columns.len() < 2 || self.headers.len() != self.columns.len() || self.units.len() != self.columns.len() {
            return cfg;
        }
        // Eine deklarierte Zeitachse hat Vorrang vor einem bloßen Namen wie
        // "X". Messspalten wie "X [Hz]" dürfen nicht als Sekunden verschwinden.
        let mut has_time_header = false;
        for (i, header) in self.headers.iter().enumerate() {
            if !units::looks_like_time_header(header) {
                continue;
            }
            has_time_header = true;
            if !is_strictly_increasing(&self.columns[i]) {
                continue;
            }
            if let Some((_, factor)) = self.column_time_unit(i) {
                cfg.time_column = Some(i);
                cfg.time_unit_seconds = factor;
                return cfg;
            }
            if self.units[i].is_empty() && units::is_time_name(header.trim()) {
                cfg.time_column.get_or_insert(i);
            }
        }
        if !has_time_header && is_strictly_increasing(&self.columns[0]) {
            if let Some((_, factor)) = self.column_time_unit(0) {
                cfg.time_column = Some(0);
                cfg.time_unit_seconds = factor;
            } else if self.units[0].is_empty() {
                cfg.time_column = Some(0);
            }
        }
        cfg
    }

    /// Recognize tables that repeat an X column before its own value columns:
    /// `A: X [s];A [V];B: X [s];B [V]` (CSV export) or `Zeit [s];A;Zeit [s];B`
    /// (Excel export). Returns `None` if one time column applies to the table.
    fn axis_groups(&self) -> Option<Vec<AxisGroup>> {
        let base = |i: usize| without_duplicate_suffix(&self.headers[i]);
        let is_exported_axis = |i: usize| base(i).rsplit_once(": X [").is_some_and(|(_, unit)| unit.ends_with(']'));
        let columns = 0..self.headers.len();
        let exported = columns.clone().any(is_exported_axis);
        let time = columns
            .clone()
            .find(|&i| units::looks_like_time_header(base(i)) && self.column_time_unit(i).is_some());
        let is_axis = |&i: &usize| {
            if exported {
                is_exported_axis(i)
            } else {
                time.is_some_and(|time| base(i) == base(time)) || matches!(base(i), "x [Hz]" | "x [index]" | "x []")
            }
        };
        let axes: Vec<_> = columns.filter(is_axis).collect();
        if axes.first() != Some(&0) {
            return None;
        }
        let ends = axes.iter().skip(1).copied().chain([self.headers.len()]);
        let groups: Vec<_> = axes
            .iter()
            .zip(ends)
            .map(|(&axis, end)| AxisGroup {
                axis,
                factor: self.column_time_unit(axis).map(|(_, factor)| factor),
                values: axis + 1..end,
            })
            .collect();
        let valid = exported || groups.iter().all(|g| is_strictly_increasing(&self.columns[g.axis]));
        let single_time_axis = groups.len() == 1 && groups[0].factor.is_some() && is_strictly_increasing(&self.columns[0]);
        (valid && !single_time_axis).then_some(groups)
    }

    fn paired_channels(&self, groups: &[AxisGroup], ds: &mut Dataset) {
        for group in groups {
            let axis = &self.columns[group.axis];
            let axis_unit = &self.units[group.axis];
            for i in group.values.clone() {
                if axis.iter().zip(&self.columns[i]).any(|(x, y)| !x.is_finite() && y.is_finite()) {
                    self.warn_missing_axis(i, ds);
                }
                // The axis defines the length; gaps in the values stay visible.
                let (xs, values): (Vec<_>, Vec<_>) = axis.iter().zip(&self.columns[i]).filter(|(x, _)| x.is_finite()).unzip();
                if xs.is_empty() {
                    continue;
                }
                let x = uniform_if_possible(xs, group.factor.unwrap_or(1.0));
                let mut channel = make_channel(&self.headers[i], &self.units[i], values, x, axis_unit);
                if group.factor.is_none() {
                    channel.x_is_time = false;
                    channel.x_unit = axis_unit.clone();
                }
                ds.channels.push(channel);
            }
        }
        ds.notes.push(tr_fmt!(
            "{} X-Spalten erkannt und den jeweils folgenden Messspalten zugeordnet.",
            "Recognized {} X columns and assigned each to the value columns that follow it.",
            groups.len()
        ));
    }

    fn warn_missing_axis(&self, column: usize, ds: &mut Dataset) {
        ds.warn_import(tr_fmt!(
            "Kanal '{}': Messwerte ohne gültigen Zeitstempel wurden ausgelassen.",
            "Channel '{}': samples without a valid timestamp were skipped.",
            self.headers[column]
        ));
    }

    pub(crate) fn column_time_unit(&self, index: usize) -> Option<(String, f64)> {
        let hint = units::detect_time_unit_in_header(self.headers.get(index)?);
        let unit = self.units.get(index)?.trim();
        if unit.is_empty() {
            return hint;
        }
        let factor = units::time_unit_to_seconds(unit)?;
        if hint.is_some_and(|(_, f)| f != factor) {
            return None;
        }
        Some((unit.to_owned(), factor))
    }

    pub fn to_dataset(&self, cfg: &TableConfig) -> anyhow::Result<Dataset> {
        anyhow::ensure!(
            !self.columns.is_empty(),
            tr!("Die Tabelle enthält keine numerischen Spalten", "The table has no numeric columns")
        );
        anyhow::ensure!(
            self.headers.len() == self.columns.len() && self.units.len() == self.columns.len(),
            tr!(
                "Die Anzahl der Spalten, Überschriften und Einheiten stimmt nicht überein",
                "Column, header and unit counts differ"
            )
        );
        let mut ds = Dataset {
            source: self.source.clone(),
            format: self.format.clone(),
            notes: self.notes.clone(),
            ..Default::default()
        };
        for warning in &self.warnings {
            ds.warn_import(warning.clone());
        }
        // A deliberately changed time column or rate applies to the whole table.
        if *cfg == self.suggest_config()
            && let Some(groups) = self.axis_groups()
        {
            self.paired_channels(&groups, &mut ds);
            anyhow::ensure!(!ds.channels.is_empty(), tr!("Keine auswertbaren Kanäle gefunden", "No usable channels found"));
            return Ok(ds);
        }

        let time: Option<&Vec<f64>> = match cfg.time_column {
            Some(i) => {
                anyhow::ensure!(i < self.columns.len(), tr!("Ungültige Zeit-Spalte", "Invalid time column"));
                anyhow::ensure!(
                    cfg.time_unit_seconds.is_finite() && cfg.time_unit_seconds > 0.0,
                    tr!("Ungültige Zeiteinheit", "Invalid time unit")
                );
                let time = &self.columns[i];
                anyhow::ensure!(
                    is_strictly_increasing(time),
                    tr!(
                        "Die Zeit-Spalte muss mindestens zwei gültige, streng steigende Zeitwerte enthalten",
                        "The time column must contain at least two valid, strictly increasing timestamps"
                    )
                );
                Some(time)
            }
            None => {
                anyhow::ensure!(
                    cfg.fallback_rate.is_finite() && cfg.fallback_rate > 0.0 && cfg.fallback_rate.recip().is_finite(),
                    tr!("Abtastrate muss endlich und > 0 sein", "Sample rate must be finite and greater than zero")
                );
                None
            }
        };

        let source_time_unit = cfg
            .time_column
            .and_then(|i| self.column_time_unit(i))
            .filter(|(_, factor)| *factor == cfg.time_unit_seconds)
            .map(|(unit, _)| unit);
        for (ci, col) in self.columns.iter().enumerate() {
            if Some(ci) == cfg.time_column {
                continue;
            }
            let ch = match &time {
                Some(t) => {
                    // Lücken mit bekanntem Zeitpunkt bleiben im Raster für spätere Interpolation.
                    if t.iter().zip(col).any(|(x, y)| !x.is_finite() && y.is_finite()) {
                        self.warn_missing_axis(ci, &mut ds);
                    }
                    let (mut xs, mut vs): (Vec<_>, Vec<_>) = t.iter().copied().zip(col.iter().copied()).filter(|(t, _)| t.is_finite()).unzip();
                    let Some(first) = vs.iter().position(|v| v.is_finite()) else {
                        continue;
                    };
                    let last = vs.iter().rposition(|v| v.is_finite()).unwrap();
                    if first == last {
                        continue;
                    }
                    xs.truncate(last + 1);
                    vs.truncate(last + 1);
                    xs.drain(..first);
                    vs.drain(..first);
                    let x = uniform_if_possible(xs, cfg.time_unit_seconds);
                    make_channel(&self.headers[ci], &self.units[ci], vs, x, source_time_unit.as_deref().unwrap_or("s"))
                }
                None => {
                    let Some((first, vs)) = trim_empty_edges(col, &mut ds.notes, &self.headers[ci]) else {
                        continue;
                    };
                    make_channel(
                        &self.headers[ci],
                        &self.units[ci],
                        vs,
                        XAxis::Uniform {
                            dx: 1.0 / cfg.fallback_rate,
                            x0: first as f64 / cfg.fallback_rate,
                        },
                        "s",
                    )
                }
            };
            let irregularity = ch.sampling_irregularity();
            if irregularity > 0.01 {
                ds.notes.push(tr_fmt!(
                    "Kanal '{}': Zeitachse nicht äquidistant (max. Abweichung {:.1} %). FFT und PSD benötigen ein gleichmäßiges Zeitraster.",
                    "Channel '{}': time axis is unevenly spaced (max. deviation {:.1}%). FFT and PSD require a uniform time grid.",
                    ch.name,
                    irregularity * 100.0
                ));
            }
            ds.channels.push(ch);
        }
        anyhow::ensure!(!ds.channels.is_empty(), tr!("Keine auswertbaren Kanäle gefunden", "No usable channels found"));
        if let Some(i) = cfg.time_column {
            ds.notes.push(tr_fmt!(
                "Zeitachse aus Spalte '{}' (Einheit → Sekunden mit Faktor {}).",
                "Time axis from column '{}' (unit converted to seconds using factor {}).",
                self.headers[i],
                cfg.time_unit_seconds
            ));
        } else {
            ds.warn_import(tr_fmt!(
                "Keine Zeit-Spalte: Abtastrate {} Hz angenommen.",
                "No time column: assumed a sample rate of {} Hz.",
                cfg.fallback_rate
            ));
        }
        Ok(ds)
    }
}

fn make_channel(name: &str, unit: &str, values: Vec<f64>, x: XAxis, source_x_unit: &str) -> Channel {
    Channel {
        name: name.to_string(),
        unit: unit.to_string(),
        comment: String::new(),
        values,
        x,
        x_is_time: true,
        x_unit: "s".into(),
        source_x_unit: source_x_unit.into(),
        metadata: Default::default(),
    }
}

/// Remove the ` (2)` that the table reader appends to repeated headers.
fn without_duplicate_suffix(header: &str) -> &str {
    header
        .strip_suffix(')')
        .and_then(|h| h.rsplit_once(" ("))
        .filter(|(_, n)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        .map_or(header, |(base, _)| base)
}

/// Wandelt explizite Stützstellen in eine äquidistante Achse um, wenn sie es sind.
/// `factor` rechnet die Tabelleneinheit in die Einheit der Achse um.
fn uniform_if_possible(mut xs: Vec<f64>, factor: f64) -> XAxis {
    let rounded = rounded_grid(&xs, factor);
    xs.iter_mut().for_each(|x| *x *= factor);
    if let Some(step) = super::median_step(&xs) {
        let regular = xs.windows(2).all(|w| (((w[1] - w[0]) - step) / step).abs() < 1e-6);
        if regular {
            return XAxis::Uniform { dx: step, x0: xs[0] };
        }
    }
    rounded.unwrap_or(XAxis::Explicit(xs))
}

/// Find the uniform grid behind time stamps printed with few decimals, such as
/// 0.000333, 0.000667, 0.001 for 3 kHz. Every stamp must lie within half a unit
/// of the last printed digit, so gaps and jitter beyond that digit never qualify.
fn rounded_grid(xs: &[f64], factor: f64) -> Option<XAxis> {
    /// Coarser stamps could hide a missing sample in the rounding error.
    const MIN_STEP_IN_DIGITS: f64 = 10.0;
    if xs.len() < 4 {
        return None;
    }
    // A decimal with at most `d` digits after the point is reproduced exactly
    // by the correctly rounded quotient of two exact integers.
    let digits = (0..=12).find(|&d| {
        let scale = 10f64.powi(d);
        xs.iter().all(|x| (x * scale).abs() < 9e15 && (x * scale).round() / scale == *x)
    })?;
    let quantum = 10f64.powi(-digits);
    let n = (xs.len() - 1) as f64;
    let step = (xs[xs.len() - 1] - xs[0]) / n;
    if !step.is_finite() || step < MIN_STEP_IN_DIGITS * quantum {
        return None;
    }
    // Lowest and highest residual against a line through the first stamp.
    let residuals = |dx: f64| {
        xs.iter().enumerate().fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), (i, x)| {
            let residual = (x - xs[0]) - i as f64 * dx;
            (low.min(residual), high.max(residual))
        })
    };
    let noise = 8.0 * f64::EPSILON * xs[0].abs().max(xs[xs.len() - 1].abs());
    let allowed = quantum * (1.0 + 1e-6) + noise;
    let spread = |dx: f64| {
        let (low, high) = residuals(dx);
        high - low
    };
    // Rounding both ends by half a digit changes the slope by at most q / n.
    if spread(step) > 2.0 * allowed {
        return None;
    }
    // Any slope within the rounding error fits equally well: prefer a round
    // sample rate, otherwise minimize the (convex) spread.
    let rate = 1.0 / (step * factor);
    let simple = (0..6).map(|decimals| {
        let scale = 10f64.powi(decimals - rate.log10().floor() as i32);
        1.0 / ((rate * scale).round() / scale * factor)
    });
    let dx = simple.into_iter().find(|&dx| spread(dx) <= allowed).or_else(|| {
        let (mut low, mut high) = (step - 1.1 * quantum / n, step + 1.1 * quantum / n);
        for _ in 0..40 {
            let (a, b) = (low + (high - low) / 3.0, high - (high - low) / 3.0);
            if spread(a) <= spread(b) { high = b } else { low = a }
        }
        let dx = (low + high) / 2.0;
        (spread(dx) <= allowed).then_some(dx)
    })?;
    let (low, high) = residuals(dx);
    // Keep the recorded start unless the other stamps rule it out.
    let shift = if low.abs().max(high) <= allowed / 2.0 { 0.0 } else { (low + high) / 2.0 };
    Some(XAxis::Uniform {
        dx: dx * factor,
        x0: (xs[0] + shift) * factor,
    })
}

/// Entfernt führende/abschließende Lücken ohne innere Messlücken zu verändern.
fn trim_empty_edges(col: &[f64], notes: &mut Vec<String>, name: &str) -> Option<(usize, Vec<f64>)> {
    let first = col.iter().position(|v| v.is_finite())?;
    let last = col.iter().rposition(|v| v.is_finite())?;
    if first > 0 {
        notes.push(tr_fmt!(
            "Kanal '{name}': beginnt erst in Datenzeile {}.",
            "Channel '{name}': first valid sample is in data row {}.",
            first + 1
        ));
    }
    (last > first).then(|| (first, col[first..=last].to_vec()))
}

fn is_strictly_increasing(v: &[f64]) -> bool {
    let finite = v.iter().filter(|x| x.is_finite());
    finite.clone().nth(1).is_some() && finite.is_sorted_by(|a, b| a < b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ms_time_column_gives_correct_rate() {
        let t = RawTable {
            headers: vec!["Zeit [ms]".into(), "U".into()],
            units: vec![String::new(), "V".into()],
            columns: vec![vec![0.0, 0.5, 1.0, 1.5], vec![1.0, 2.0, 3.0, 4.0]],
            ..Default::default()
        };
        let cfg = t.suggest_config();
        assert_eq!(cfg.time_column, Some(0));
        assert_eq!(cfg.time_unit_seconds, 1e-3);
        let ds = t.to_dataset(&cfg).unwrap();
        assert_eq!(ds.channels[0].source_x_unit, "ms");
        let fs = ds.channels[0].sample_rate().unwrap();
        assert!((fs - 2000.0).abs() < 1e-6, "fs = {fs}");
        let bytes = crate::io::raw_export::encode_dataset(&ds).unwrap();
        let (restored, _) = crate::io::imc::read_bytes(&bytes).unwrap();
        assert_eq!(restored.channels[0].x_values(), ds.channels[0].x_values());
    }

    #[test]
    fn declared_time_takes_precedence_over_a_rising_signal() {
        for header in ["X [Hz]", "X [m/s]", "X", "U [V]"] {
            let csv = format!("{header};time-us;I\n0;0;1\n1;2;3\n2;4;5");
            let t = crate::io::text::read_text(csv.as_bytes()).unwrap();
            let cfg = t.suggest_config();
            assert_eq!(t.declared_time_config(), Some(cfg.clone()));
            assert_eq!(cfg.time_column, Some(1), "{header}");
            assert_eq!(cfg.time_unit_seconds, 1e-6);
            let ds = t.to_dataset(&cfg).unwrap();
            assert_eq!(ds.channels[0].values, [0.0, 1.0, 2.0]);
            assert_eq!(ds.channels[0].x_values(), [0.0, 2e-6, 4e-6]);
        }
    }

    #[test]
    fn declared_time_requires_a_complete_shared_grid() {
        for (second, allowed) in [("500", true), ("1", false), ("", false)] {
            let csv = format!("U [V]: X [s];U [V];I: X [ms];I [A]\n0;1;0;4\n0.5;2;{second};5\n1;3;1000;6");
            let t = crate::io::text::read_text(csv.as_bytes()).unwrap();
            assert_eq!(t.units, ["s", "V", "ms", "A"]);
            assert_eq!(t.declared_time_config().is_some(), allowed, "{csv}");
        }
        for csv in ["Time;U\n1;2\n2;3", "A;B\n1;2\n2;3", "Time [s];U\n0;1\n;2\n1;3"] {
            let t = crate::io::text::read_text(csv.as_bytes()).unwrap();
            assert_eq!(t.declared_time_config(), None, "{csv}");
        }
    }

    #[test]
    fn explicit_non_time_units_and_single_signals_are_not_consumed_as_time() {
        for csv in ["X [m/s];Y\n1;4\n2;5", "U [V];I [A]\n1;4\n2;5", "time_ms;I\ns;A\n1;4\n2;5", "X\n1\n2"] {
            let t = crate::io::text::read_text(csv.as_bytes()).unwrap();
            assert_eq!(t.suggest_config().time_column, None, "{csv}");
        }
    }

    #[test]
    fn malformed_table_reports_a_shape_error_instead_of_indexing_missing_units() {
        let t = RawTable {
            headers: vec!["t".into(), "U".into()],
            columns: vec![vec![0.0, 1.0], vec![1.0, 2.0]],
            ..Default::default()
        };
        assert!(t.to_dataset(&t.suggest_config()).is_err());
    }

    #[test]
    fn sample_rate_fallback_preserves_interior_gaps() {
        let t = RawTable {
            headers: vec!["a".into(), "b".into()],
            units: vec![String::new(); 2],
            columns: vec![vec![0.0; 5], vec![f64::NAN, 1.0, f64::NAN, 3.0, f64::NAN]],
            ..Default::default()
        };
        let ds = t.to_dataset(&TableConfig::default()).unwrap();
        let values = &ds.channels[1].values;
        assert_eq!(values.len(), 3);
        assert_eq!((values[0], values[2]), (1.0, 3.0));
        assert!(values[1].is_nan());
        assert_eq!(ds.channels[1].x_at(0), ds.channels[0].x_at(1));
    }

    #[test]
    fn non_monotonic_time_column_is_rejected() {
        let t = RawTable {
            headers: vec!["Zeit".into(), "U".into()],
            units: vec!["s".into(), "V".into()],
            columns: vec![vec![0.0, 0.5, 0.25, 1.0], vec![1.0, 2.0, 3.0, 4.0]],
            ..Default::default()
        };
        assert!(
            t.to_dataset(&TableConfig {
                time_column: Some(0),
                ..Default::default()
            })
            .is_err()
        );
    }

    #[test]
    fn time_column_keeps_timestamps_of_interior_gaps() {
        let t = RawTable {
            headers: vec!["Zeit".into(), "U".into()],
            units: vec!["s".into(), "V".into()],
            columns: vec![vec![0.0, 0.5, 1.0, 1.5], vec![f64::NAN, 1.0, f64::NAN, 3.0]],
            ..Default::default()
        };
        let ds = t.to_dataset(&t.suggest_config()).unwrap();
        let ch = &ds.channels[0];
        assert_eq!(ch.x_values(), [0.5, 1.0, 1.5]);
        assert!(ch.values[1].is_nan());
    }

    #[test]
    fn time_stamps_rounded_to_printed_digits_form_a_uniform_grid() {
        for (rate, decimals) in [(3000.0, 6), (44_100.0, 7), (60.0, 4), (7.0, 3), (3.0, 2)] {
            for unit in ["s", "ms"] {
                // Column values as parsed from text with a fixed number of decimals.
                let scale = if unit == "ms" { 1e3 } else { 1.0 };
                let decimals = if unit == "ms" { decimals - 3_i32.min(decimals) } else { decimals };
                if decimals == 0 {
                    continue;
                }
                let time: Vec<f64> = (0..2000)
                    .map(|i| format!("{:.*}", decimals as usize, i as f64 / rate * scale).parse().unwrap())
                    .collect();
                let t = RawTable {
                    headers: vec!["Zeit".into(), "U".into()],
                    units: vec![unit.into(), "V".into()],
                    columns: vec![time.clone(), vec![1.0; time.len()]],
                    ..Default::default()
                };
                let ds = t.to_dataset(&t.suggest_config()).unwrap();
                let XAxis::Uniform { dx, x0 } = ds.channels[0].x else {
                    panic!("{rate} Hz, {decimals} decimals in {unit}")
                };
                assert!((dx * rate - 1.0).abs() < 1e-12 && x0 == 0.0, "{rate} Hz: dx {dx}, x0 {x0}");
            }
        }
    }

    #[test]
    fn gaps_and_jitter_beyond_the_printed_digits_stay_explicit() {
        let grid: Vec<f64> = (0..300).map(|i| (i as f64 / 3000.0 * 1e6).round() / 1e6).collect();
        let mut gap = grid.clone();
        gap.remove(150);
        let mut jitter = grid.clone();
        jitter[100] = (jitter[100] * 1e6 + 2.0).round() / 1e6;
        let mut drift = grid.clone();
        drift.iter_mut().skip(200).for_each(|t| *t = (*t * 1e6 + 3.0).round() / 1e6);
        for xs in [
            gap,
            jitter,
            drift,
            // Too coarse: a missing sample could look like rounding.
            vec![0.0, 1.0, 2.0, 4.0, 5.0],
            vec![0.0, 10.0, 20.0, 40.0, 50.0],
            vec![0.0, 0.0003, 0.0007, 0.001],
        ] {
            assert!(matches!(uniform_if_possible(xs.clone(), 1.0), XAxis::Explicit(x) if x == xs));
        }
    }

    #[test]
    fn repeated_time_columns_apply_to_the_values_that_follow() {
        let csv = "A: X [s];A [V];B: X [s];B [A]\n0;1;0;10\n1;2;0.1;20\n2;3;0.2;30\n;;0.3;40";
        let twice = "Zeit [s];A [V];Zeit [s];B [A]\n0;1;0;10\n1;2;0.1;20\n2;3;0.2;30\n;;0.3;40";
        for text in [csv, twice] {
            let t = crate::io::text::read_text(text.as_bytes()).unwrap();
            let ds = t.to_dataset(&t.suggest_config()).unwrap();
            assert_eq!(ds.channel_names(), ["A [V]", "B [A]"]);
            assert_eq!(ds.channels[0].x, XAxis::Uniform { dx: 1.0, x0: 0.0 });
            assert_eq!(ds.channels[0].values, [1.0, 2.0, 3.0]);
            assert!((ds.channels[1].dx().unwrap() - 0.1).abs() < 1e-12);
            assert_eq!(ds.channels[1].values, [10.0, 20.0, 30.0, 40.0]);
            assert!(ds.metadata.import_warnings.is_empty());
        }
        // A measured duration is not an axis, and a manual choice stays global.
        let t = crate::io::text::read_text("Time [s];U;t_rise [ms];I\n0;1;1;4\n1;2;2;5\n2;3;3;6".as_bytes()).unwrap();
        assert_eq!(t.to_dataset(&t.suggest_config()).unwrap().channels.len(), 3);
        let t = crate::io::text::read_text(csv.as_bytes()).unwrap();
        let manual = TableConfig {
            fallback_rate: 50.0,
            ..Default::default()
        };
        let ds = t.to_dataset(&manual).unwrap();
        assert_eq!(ds.channels.len(), 4);
        assert_eq!(ds.channels[1].sample_rate(), Some(50.0));
    }

    #[test]
    fn exported_spectra_and_single_samples_keep_their_axes() {
        let csv = "U: X [s],U [V],FFT: X [Hz],FFT [V],P: X [s],P [A]\n0,1,0,7,42,9\n0.5,2,50,8,,\n1,3,100,9,,\n";
        let t = crate::io::text::read_text(csv.as_bytes()).unwrap();
        let ds = t.to_dataset(&t.suggest_config()).unwrap();
        assert_eq!(ds.channels.len(), 3);
        assert!(!ds.channels[1].x_is_time);
        assert_eq!(ds.channels[1].x_unit, "Hz");
        assert_eq!(ds.channels[1].x_values(), [0.0, 50.0, 100.0]);
        assert_eq!((ds.channels[2].x_at(0), ds.channels[2].len()), (42.0, 1));
    }
}
