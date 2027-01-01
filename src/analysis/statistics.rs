//! Deskriptive Statistik je Kanal (Konfidenzintervall über Student-t).

use crate::dsp::special::{percentile_sorted, sorted_copy, t_ppf};
use crate::report::{AnalysisOutput, BoxStats, PlotSpec, Series, SeriesStyle, Table, Value, fmt_num};

use crate::data::Channel;

use super::Signal;

#[derive(Clone, Debug, Default)]
pub struct Stats {
    pub n: usize,
    pub mean: f64,
    pub median: f64,
    pub min: f64,
    pub max: f64,
    pub variance: f64,
    pub std: f64,
    pub rms: f64,
    pub peak_to_peak: f64,
    pub skewness: f64,
    pub kurtosis: f64,
    pub energy: f64,
    pub mad: f64,
    pub iqr: f64,
    pub cv: f64,
    pub ci_lower: f64,
    pub ci_upper: f64,
    pub confidence: f64,
    pub q01: f64,
    pub q05: f64,
    pub q25: f64,
    pub q75: f64,
    pub q95: f64,
    pub q99: f64,
}

pub fn describe(x: &[f64], confidence: f64) -> Stats {
    let s = sorted_copy(x);
    let n = s.len();
    if n == 0 {
        return Stats {
            mean: f64::NAN,
            confidence,
            ..Default::default()
        };
    }
    let nf = n as f64;
    let mean = s.iter().sum::<f64>() / nf;
    let m2 = s.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / nf;
    let m3 = s.iter().map(|v| (v - mean).powi(3)).sum::<f64>() / nf;
    let m4 = s.iter().map(|v| (v - mean).powi(4)).sum::<f64>() / nf;
    let variance = if n > 1 { m2 * nf / (nf - 1.0) } else { 0.0 };
    let std = variance.sqrt();
    let median = percentile_sorted(&s, 50.0);
    let mut dev: Vec<f64> = s.iter().map(|v| (v - median).abs()).collect();
    dev.sort_by(|a, b| a.total_cmp(b));
    let margin = if n > 1 && std > 0.0 {
        std / nf.sqrt() * t_ppf((1.0 + confidence) / 2.0, nf - 1.0)
    } else {
        0.0
    };
    let q = |p| percentile_sorted(&s, p);
    Stats {
        n,
        mean,
        median,
        min: s[0],
        max: s[n - 1],
        variance,
        std,
        rms: (s.iter().map(|v| v * v).sum::<f64>() / nf).sqrt(),
        peak_to_peak: s[n - 1] - s[0],
        skewness: if m2 > 0.0 { m3 / m2.powf(1.5) } else { 0.0 },
        kurtosis: if m2 > 0.0 { m4 / (m2 * m2) - 3.0 } else { 0.0 },
        energy: s.iter().map(|v| v * v).sum(),
        mad: percentile_sorted(&dev, 50.0),
        iqr: q(75.0) - q(25.0),
        // Bei Wechselgrößen (Mittelwert ≈ 0) ist der Variationskoeffizient sinnlos
        cv: if mean.abs() > 0.01 * std && mean != 0.0 { std / mean } else { f64::NAN },
        ci_lower: mean - margin,
        ci_upper: mean + margin,
        confidence,
        q01: q(1.0),
        q05: q(5.0),
        q25: q(25.0),
        q75: q(75.0),
        q95: q(95.0),
        q99: q(99.0),
    }
}

impl Stats {
    pub fn rows(&self) -> Vec<(String, f64, bool)> {
        // (Name, Wert, hat Einheit des Signals)
        let percent = fmt_num(self.confidence * 100.0);
        let lower = tr_fmt!("KI {percent} % unten", "{percent}% CI lower bound");
        let upper = tr_fmt!("KI {percent} % oben", "{percent}% CI upper bound");
        [
            (tr!("Anzahl Werte", "Sample count"), self.n as f64, false),
            (tr!("Mittelwert", "Mean"), self.mean, true),
            ("Median", self.median, true),
            ("Minimum", self.min, true),
            ("Maximum", self.max, true),
            (tr!("Spitze-Spitze", "Peak to peak"), self.peak_to_peak, true),
            (tr!("Effektivwert (RMS)", "RMS"), self.rms, true),
            (tr!("Standardabweichung", "Standard deviation"), self.std, true),
            (tr!("Varianz", "Variance"), self.variance, false),
            (tr!("Schiefe", "Skewness"), self.skewness, false),
            (tr!("Exzess (Kurtosis − 3)", "Excess kurtosis (kurtosis − 3)"), self.kurtosis, false),
            (tr!("Energie Σx²", "Energy Σx²"), self.energy, false),
            ("MAD", self.mad, true),
            ("IQR", self.iqr, true),
            (tr!("Variationskoeffizient", "Coefficient of variation"), self.cv, false),
            (lower.as_str(), self.ci_lower, true),
            (upper.as_str(), self.ci_upper, true),
            (tr!("Quantil 1 %", "1st percentile"), self.q01, true),
            (tr!("Quantil 5 %", "5th percentile"), self.q05, true),
            (tr!("Quantil 95 %", "95th percentile"), self.q95, true),
            (tr!("Quantil 99 %", "99th percentile"), self.q99, true),
        ]
        .into_iter()
        .map(|(label, value, has_unit)| (label.into(), value, has_unit))
        .collect()
    }

