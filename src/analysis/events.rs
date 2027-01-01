//! Ereignisse im Zeitbereich: Schwellwertüberschreitungen, Nulldurchgänge,
//! Drehzahl aus Tachopulsen und Kennwerte einer Sprungantwort.

use anyhow::{Result, bail, ensure};

use crate::dsp::{self, special};
use crate::report::{AnalysisOutput, DataBlock, PlotSpec, Series, SeriesStyle, Table, Value, fmt_num};

use super::{Signal, time_series_plot};

/// Durchgänge durch `level` mit Hysterese. Rückgabe: gebrochene Indizes (linear
/// interpoliert), an denen das Signal `level` in steigender (`rising = true`) bzw.
/// fallender Richtung kreuzt. Ein neuer Durchgang zählt erst, nachdem das Signal
/// die Hysterese-Schwelle auf der Gegenseite erreicht hat (entprellt Rauschen).
pub fn crossings(x: &[f64], level: f64, hysteresis: f64, rising: bool) -> Vec<f64> {
    let h = hysteresis.abs();
    let s = if rising { 1.0 } else { -1.0 };
    // In „steigender“ Normalform arbeiten: y = s·(x − level)
    let mut armed = false;
    let mut out = Vec::new();
    for i in 0..x.len() {
        let y = s * (x[i] - level);
        if !y.is_finite() {
            armed = false;
            continue;
        }
        if y < 0.0 && y <= -h {
            armed = true;
        } else if armed && y >= 0.0 && i > 0 {
            let y0 = s * (x[i - 1] - level);
            let frac = if y0 < 0.0 && y > y0 { -y0 / (y - y0) } else { 0.0 };
            out.push((i - 1) as f64 + frac.clamp(0.0, 1.0));
            armed = false;
        }
    }
    out
}

pub fn rising_edges(x: &[f64], level: f64, hysteresis: f64) -> Vec<f64> {
    crossings(x, level, hysteresis, true)
}

/// Mittlere Frequenz aus steigenden Durchgängen durch den Mittelwert (ganze Perioden).
pub fn frequency_from_crossings(x: &[f64], fs: f64) -> Option<f64> {
    let m = dsp::mean(x);
    let r = dsp::rms(&dsp::detrend_constant(x));
    let e = rising_edges(x, m, 0.1 * r);
    if e.len() < 2 {
        return None;
    }
    let periods = (e.len() - 1) as f64;
    Some(periods * fs / (e[e.len() - 1] - e[0]))
}

#[derive(Clone, Debug)]
pub struct Event {
    pub start: f64,
    pub end: f64,
    pub peak: f64,
    pub peak_time: f64,
}

