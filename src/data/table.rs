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

        let time: Option<Vec<f64>> = match cfg.time_column {
            Some(i) => {
                anyhow::ensure!(i < self.columns.len(), tr!("Ungültige Zeit-Spalte", "Invalid time column"));
                anyhow::ensure!(
                    cfg.time_unit_seconds.is_finite() && cfg.time_unit_seconds > 0.0,
                    tr!("Ungültige Zeiteinheit", "Invalid time unit")
                );
                let time: Vec<f64> = self.columns[i].iter().map(|v| v * cfg.time_unit_seconds).collect();
                anyhow::ensure!(
                    is_strictly_increasing(&time),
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
                        ds.warn_import(tr_fmt!(
                            "Kanal '{}': Messwerte ohne gültigen Zeitstempel wurden ausgelassen.",
                            "Channel '{}': samples without a valid timestamp were skipped.",
                            self.headers[ci]
                        ));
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
                    let x = uniform_if_possible(xs);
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

/// Wandelt explizite Stützstellen in eine äquidistante Achse um, wenn sie es sind.
fn uniform_if_possible(xs: Vec<f64>) -> XAxis {
    if let Some(step) = super::median_step(&xs) {
        let regular = xs.windows(2).all(|w| (((w[1] - w[0]) - step) / step).abs() < 1e-6);
        if regular {
            return XAxis::Uniform { dx: step, x0: xs[0] };
        }
    }
    XAxis::Explicit(xs)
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
}