    pub fn box_stats(&self, sorted: &[f64]) -> BoxStats {
        if self.n == 0 {
            return BoxStats {
                min: f64::NAN,
                max: f64::NAN,
                ..BoxStats::default()
            };
        }
        let lo_lim = self.q25 - 1.5 * self.iqr;
        let hi_lim = self.q75 + 1.5 * self.iqr;
        BoxStats {
            min: self.min,
            q1: self.q25,
            median: self.median,
            q3: self.q75,
            max: self.max,
            whisker_lo: sorted.iter().copied().find(|v| *v >= lo_lim).unwrap_or(self.min),
            whisker_hi: sorted.iter().rev().copied().find(|v| *v <= hi_lim).unwrap_or(self.max),
            mean: self.mean,
        }
    }
}

/// Statistik mehrerer vorbereiteter Signale. [`Signal::from_channel`] schließt Messlücken
/// durch Interpolation; diese Werte zählen hier mit, worauf ein Hinweis aufmerksam macht.
/// Für Kanäle mit Lücken [`channel_statistics_table`] verwenden.
pub fn statistics_table(signals: &[Signal]) -> AnalysisOutput {
    let items: Vec<_> = signals.iter().map(|s| (s.name.as_str(), s.unit.as_str(), s.values.as_slice())).collect();
    let mut out = table_of(&items);
    out.summary.extend(signals.iter().filter(|s| s.processing.is_some()).map(Signal::label));
    out
}

/// Statistik mehrerer Kanäle nur aus den tatsächlich aufgezeichneten Werten. Fehlwerte
/// werden weder interpoliert noch mitgezählt, sondern als eigene Zeile ausgewiesen.
pub fn channel_statistics_table(channels: &[&Channel]) -> AnalysisOutput {
    let items: Vec<_> = channels.iter().map(|c| (c.name.as_str(), c.unit.as_str(), c.values.as_slice())).collect();
    table_of(&items)
}

/// Tabelle „Kennwert × Kanal“ (passt auch bei vielen Kennwerten auf eine Seite) und Boxplot.
fn table_of(signals: &[(&str, &str, &[f64])]) -> AnalysisOutput {
    let mut out = AnalysisOutput::new(
        tr!("Statistik", "Statistics"),
        tr!("Statistische Kennwerte", "Summary statistics"),
        tr!("alle Kanäle", "All channels"),
    );
    let stats: Vec<Stats> = signals.iter().map(|(_, _, values)| describe(values, 0.95)).collect();
    let mut headers = vec![tr!("Kennwert", "Metric").to_string()];
    headers.extend(
        signals
            .iter()
            .map(|(name, unit, _)| if unit.is_empty() { name.to_string() } else { format!("{name} [{unit}]") }),
    );
    let mut t = Table {
        title: tr!("Statistik je Kanal", "Statistics by channel").into(),
        headers,
        ..Default::default()
    };
    let metric_rows: Vec<_> = stats.iter().map(Stats::rows).collect();
    if let Some(first) = metric_rows.first() {
        for (ri, (name, _, _)) in first.iter().enumerate() {
            let mut row = vec![Value::Text(name.clone())];
            for metrics in &metric_rows {
                let v = metrics[ri].1;
                row.push(if ri == 0 { Value::Int(v as i64) } else { Value::Num(v) });
            }
            t.rows.push(row);
            if ri == 0 {
                let missing = signals.iter().zip(&stats).map(|((_, _, values), st)| Value::from(values.len() - st.n));
                t.rows
                    .push(std::iter::once(tr!("Fehlende Werte", "Missing samples").into()).chain(missing).collect());
            }
        }
    }
    out.tables.push(t);
    let items = signals
        .iter()
        .zip(&stats)
        .map(|((name, _, values), st)| (name.to_string(), st.box_stats(&sorted_copy(values))))
        .collect();
    out.plots.push(PlotSpec::Boxes {
        title: tr!("Boxplot je Kanal", "Box plot by channel").into(),
        y_label: tr!("Wert", "Value").into(),
        items,
    });
    out
}