/// Bereiche, in denen das Signal über (`above`) bzw. unter einem Grenzwert liegt.
pub fn threshold_events(sig: &Signal, level: f64, above: bool, min_duration_s: f64) -> AnalysisOutput {
    let x = &sig.values;
    let s = if above { 1.0 } else { -1.0 };
    let mut events = Vec::new();
    let mut i = 0;
    while i < x.len() {
        if s * (x[i] - level) > 0.0 {
            let start = i;
            let mut pk = i;
            while i < x.len() && s * (x[i] - level) > 0.0 {
                if s * x[i] > s * x[pk] {
                    pk = i;
                }
                i += 1;
            }
            // Ein- und Austrittszeit linear interpolieren
            let t_in = if start > 0 {
                start as f64 - 1.0 + frac(x[start - 1], x[start], level)
            } else {
                0.0
            };
            let t_out = if i < x.len() {
                (i - 1) as f64 + frac(x[i - 1], x[i], level)
            } else {
                (x.len() - 1) as f64
            };
            let ev = Event {
                start: sig.t0 + t_in / sig.fs,
                end: sig.t0 + t_out / sig.fs,
                peak: x[pk],
                peak_time: sig.t0 + pk as f64 / sig.fs,
            };
            // Bei großem Zeitursprung verliert die Differenz der absoluten
            // Zeitstempel Stellen. Die Dauer direkt im Abtastraster ermitteln.
            let duration = (t_out - t_in) / sig.fs;
            if duration >= min_duration_s {
                events.push((ev, duration));
            }
        } else {
            i += 1;
        }
    }
    let u = sig.unit.as_str();
    let dir = if above { tr!("über", "above") } else { tr!("unter", "below") };
    let mut out = AnalysisOutput::new(
        tr!("Ereignisse", "Events"),
        tr_fmt!("Schwellwert-Ereignisse ({dir} {} {u})", "Threshold events ({dir} {} {u})", fmt_num(level)),
        sig.label(),
    );
    let total: f64 = events.iter().map(|(_, duration)| duration).sum();
    out.tables.push(Table::key_values(
        tr!("Übersicht", "Overview"),
        vec![
            (tr!("Grenzwert", "Threshold"), level.into(), u),
            (
                tr!("Richtung", "Direction"),
                Value::Text(tr_fmt!("Werte {dir} dem Grenzwert", "Values {dir} the threshold")),
                "",
            ),
            (tr!("Mindestdauer", "Minimum duration"), min_duration_s.into(), "s"),
            (tr!("Anzahl Ereignisse", "Number of events"), events.len().into(), ""),
            (tr!("Gesamtdauer", "Total duration"), total.into(), "s"),
            (
                tr!("Zeitanteil", "Time share"),
                (100.0 * total / sig.duration().max(f64::MIN_POSITIVE)).into(),
                "%",
            ),
            (
                tr!("Extremwert", "Extreme value"),
                events
                    .iter()
                    .map(|(e, _)| e.peak)
                    .fold(f64::NAN, |a, b| if a.is_nan() || s * b > s * a { b } else { a })
                    .into(),
                u,
            ),
        ],
    ));
    let mut t = Table::new(
        tr!("Ereignisliste", "Event list"),
        &[
            tr!("Nr.", "No."),
            tr!("Beginn [s]", "Start [s]"),
            tr!("Ende [s]", "End [s]"),
            tr!("Dauer [s]", "Duration [s]"),
            &tr_fmt!("Extremwert [{u}]", "Extreme value [{u}]"),
            tr!("Zeitpunkt Extremwert [s]", "Time of extreme [s]"),
        ],
    );
    for (k, (e, duration)) in events.iter().enumerate() {
        t.push(vec![
            (k + 1).into(),
            e.start.into(),
            e.end.into(),
            (*duration).into(),
            e.peak.into(),
            e.peak_time.into(),
        ]);
    }
    out.tables.push(t);
    out.summary.push(tr_fmt!(
        "{} Ereignisse {dir} {} {u}, zusammen {} s.",
        "{} events {dir} {} {u}, totaling {} s.",
        events.len(),
        fmt_num(level),
        fmt_num(total)
    ));
    let marks = Series::line(
        tr!("Extremwerte", "Extreme values"),
        events.iter().map(|(e, _)| e.peak_time).collect(),
        events.iter().map(|(e, _)| e.peak).collect(),
    )
    .with_style(SeriesStyle::Points);
    out.plots.push(
        PlotSpec::xy(
            tr_fmt!("Schwellwert-Ereignisse – {}", "Threshold events – {}", sig.name),
            tr!("Zeit [s]", "Time [s]"),
            sig.y_label(),
            vec![time_series_plot(sig, 4000), marks],
        )
        .with_hlines(vec![(level, tr!("Grenzwert", "Threshold").into())]),
    );
    out
}

fn frac(a: f64, b: f64, level: f64) -> f64 {
    if b != a { ((level - a) / (b - a)).clamp(0.0, 1.0) } else { 0.0 }
}

