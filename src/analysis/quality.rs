//! Signalqualität (SINAD, THD, Drift, Offset, Rauschboden) und automatische Bewertung.

use crate::dsp::{self, special, window::Window};
use crate::report::{AnalysisOutput, Table, Value, fmt_num};

use super::{Signal, anomaly, frequency};

#[derive(Clone, Debug, Default)]
pub struct Quality {
    pub snr_db: f64,
    pub thd_percent: f64,
    pub drift_total: f64,
    pub drift_per_s: f64,
    pub offset: f64,
    pub baseline: f64,
    pub noise_floor: f64,
    pub outliers: usize,
    pub clipping_percent: f64,
}

pub fn assess(sig: &Signal) -> Quality {
    let x = &sig.values;
    if x.len() < 4 {
        return Quality {
            snr_db: f64::NAN,
            thd_percent: f64::NAN,
            ..Default::default()
        };
    }
    let sp = frequency::spectrum(x, sig.fs, Window::Hann, 5);
    let power: Vec<f64> = sp.amp.iter().map(|a| a * a / 2.0).collect();
    // Signalband: Grundwelle ± max(2 %, 3 Bins) (Hann-Fenster verbreitert den Peak)
    let half = (sp.dominant_freq * 0.02).max(3.0 * sp.df);
    let (mut ps, mut pn) = (0.0, 0.0);
    for (f, p) in sp.freq.iter().zip(&power).skip(1) {
        if (f - sp.dominant_freq).abs() <= half {
            ps += p;
        } else {
            pn += p;
        }
    }
    let snr_db = if pn > 0.0 { 10.0 * (ps / pn).log10() } else { f64::NAN };
    let thd = if sp.dominant_amp > 0.0 {
        100.0 * sp.harmonics.iter().map(|h| h.amplitude.powi(2)).sum::<f64>().sqrt() / sp.dominant_amp
    } else {
        f64::NAN
    };
    let (slope, _) = dsp::linear_fit(x);
    let sorted_amp = special::sorted_copy(&sp.amp);
    let thr = special::percentile_sorted(&sorted_amp, 25.0);
    let low: Vec<f64> = sp.amp.iter().copied().filter(|a| *a <= thr).collect();
    let (lo, hi) = dsp::min_max(x);
    let mut levels = Vec::with_capacity(9);
    for &value in x.iter().filter(|v| v.is_finite()) {
        if !levels.contains(&value) {
            levels.push(value);
            if levels.len() > 8 {
                break;
            }
        }
    }
    let clipping_percent = if levels.len() > 8 {
        let at_limits = x.iter().filter(|v| **v == lo || **v == hi).count();
        100.0 * at_limits as f64 / x.len() as f64
    } else {
        f64::NAN
    };
    Quality {
        snr_db,
        thd_percent: thd,
        drift_total: slope * (x.len() - 1) as f64,
        drift_per_s: slope * sig.fs,
        offset: dsp::mean(x),
        baseline: special::percentile_sorted(&special::sorted_copy(x), 10.0),
        noise_floor: dsp::mean(&low),
        outliers: anomaly::zscore(x, 3.0).len(),
        clipping_percent,
    }
}

#[derive(Clone, Debug)]
pub struct Assessment {
    pub score: f64,
    pub noise: &'static str,
    pub drift: &'static str,
    pub quality: &'static str,
    pub recommendation: &'static str,
    pub notes: Vec<String>,
}

pub fn evaluate(sig: &Signal, q: &Quality, drift_threshold: f64) -> Assessment {
    let (lo, hi) = dsp::min_max(&sig.values);
    if sig.values.len() < 4 || !(lo.is_finite() && hi.is_finite()) || hi - lo <= lo.abs().max(hi.abs()) * 8.0 * f64::EPSILON {
        return Assessment {
            score: 0.0,
            noise: tr!("nicht bestimmbar", "not assessable"),
            drift: tr!("nicht bestimmbar", "not assessable"),
            quality: tr!("nicht auswertbar", "not assessable"),
            recommendation: tr!("Keine Kennzahl möglich", "No score available"),
            notes: vec![
                tr!(
                    "Konstantes Signal oder zu wenige Messwerte – Verkabelung, Messbereich und Aufzeichnung prüfen.",
                    "Constant signal or too few samples – check wiring, measuring range and recording."
                )
                .into(),
            ],
        };
    }
    let range = if hi > lo { hi - lo } else { 1.0 };
    let drift_ratio = q.drift_total.abs() / range;
    let mut score = 100.0;
    score -= if q.snr_db.is_finite() { (20.0 - q.snr_db).max(0.0) * 1.5 } else { 0.0 };
    score -= (drift_ratio / drift_threshold * 10.0).min(30.0);
    // Ausreißer relativ zur Signallänge bewerten (bei 1 Mio. Werten sind 5 Ausreißer unkritisch)
    let outlier_pct = 100.0 * q.outliers as f64 / sig.values.len() as f64;
    score -= (outlier_pct * 20.0).min(30.0);
    let mut notes = Vec::new();
    if q.clipping_percent > 0.5 {
        score -= 20.0;
        notes.push(tr_fmt!(
            "{} % der Werte liegen exakt auf Minimum/Maximum – Übersteuerung (Clipping) des Messbereichs prüfen.",
            "{}% of samples are exactly at the minimum or maximum – check for clipping.",
            fmt_num(q.clipping_percent)
        ));
    }
    notes.push(
        tr!(
            "Die Kennzahl bezieht Rauschen und Verzerrung auf die stärkste Spektrallinie. Bei breitbandigen Signalen, Mehrtonsignalen, Gleichgrößen und Rampen ist sie auch bei einwandfreier Messung niedrig; eine Aussage über den Sensor ist daraus nicht ableitbar.",
            "The score relates noise and distortion to the strongest spectral line. Broadband, multi-tone, DC and ramp signals score low even when measured perfectly, so it says nothing about the sensor."
        )
        .into(),
    );
    let score = score.clamp(0.0, 100.0);
    Assessment {
        score,
        noise: if q.snr_db > 30.0 {
            tr!("niedrig", "low")
        } else if q.snr_db > 15.0 {
            tr!("mittel", "moderate")
        } else {
            tr!("hoch", "high")
        },
        drift: if drift_ratio < drift_threshold {
            tr!("keine", "none")
        } else {
            tr!("vorhanden", "present")
        },
        quality: if score >= 90.0 {
            tr!("sehr hoch", "very high")
        } else if score >= 75.0 {
            tr!("hoch", "high")
        } else if score >= 50.0 {
            tr!("mittel", "moderate")
        } else {
            tr!("niedrig", "low")
        },
        recommendation: if score >= 75.0 {
            tr!("Kennwerte unauffällig", "Metrics unremarkable")
        } else {
            tr!(
                "Kennwerte weichen von einem sauberen Einzelton ab – Signalverlauf ansehen",
                "Metrics differ from a clean single tone – inspect the signal"
            )
        },
        notes,
    }
}