/// Verteilung eines Signals: Histogramm und Q-Q-Plot gegen Normalverteilung.
pub fn distribution(sig: &Signal, bins: usize) -> AnalysisOutput {
    let mut out = AnalysisOutput::new(tr!("Statistik", "Statistics"), tr!("Verteilung", "Distribution"), &sig.name);
    let s = sorted_copy(&sig.values);
    let st = describe(&sig.values, 0.95);
    let bins = bins.max(5);
    let (lo, hi) = (st.min, st.max);
    let w = if hi > lo { (hi - lo) / bins as f64 } else { 1.0 };
    let mut counts = vec![0.0; bins];
    for v in &s {
        let b = (((v - lo) / w) as usize).min(bins - 1);
        counts[b] += 1.0;
    }
    let centers: Vec<f64> = (0..bins).map(|i| lo + (i as f64 + 0.5) * w).collect();
    out.plots.push(PlotSpec::xy(
        tr_fmt!("Histogramm – {}", "Histogram – {}", sig.name),
        sig.y_label(),
        tr!("Häufigkeit", "Count"),
        vec![Series::line(tr!("Häufigkeit", "Count"), centers, counts).with_style(SeriesStyle::Bars)],
    ));
    // Q-Q: theoretische Quantile (Filliben) gegen geordnete Werte
    let n = s.len();
    let step = (n / 2000).max(1);
    let (mut qx, mut qy) = (Vec::new(), Vec::new());
    for i in (0..n).step_by(step) {
        let p = (i as f64 + 1.0 - 0.3175) / (n as f64 + 0.365);
        qx.push(crate::dsp::special::norm_ppf(p));
        qy.push(s[i]);
    }
    let line_x = vec![-4.0, 4.0];
    let line_y = vec![st.mean - 4.0 * st.std, st.mean + 4.0 * st.std];
    out.plots.push(PlotSpec::xy(
        tr_fmt!("Q-Q-Plot (Normalverteilung) – {}", "Normal Q–Q plot – {}", sig.name),
        tr!("Theoretische Quantile", "Theoretical quantiles"),
        tr!("Geordnete Werte", "Ordered values"),
        vec![
            Series::line(tr!("Messwerte", "Measured values"), qx, qy).with_style(SeriesStyle::Points),
            Series::line(tr!("Normalverteilung", "Normal distribution"), line_x, line_y),
        ],
    ));
    out.summary.push(tr_fmt!(
        "Schiefe {} / Exzess {} – {}",
        "Skewness {} / excess kurtosis {} – {}",
        crate::report::fmt_num(st.skewness),
        crate::report::fmt_num(st.kurtosis),
        if st.skewness.abs() < 0.5 && st.kurtosis.abs() < 1.0 {
            tr!("annähernd normalverteilt", "approximately normally distributed")
        } else {
            tr!("deutlich nicht normalverteilt", "clearly not normally distributed")
        }
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_statistics_count_recorded_samples_only_and_report_missing_ones() {
        let mut values = vec![f64::NAN; 100];
        values[0] = 0.0;
        values[99] = 10.0;
        let channel = Channel {
            name: "x".into(),
            unit: "V".into(),
            comment: String::new(),
            values,
            x: crate::data::XAxis::Uniform { dx: 1.0, x0: 0.0 },
            x_is_time: true,
            x_unit: "s".into(),
            source_x_unit: "s".into(),
            metadata: Default::default(),
        };
        let rows = &channel_statistics_table(&[&channel]).tables[0].rows;
        assert_eq!(rows[0][1], Value::Int(2));
        assert_eq!(rows[1][1], Value::Int(98));
        // Two samples 0 and 10: standard deviation 7.07, not the 2.93 of an interpolated ramp
        let Value::Num(std) = rows[8][1] else { panic!("expected a number") };
        assert!((std - 50f64.sqrt()).abs() < 1e-12, "{std}");
        // The prepared signal contains interpolated values, and the output says so.
        let signal = Signal::from_channel(&channel, None).unwrap();
        assert!(statistics_table(&[signal]).summary[0].contains("98"));
    }

    #[test]
    fn confidence_interval_labels_use_configured_percent() {
        let rows = describe(&[1.0, 3.0, 5.0], 0.9).rows();
        assert!(rows.iter().any(|row| row.0 == tr!("KI 90 % unten", "90% CI lower bound")));
        assert!(rows.iter().any(|row| row.0 == tr!("KI 90 % oben", "90% CI upper bound")));
    }

    #[test]
    fn basic_stats() {
        let s = describe(&[1.0, 2.0, 3.0, 4.0, 5.0], 0.95);
        assert_eq!(s.mean, 3.0);
        assert_eq!(s.median, 3.0);
        assert!((s.std - 1.5811388).abs() < 1e-6);
        assert!((s.ci_upper - 4.963243).abs() < 1e-5); // scipy: 3 + 0.7071*2.776
        assert_eq!(s.iqr, 2.0);
        assert_eq!(s.skewness, 0.0);
    }
}