pub fn zero_crossings(sig: &Signal) -> AnalysisOutput {
    let x = &sig.values;
    let m = dsp::mean(x);
    let r = dsp::rms(&dsp::detrend_constant(x));
    let up = crossings(x, m, 0.05 * r, true);
    let down = crossings(x, m, 0.05 * r, false);
    let periods: Vec<f64> = up.windows(2).map(|w| (w[1] - w[0]) / sig.fs).collect();
    let mut out = AnalysisOutput::new(
        tr!("Ereignisse", "Events"),
        tr!("Nulldurchgänge (um den Mittelwert)", "Zero crossings (relative to the mean)"),
        sig.label(),
    );
    let f = if periods.is_empty() { f64::NAN } else { 1.0 / dsp::mean(&periods) };
    let (pmin, pmax) = if periods.is_empty() { (f64::NAN, f64::NAN) } else { dsp::min_max(&periods) };
    out.tables.push(Table::key_values(
        tr!("Nulldurchgänge", "Zero crossings"),
        vec![
            (tr!("Bezugsniveau (Mittelwert)", "Reference level (mean)"), m.into(), &sig.unit),
            (tr!("Steigende Durchgänge", "Rising crossings"), up.len().into(), ""),
            (tr!("Fallende Durchgänge", "Falling crossings"), down.len().into(), ""),
            (
                tr!("Durchgangsrate gesamt", "Overall crossing rate"),
                ((up.len() + down.len()) as f64 / sig.duration()).into(),
                "1/s",
            ),
            (tr!("Mittlere Frequenz", "Mean frequency"), f.into(), "Hz"),
            (tr!("Kürzeste Periode", "Shortest period"), pmin.into(), "s"),
            (tr!("Längste Periode", "Longest period"), pmax.into(), "s"),
        ],
    ));
    if periods.len() >= 2 {
        let t: Vec<f64> = up[1..].iter().map(|i| sig.t0 + i / sig.fs).collect();
        let fr: Vec<f64> = periods.iter().map(|p| 1.0 / p).collect();
        out.plots.push(PlotSpec::xy(
            tr_fmt!("Momentanfrequenz – {}", "Instantaneous frequency – {}", sig.name),
            tr!("Zeit [s]", "Time [s]"),
            tr!("Frequenz [Hz]", "Frequency [Hz]"),
            vec![Series::line("f(t)", t, fr)],
        ));
    }
    out
}