pub fn quality_analysis(sig: &Signal) -> AnalysisOutput {
    let q = assess(sig);
    let a = evaluate(sig, &q, 0.05);
    let u = sig.unit.as_str();
    let mut out = AnalysisOutput::new(
        tr!("Signalqualität", "Signal quality"),
        tr!("Signalqualität und Bewertung", "Signal quality and assessment"),
        sig.label(),
    );
    out.tables.push(Table::key_values(
        tr!("Signalqualität", "Signal quality"),
        vec![
            (
                tr!("Signal zu Rauschen und Verzerrung (SINAD)", "Signal to noise and distortion (SINAD)"),
                q.snr_db.into(),
                "dB",
            ),
            (tr!("Klirrfaktor (THD)", "Total harmonic distortion (THD)"), q.thd_percent.into(), "%"),
            (tr!("Drift über Messdauer", "Drift over measurement duration"), q.drift_total.into(), u),
            (tr!("Driftrate", "Drift rate"), Value::Num(q.drift_per_s), &format!("{u}/s")),
            (tr!("Offset (Mittelwert)", "Offset (mean)"), q.offset.into(), u),
            (tr!("Grundlinie (10 %-Quantil)", "Baseline (10th percentile)"), q.baseline.into(), u),
            (tr!("Rauschboden (Spektrum)", "Noise floor (spectrum)"), q.noise_floor.into(), u),
            (tr!("Ausreißer (|z| > 3)", "Outliers (|z| > 3)"), q.outliers.into(), ""),
            (tr!("Werte am Messbereichsrand", "Samples at range limits"), q.clipping_percent.into(), "%"),
        ],
    ));
    out.tables.push(Table::key_values(
        tr!("Automatische Einordnung", "Automatic classification"),
        vec![
            (
                tr!("Kennzahl (Bezug: sauberer Einzelton)", "Score (relative to a clean single tone)"),
                a.score.into(),
                "%",
            ),
            (tr!("Rauschen", "Noise"), a.noise.into(), ""),
            ("Drift", a.drift.into(), ""),
            (tr!("Einstufung", "Rating"), a.quality.into(), ""),
            (tr!("Hinweis", "Note"), a.recommendation.into(), ""),
        ],
    ));
    out.summary.push(tr_fmt!(
        "Kennzahl {} % – {}. {}.",
        "Score {}% – {}. {}.",
        fmt_num(a.score),
        a.quality,
        a.recommendation
    ));
    out.summary.extend(a.notes);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constant_or_short_recording_cannot_get_a_good_quality_score() {
        for values in [vec![5.0; 256], vec![1.0, 2.0, 3.0], Vec::new()] {
            let sig = Signal {
                name: "Sensor".into(),
                unit: "V".into(),
                values,
                fs: 100.0,
                t0: 0.0,
                processing: None,
            };
            let quality = assess(&sig);
            let assessment = evaluate(&sig, &quality, 0.05);
            assert!(quality.snr_db.is_nan());
            assert_eq!(assessment.score, 0.0);
            assert!(!assessment.notes.is_empty());
        }
    }

    #[test]
    fn quality_gates_clipping_by_levels_and_reports_sinad() {
        let mut sig = Signal {
            name: "Quantized".into(),
            unit: "V".into(),
            values: (0..256).map(|i| f64::from(i % 2)).collect(),
            fs: 256.0,
            t0: 0.0,
            processing: None,
        };
        assert!(assess(&sig).clipping_percent.is_nan());
        sig.values = (0..256).map(|i| f64::from(i % 9)).collect();
        assert!(assess(&sig).clipping_percent > 0.0);
        assert!(quality_analysis(&sig).tables[0].rows[0][0].display().contains("SINAD"));
    }
}