/// Drehzahl aus einem Tacho-/Impulskanal.
pub fn tacho_speed(sig: &Signal, pulses_per_rev: f64, level: Option<f64>) -> Result<(Vec<f64>, Vec<f64>, AnalysisOutput)> {
    ensure!(
        pulses_per_rev.is_finite() && pulses_per_rev > 0.0,
        tr!("Impulse pro Umdrehung müssen > 0 sein", "Pulses per revolution must be > 0")
    );
    let (lo, hi) = dsp::min_max(&sig.values);
    ensure!(
        hi > lo,
        tr_fmt!("Tachokanal '{}' ist konstant", "Tachometer channel '{}' is constant", sig.name)
    );
    let level = level.unwrap_or((lo + hi) / 2.0);
    let edges = rising_edges(&sig.values, level, 0.1 * (hi - lo));
    if edges.len() < 3 {
        bail!(tr_fmt!(
            "Im Kanal '{}' wurden nur {} Impulse gefunden – Schwelle prüfen",
            "Channel '{}' contains only {} detected pulses – check the threshold",
            sig.name,
            edges.len()
        ));
    }
    let t: Vec<f64> = edges.windows(2).map(|w| sig.t0 + (w[0] + w[1]) / 2.0 / sig.fs).collect();
    let rpm: Vec<f64> = edges.windows(2).map(|w| 60.0 * sig.fs / ((w[1] - w[0]) * pulses_per_rev)).collect();
    let (rmin, rmax) = dsp::min_max(&rpm);
    // Umdrehungen / Zeit: Ein Mittel über Impulse würde hohe Drehzahlen übergewichten.
    let revolutions = (edges.len() - 1) as f64 / pulses_per_rev;
    let mean_rpm = 60.0 * revolutions * sig.fs / (edges[edges.len() - 1] - edges[0]);
    let mut out = AnalysisOutput::new(
        tr!("Ereignisse", "Events"),
        tr!("Drehzahl aus Tachopulsen", "Rotational speed from tachometer pulses"),
        sig.label(),
    );
    out.tables.push(Table::key_values(
        tr!("Drehzahl", "Rotational speed"),
        vec![
            (tr!("Impulse pro Umdrehung", "Pulses per revolution"), pulses_per_rev.into(), ""),
            (tr!("Schaltschwelle", "Trigger threshold"), level.into(), &sig.unit),
            (tr!("Erkannte Impulse", "Detected pulses"), edges.len().into(), ""),
            (tr!("Umdrehungen gesamt", "Total revolutions"), revolutions.into(), ""),
            (
                tr!("Mittlere Drehzahl (Umdrehungen / Zeit)", "Mean rotational speed (revolutions / time)"),
                mean_rpm.into(),
                "1/min",
            ),
            (tr!("Minimale Drehzahl", "Minimum rotational speed"), rmin.into(), "1/min"),
            (tr!("Maximale Drehzahl", "Maximum rotational speed"), rmax.into(), "1/min"),
            (tr!("Mittlere Drehfrequenz", "Mean rotational frequency"), (mean_rpm / 60.0).into(), "Hz"),
        ],
    ));
    out.summary.push(tr_fmt!(
        "Drehzahl {} … {} 1/min (Mittel {} 1/min).",
        "Rotational speed {}–{} rpm (mean {} rpm).",
        fmt_num(rmin),
        fmt_num(rmax),
        fmt_num(mean_rpm)
    ));
    out.plots.push(PlotSpec::xy(
        tr_fmt!("Drehzahlverlauf – {}", "Rotational speed over time – {}", sig.name),
        tr!("Zeit [s]", "Time [s]"),
        tr!("Drehzahl [1/min]", "Rotational speed [rpm]"),
        vec![Series::line("n(t)", t.clone(), rpm.clone())],
    ));
    out.data.push(DataBlock {
        name: tr!("Drehzahl", "Rotational speed").into(),
        columns: vec![
            (tr!("Zeit [s]", "Time [s]").into(), t.clone()),
            (tr!("Drehzahl [1/min]", "Rotational speed [rpm]").into(), rpm.clone()),
        ],
        chart: true,
        log_y: false,
    });
    Ok((t, rpm, out))
}

#[derive(Clone, Debug)]
pub struct StepMetrics {
    pub initial: f64,
    pub final_value: f64,
    pub t10: f64,
    pub t50: f64,
    pub t90: f64,
    pub rise_time: f64,
    pub overshoot_percent: f64,
    pub peak: f64,
    pub peak_time: f64,
    pub settling_time: f64,
}

/// Ruhewert vor dem Sprung oder `None`, wenn die Aufnahme keinen ruhigen Vorlauf enthält.
///
/// Vom ersten 50-%-Durchgang geht die Suche rückwärts bis zum letzten Wert unter 5 % der
/// Sprunghöhe. Gemittelt wird nur die erste Hälfte davor, damit ein sanfter Anlauf
/// (Systeme höherer Ordnung) nicht einfließt.
fn pre_step_level(x: &[f64], final_value: f64) -> Option<f64> {
    let start = special::percentile_sorted(&special::sorted_copy(&x[..5]), 50.0);
    let rough = |v: f64| (v - start) / (final_value - start);
    // Kein Sprung oder 50 % nie erreicht: Das meldet die Auswertung mit dem Startwert selbst.
    let Some(half) = x.iter().position(|v| rough(*v) >= 0.5 && final_value != start) else {
        return Some(start);
    };
    let onset = x[..half].iter().rposition(|v| rough(*v) <= 0.05)? + 1;
    let quiet = &x[..onset / 2];
    if quiet.len() < 4 {
        return None;
    }
    // Driftet schon der „Vorlauf“ über sein Rauschen hinaus, lief der Sprung bereits.
    let (a, b) = quiet.split_at(quiet.len() / 2);
    let (ma, mb) = (dsp::mean(a), dsp::mean(b));
    let scatter = (a.iter().map(|v| (v - ma).powi(2)).chain(b.iter().map(|v| (v - mb).powi(2))).sum::<f64>() / quiet.len() as f64).sqrt();
    // Bei einem Trend beträgt der Abstand der Hälften rund das Dreifache ihrer Streuung, bei
    // Rauschen und Netzbrumm deutlich weniger.
    let limit = 0.001 * (final_value - start).abs() + 1.5 * scatter;
    ((mb - ma).abs() <= limit).then(|| dsp::mean(quiet))
}

/// Kennwerte einer Sprungantwort. Anfangswert = Mittel vor dem erkannten Sprung, Endwert
/// = Mittel der letzten 10 % (oder vorgegeben). Ohne Vorlauf ist die Sprunghöhe unbekannt;
/// dann sind alle davon abhängigen Kennwerte NaN. Einschwingzeit = Zeit ab dem
/// 10 %-Durchgang, nach der das Signal das Toleranzband (± `band_percent` der
/// Sprunghöhe um den Endwert) nicht mehr verlässt.
pub fn step_metrics(sig: &Signal, band_percent: f64, final_override: Option<f64>) -> Result<StepMetrics> {
    let x = &sig.values;
    let n = x.len();
    ensure!(
        n >= 20,
        tr!("Zu wenige Werte für eine Sprungantwort", "Too few samples for step-response analysis")
    );
    let final_value = final_override.unwrap_or_else(|| dsp::mean(&x[n - (n / 10).max(1)..]));
    ensure!(
        dsp::min_max(x).1 > dsp::min_max(x).0,
        tr!(
            "Kein Sprung erkennbar (Anfangs- = Endwert)",
            "No step detected (initial and final values are equal)"
        )
    );
    let Some(initial) = pre_step_level(x, final_value) else {
        let pk = (0..n).max_by(|&a, &b| (x[a] - x[0]).abs().total_cmp(&(x[b] - x[0]).abs())).unwrap_or(0);
        return Ok(StepMetrics {
            initial: f64::NAN,
            final_value,
            t10: f64::NAN,
            t50: f64::NAN,
            t90: f64::NAN,
            rise_time: f64::NAN,
            overshoot_percent: f64::NAN,
            peak: x[pk],
            peak_time: sig.t0 + pk as f64 / sig.fs,
            settling_time: f64::NAN,
        });
    };
    let h = final_value - initial;
    ensure!(
        h.abs() > 1e-12 * (initial.abs() + final_value.abs() + 1.0),
        tr!(
            "Kein Sprung erkennbar (Anfangs- = Endwert)",
            "No step detected (initial and final values are equal)"
        )
    );
    // normierte Antwort 0 → 1
    let y: Vec<f64> = x.iter().map(|v| (v - initial) / h).collect();
    let cross = |lvl: f64| -> Option<f64> {
        (1..n)
            .find(|&i| y[i - 1] < lvl && y[i] >= lvl)
            .map(|i| (i - 1) as f64 + frac(y[i - 1], y[i], lvl))
    };
    let (Some(i10), Some(i50), Some(i90)) = (cross(0.1), cross(0.5), cross(0.9)) else {
        bail!(tr!(
            "Sprungantwort erreicht 10/50/90 % der Sprunghöhe nicht",
            "The step response does not reach the 10/50/90% levels"
        ));
    };
    let start = i10.floor() as usize;
    let (pk, _) = y[start..]
        .iter()
        .enumerate()
        .fold((0usize, f64::MIN), |a, (i, v)| if *v > a.1 { (i, *v) } else { a });
    let pk = pk + start;
    let band = band_percent / 100.0;
    let last_out = (start..n).rev().find(|&i| (y[i] - 1.0).abs() > band);
    let settling = match last_out {
        Some(i) if i + 1 < n => (i + 1) as f64 - i10,
        Some(_) => f64::NAN, // verlässt das Band bis zum Ende
        None => 0.0,
    };
    let to_t = |i: f64| sig.t0 + i / sig.fs;
    Ok(StepMetrics {
        initial,
        final_value,
        t10: to_t(i10),
        t50: to_t(i50),
        t90: to_t(i90),
        rise_time: (i90 - i10) / sig.fs,
        overshoot_percent: (100.0 * (y[pk] - 1.0)).max(0.0),
        peak: x[pk],
        peak_time: to_t(pk as f64),
        settling_time: settling / sig.fs,
    })
}

pub fn step_response(sig: &Signal, band_percent: f64, final_override: Option<f64>) -> Result<AnalysisOutput> {
    let m = step_metrics(sig, band_percent, final_override)?;
    let u = sig.unit.as_str();
    let mut out = AnalysisOutput::new(tr!("Ereignisse", "Events"), tr!("Sprungantwort", "Step response"), sig.label());
    out.tables.push(Table::key_values(
        tr!("Kennwerte der Sprungantwort", "Step-response metrics"),
        vec![
            (tr!("Anfangswert", "Initial value"), m.initial.into(), u),
            (tr!("Endwert", "Final value"), m.final_value.into(), u),
            (tr!("Sprunghöhe", "Step amplitude"), (m.final_value - m.initial).into(), u),
            (tr!("Zeitpunkt 10 %", "Time at 10%"), m.t10.into(), "s"),
            (tr!("Totzeit bis 50 % (ab 10 %)", "Delay to 50% (from 10%)"), (m.t50 - m.t10).into(), "s"),
            (tr!("Anstiegszeit 10–90 %", "10–90% rise time"), m.rise_time.into(), "s"),
            (tr!("Überschwingen", "Overshoot"), m.overshoot_percent.into(), "%"),
            (tr!("Spitzenwert", "Peak value"), m.peak.into(), u),
            (tr!("Zeitpunkt Spitzenwert", "Time of peak"), m.peak_time.into(), "s"),
            (tr!("Toleranzband", "Tolerance band"), Value::Text(format!("± {} %", fmt_num(band_percent))), ""),
            (tr!("Einschwingzeit (ab 10 %)", "Settling time (from 10%)"), m.settling_time.into(), "s"),
        ],
    ));
    if m.initial.is_nan() {
        out.summary.push(
            tr!(
                "Achtung: Kein ruhiger Vorlauf vor dem Sprung erkannt – Anfangswert, Sprunghöhe, Anstiegszeit, Überschwingen und Einschwingzeit sind nicht bestimmbar. Bitte mit Vortrigger aufzeichnen.",
                "Warning: No steady pre-trigger section found before the step. Initial value, step amplitude, rise time, overshoot and settling time cannot be determined. Record with a pre-trigger."
            )
            .into(),
        );
    } else if m.settling_time.is_nan() {
        out.summary.push(
            tr!(
                "Das Signal bleibt bis zum Messende nicht im Toleranzband – Einschwingzeit nicht bestimmbar.",
                "The signal does not stay within the tolerance band through the end of the record, so the settling time cannot be determined."
            )
            .into(),
        );
    }
    out.summary.push(tr_fmt!(
        "Anstiegszeit {} s, Überschwingen {} %, Einschwingzeit {} s.",
        "Rise time {} s, overshoot {}%, settling time {} s.",
        fmt_num(m.rise_time),
        fmt_num(m.overshoot_percent),
        fmt_num(m.settling_time)
    ));
    let h = m.final_value - m.initial;
    let b = band_percent / 100.0 * h.abs();
    let mut hlines = vec![
        (m.final_value, tr!("Endwert", "Final value").into()),
        (m.final_value + b, String::new()),
        (m.final_value - b, String::new()),
        (m.initial + 0.1 * h, "10 %".into()),
        (m.initial + 0.9 * h, "90 %".into()),
    ];
    hlines.retain(|(level, _)| level.is_finite());
    let mut vlines: Vec<(f64, String)> = vec![(m.t10, "t10".into()), (m.t90, "t90".into())];
    vlines.retain(|(time, _)| time.is_finite());
    out.plots.push(
        PlotSpec::xy(
            tr_fmt!("Sprungantwort – {}", "Step response – {}", sig.name),
            tr!("Zeit [s]", "Time [s]"),
            sig.y_label(),
            vec![time_series_plot(sig, 4000)],
        )
        .with_hlines(hlines)
        .with_vlines(vlines),
    );
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    fn sig(values: Vec<f64>, fs: f64) -> Signal {
        Signal {
            name: "x".into(),
            unit: "V".into(),
            values,
            fs,
            t0: 0.0,
            processing: None,
        }
    }

    #[test]
    fn crossings_interpolated() {
        let x = [-1.0, 1.0, -1.0, 1.0];
        let e = rising_edges(&x, 0.0, 0.1);
        assert_eq!(e, vec![0.5, 2.5]);
    }

    #[test]
    fn crossings_reset_at_gaps_and_rearm_on_the_hysteresis_threshold() {
        let x = [-1.0, f64::NAN, 1.0, -0.5, 0.5];
        assert_eq!(rising_edges(&x, 0.0, 0.5), vec![3.5]);
    }

    #[test]
    fn minimum_duration_is_independent_of_time_origin() {
        let mut signal = sig(vec![0.0, 1.0, 0.0], 1000.0);
        signal.t0 = 1_700_000_000.0;
        let out = threshold_events(&signal, 0.5, true, 0.001);
        assert_eq!(out.tables[1].rows.len(), 1);
        assert_eq!(out.tables[1].rows[0][3], Value::Num(0.001));
        assert_eq!(out.tables[0].rows[4][1], Value::Num(0.001));
    }

    #[test]
    fn tacho_rpm() {
        // 2 Impulse/U, 25 Hz Pulsfolge → 12,5 U/s = 750 1/min
        let fs = 10_000.0;
        let x: Vec<f64> = (0..10_000)
            .map(|i| if (2.0 * PI * 25.0 * i as f64 / fs).sin() > 0.0 { 5.0 } else { 0.0 })
            .collect();
        let (_, rpm, _) = tacho_speed(&sig(x, fs), 2.0, None).unwrap();
        let m = dsp::mean(&rpm);
        assert!((m - 750.0).abs() < 1.0, "{m}");
    }

    #[test]
    fn first_order_step() {
        // PT1 mit τ = 0,1 s: Anstiegszeit 10–90 % = τ·ln 9 = 0,2197 s, kein Überschwingen
        let fs = 1000.0;
        let x: Vec<f64> = (0..3000)
            .map(|i| {
                let t = i as f64 / fs - 0.5;
                if t < 0.0 { 0.0 } else { 2.0 * (1.0 - (-t / 0.1).exp()) }
            })
            .collect();
        let m = step_metrics(&sig(x, fs), 2.0, Some(2.0)).unwrap();
        assert!((m.rise_time - 0.2197).abs() < 0.002, "{}", m.rise_time);
        assert!(m.overshoot_percent < 0.01);
        // 2 %-Band: t = τ·ln 50 = 0,391 s ab Sprung, 10 % bei τ·ln(1/0,9) = 0,0105 s
        assert!((m.settling_time - (0.391 - 0.0105)).abs() < 0.003, "{}", m.settling_time);
    }

    #[test]
    fn threshold_counts() {
        let fs = 100.0;
        let x: Vec<f64> = (0..400).map(|i| (2.0 * PI * 1.0 * i as f64 / fs).sin()).collect();
        let out = threshold_events(&sig(x, fs), 0.5, true, 0.0);
        assert_eq!(out.tables[1].rows.len(), 4);
    }
}
