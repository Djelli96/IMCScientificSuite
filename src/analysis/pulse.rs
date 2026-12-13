//! Measured pulse peaks: scan original samples before any plotting decimation.
use super::quantity::{Quantity, classify};
use crate::data::{Channel, XAxis};
use crate::dsp::decimate_minmax;
use crate::report::{AnalysisOutput, PlotSpec, Series, SeriesStyle, Table, fmt_num};
use anyhow::{Result, ensure};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PeakMode {
    #[default]
    Absolute,
    Positive,
    Negative,
}
#[derive(Clone, Copy, Debug)]
pub struct MeasuredPeak {
    pub index: usize,
    pub time: f64,
    pub value: f64,
}
#[derive(Clone, Copy, Debug)]
pub struct PulseOptions {
    pub range: Option<(f64, f64)>,
    pub mode: PeakMode,
    pub baseline: f64,
    pub fraction: f64,
}
impl Default for PulseOptions {
    fn default() -> Self {
        Self {
            range: None,
            mode: PeakMode::Absolute,
            baseline: 0.0,
            fraction: 0.5,
        }
    }
}
#[derive(Clone, Debug)]
pub struct PulseMetrics {
    pub peak: MeasuredPeak,
    pub left: Option<f64>,
    pub right: Option<f64>,
    pub width: Option<f64>,
    pub charge: Option<f64>,
    pub i2t: Option<f64>,
}

/// The winning sample is measured, including negative spikes and acquisition endpoints.
pub fn measured_peak(ch: &Channel, range: Option<(f64, f64)>, mode: PeakMode) -> Option<MeasuredPeak> {
    measured_peak_around(ch, range.map(|window| ch.x.snap_window(window)), mode, 0.0)
}

fn measured_peak_around(ch: &Channel, range: Option<(f64, f64)>, mode: PeakMode, baseline: f64) -> Option<MeasuredPeak> {
    if let Some((a, b)) = range
        && (!a.is_finite() || !b.is_finite() || a > b)
    {
        return None;
    }
    let score = |raw: f64| {
        let v = raw - baseline;
        match mode {
            PeakMode::Absolute => v.abs(),
            PeakMode::Positive => v,
            PeakMode::Negative => -v,
        }
    };
    let mut best: Option<MeasuredPeak> = None;
    for (index, &value) in ch.values.iter().enumerate() {
        let time = ch.x_at(index);
        if !time.is_finite() || !value.is_finite() || range.is_some_and(|(a, b)| time < a || time > b) {
            continue;
        }
        if best.is_none_or(|p| score(value) > score(p.value)) {
            best = Some(MeasuredPeak { index, time, value });
        }
    }
    best
}

fn same_segment(ch: &Channel, a: usize, b: usize) -> bool {
    ch.metadata.segments.is_empty() || ch.metadata.segments.iter().any(|s| a >= s.start && b < s.start.saturating_add(s.len))
}

pub fn measure(ch: &Channel, options: PulseOptions) -> Result<PulseMetrics> {
    if let XAxis::Explicit(x) = &ch.x {
        ensure!(x.len() == ch.len(), tr!("X- und Y-Werte sind unterschiedlich lang", "X/Y lengths differ"));
    }
    ensure!(
        ch.x_is_time,
        "{}",
        tr!("Die Impulsauswertung benötigt eine Zeitachse", "Pulse analysis requires a time axis")
    );
    ensure!(
        options.baseline.is_finite() && options.fraction.is_finite() && options.fraction > 0.0 && options.fraction < 1.0,
        tr!("Ungültiger Grundwert oder Anteil für die Impulsbreite", "Invalid baseline or pulse fraction")
    );
    let range = options.range.map(|window| ch.x.snap_window(window));
    let peak = measured_peak_around(ch, range, options.mode, options.baseline)
        .ok_or_else(|| anyhow::anyhow!(tr!("Keine gültigen Messwerte im gewählten Bereich", "No valid samples in the selected range")))?;
    let excursion = peak.value - options.baseline;
    match options.mode {
        PeakMode::Positive => ensure!(
            excursion > 0.0,
            tr!("Kein positiver Impuls über dem Grundwert", "No positive pulse above the baseline")
        ),
        PeakMode::Negative => ensure!(
            excursion < 0.0,
            tr!("Kein negativer Impuls unter dem Grundwert", "No negative pulse below the baseline")
        ),
        PeakMode::Absolute => ensure!(
            excursion != 0.0,
            tr!("Kein Impuls gegenüber dem Grundwert", "No pulse relative to the baseline")
        ),
    }
    let direction = excursion.signum();
    let level = excursion.abs() * options.fraction;
    let signed = |v: f64| (v - options.baseline) * direction;
    let in_range = |t: f64| t.is_finite() && range.is_none_or(|(a, b)| t >= a && t <= b);
    // Keep durations local. Subtracting absolute crossing timestamps at a
    // large time origin can change the verdict of an inclusive width limit.
    let interval = |a: usize, b: usize| match ch.x {
        XAxis::Uniform { dx, .. } => (b - a) as f64 * dx,
        XAxis::Explicit(_) => ch.x_at(b) - ch.x_at(a),
    };
    let mut left_span = None;
    let mut right_span = None;
    let mut lo = peak.index;
    while lo > 0 {
        let (a, b) = (lo - 1, lo);
        let (ta, tb) = (ch.x_at(a), ch.x_at(b));
        if !same_segment(ch, a, b) || !in_range(ta) || tb <= ta || !ch.values[a].is_finite() {
            break;
        }
        if signed(ch.values[a]) <= level {
            let (va, vb) = (signed(ch.values[a]), signed(ch.values[b]));
            left_span = Some((vb - level) / (vb - va) * interval(a, b));
            break;
        }
        lo -= 1;
    }
    let mut hi = peak.index;
    while hi + 1 < ch.len() {
        let (a, b) = (hi, hi + 1);
        let (ta, tb) = (ch.x_at(a), ch.x_at(b));
        if !same_segment(ch, a, b) || !in_range(tb) || tb <= ta || !ch.values[b].is_finite() {
            break;
        }
        if signed(ch.values[b]) <= level {
            let (va, vb) = (signed(ch.values[a]), signed(ch.values[b]));
            right_span = Some((va - level) / (va - vb) * interval(a, b));
            break;
        }
        hi += 1;
    }
    let left = left_span.map(|dt| ch.x_at(lo) - dt);
    let right = right_span.map(|dt| ch.x_at(hi) + dt);
    let width = left_span.zip(right_span).map(|(a, b)| interval(lo, hi) + (a + b));
    let (quantity, factor, _) = classify(&ch.unit);
    let mut charge = None;
    let mut i2t = None;
    if let Some((a, b)) = left_span.zip(right_span)
        && quantity == Quantity::Current
    {
        let edge = direction * level * factor;
        let current = |k: usize| (ch.values[k] - options.baseline) * factor;
        let mut q = 0.0;
        let mut energy = 0.0;
        let mut integrate = |dt: f64, i0: f64, i1: f64| {
            q += dt * (i0 + i1) / 2.0;
            // Exact integral of the square of a linearly interpolated current.
            energy += dt * (i0 * i0 + i0 * i1 + i1 * i1) / 3.0;
        };
        integrate(a, edge, current(lo));
        for k in lo..hi {
            integrate(interval(k, k + 1), current(k), current(k + 1));
        }
        integrate(b, current(hi), edge);
        charge = Some(q);
        i2t = Some(energy);
    }
    Ok(PulseMetrics {
        peak,
        left,
        right,
        width,
        charge,
        i2t,
    })
}

pub fn time_label(t: f64) -> String {
    let s = format!("{t:.12}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

pub fn analysis(ch: &Channel, options: PulseOptions) -> Result<AnalysisOutput> {
    let m = measure(ch, options)?;
    let p = m.peak;
    let name = tr_fmt!("Peak: {} {} bei {} s", "Peak: {} {} at {} s", fmt_num(p.value), ch.unit, time_label(p.time));
    let xs = ch.x_values();
    let range = options.range.map(|window| ch.x.snap_window(window));
    let selected: Vec<_> = (0..ch.len()).filter(|&i| range.is_none_or(|(a, b)| xs[i] >= a && xs[i] <= b)).collect();
    let x: Vec<_> = selected.iter().map(|&i| xs[i]).collect();
    let y: Vec<_> = selected.iter().map(|&i| ch.values[i]).collect();
    let (x, y) = decimate_minmax(&x, &y, 6000);
    let mut out = AnalysisOutput::new(
        tr!("Elektrische Größen", "Electrical measurements"),
        tr!("Stromstoß / Impuls", "Current pulse / transient"),
        ch.label(),
    );
    let mut rows = vec![
        (tr!("Gemessener Spitzenwert", "Measured peak"), p.value.into(), ch.unit.as_str()),
        (tr!("Zeitpunkt", "Time"), time_label(p.time).into(), "s"),
        (tr!("Sample-Index (ab 0)", "Sample index (from 0)"), p.index.into(), ""),
        (tr!("Grundwert", "Baseline"), options.baseline.into(), ch.unit.as_str()),
        (tr!("Breitenmessung bei", "Width measured at"), (options.fraction * 100.0).into(), "%"),
        (tr!("Pulsbreite", "Pulse width"), m.width.unwrap_or(f64::NAN).into(), "s"),
    ];
    if let Some(q) = m.charge {
        rows.push((
            tr!("Ladung im Breitenintervall (grundwertbereinigt)", "Charge in width interval (baseline removed)"),
            q.into(),
            "C",
        ));
    }
    if let Some(v) = m.i2t {
        rows.push((
            tr!("I²t im Breitenintervall (grundwertbereinigt)", "I²t in width interval (baseline removed)"),
            v.into(),
            "A²s",
        ));
    }
    out.tables.push(Table::key_values(tr!("Impulskennwerte", "Pulse metrics"), rows));
    let mut markers = vec![(p.time, tr!("Peak", "Peak").into())];
    if let Some(t) = m.left {
        markers.push((t, tr!("Pulsbeginn", "Pulse start").into()));
    }
    if let Some(t) = m.right {
        markers.push((t, tr!("Pulsende", "Pulse end").into()));
    }
    out.plots.push(
        PlotSpec::xy(
            tr_fmt!("Stromstoß – {}", "Current pulse – {}", ch.name),
            tr!("Zeit [s]", "Time [s]"),
            ch.label(),
            vec![
                Series::line(ch.label(), x, y),
                Series::line(name.clone(), vec![p.time], vec![p.value]).with_style(SeriesStyle::Points),
            ],
        )
        .with_vlines(markers),
    );
    out.summary.push(name);
    out.summary.push(tr!("Spitzenwert aus Originalsamples. Flankenzeiten linear zwischen Samples interpoliert; zwischen Abtastpunkten liegende Spitzen können nicht rekonstruiert werden.", "Peak from original samples. Edge times use linear interpolation; peaks between samples cannot be reconstructed.").into());
    if m.width.is_none() {
        out.summary.push(
            tr!(
                "Impuls am Auswahl-/Segmentrand oder an einer Messlücke abgeschnitten: keine vollständige Pulsbreite bestimmbar.",
                "Pulse is clipped by a selection/segment boundary or data gap: full width unavailable."
            )
            .into(),
        );
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pulse_validation_is_localized() {
        let input = channel(vec![0.0, 2.0, 0.0]);
        let error = measure(
            &input,
            PulseOptions {
                fraction: 1.0,
                ..Default::default()
            },
        )
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            tr!("Ungültiger Grundwert oder Anteil für die Impulsbreite", "Invalid baseline or pulse fraction")
        );
    }
    fn channel(values: Vec<f64>) -> Channel {
        Channel {
            name: "I".into(),
            unit: "A".into(),
            comment: String::new(),
            values,
            x: XAxis::Uniform { dx: 1e-6, x0: 2.0 },
            x_is_time: true,
            x_unit: "s".into(),
            source_x_unit: "s".into(),
            metadata: Default::default(),
        }
    }
    #[test]
    fn one_sample_positive_and_negative_pulses_survive_large_acquisition() {
        for value in [125.0, -200.0] {
            let mut ch = channel(vec![0.0; 100_000]);
            ch.values[50_003] = value;
            let m = measure(&ch, PulseOptions::default()).unwrap();
            assert_eq!(m.peak.index, 50_003);
            assert_eq!(m.peak.value, value);
            assert!((m.width.unwrap() - 1e-6).abs() < 1e-12);
            let out = analysis(&ch, PulseOptions::default()).unwrap();
            if let PlotSpec::Xy { series, .. } = &out.plots[0] {
                assert_eq!(series[1].y, vec![value]);
            } else {
                panic!()
            }
        }
    }
    #[test]
    fn decimal_window_includes_the_same_samples_for_peak_flanks_and_plot() {
        let mut ch = channel(vec![0.0, 0.0, 10.0, 0.0, 40.0]);
        ch.x = XAxis::Uniform { dx: 0.1, x0: 0.0 };
        let options = PulseOptions {
            range: Some((0.1, 0.3)),
            ..Default::default()
        };
        assert_eq!(measured_peak(&ch, Some((0.3, 0.3)), PeakMode::Absolute).unwrap().index, 3);
        let pulse = measure(&ch, options).unwrap();
        assert_eq!(pulse.peak.index, 2);
        assert!((pulse.width.unwrap() - 0.1).abs() < 1e-14);
        let out = analysis(&ch, options).unwrap();
        let PlotSpec::Xy { series, .. } = &out.plots[0] else { panic!() };
        assert_eq!(series[0].y, [0.0, 10.0, 0.0]);
    }

    #[test]
    fn baseline_offset_dip_is_detected_by_excursion() {
        let ch = channel(vec![100.0, 90.0, 100.0]);
        let m = measure(
            &ch,
            PulseOptions {
                baseline: 100.0,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(m.peak.index, 1);
        assert_eq!(m.peak.value, 90.0);
        assert!(m.width.is_some());
    }
    #[test]
    fn original_irregular_times_and_selection_are_used() {
        let mut ch = channel(vec![0.0, 10.0, 0.0, -30.0, 0.0]);
        ch.x = XAxis::Explicit(vec![0.0, 0.1, 0.3, 1.0, 2.0]);
        let m = measure(
            &ch,
            PulseOptions {
                range: Some((0.0, 0.3)),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(m.peak.index, 1);
        assert!((m.width.unwrap() - 0.15).abs() < 1e-12);
    }

    #[test]
    fn pulse_rejects_excursion_of_the_wrong_polarity() {
        let dip = channel(vec![5.0, 3.0, 4.0]);
        let options = PulseOptions {
            baseline: 6.0,
            mode: PeakMode::Positive,
            ..Default::default()
        };
        assert!(measure(&dip, options).unwrap_err().to_string().contains(tr!("positiver", "positive")));
        let peak = channel(vec![7.0, 9.0, 8.0]);
        let options = PulseOptions {
            mode: PeakMode::Negative,
            ..options
        };
        assert!(measure(&peak, options).unwrap_err().to_string().contains(tr!("negativer", "negative")));
    }
    #[test]
    fn missing_flank_and_endpoint_are_reported_as_clipped() {
        let ch = channel(vec![10.0, 0.0, 0.0]);
        let m = measure(&ch, PulseOptions::default()).unwrap();
        assert_eq!(m.peak.index, 0);
        assert!(m.width.is_none());
        let ch = channel(vec![f64::NAN, -10.0, 0.0]);
        assert!(measure(&ch, PulseOptions::default()).unwrap().width.is_none());
    }
    #[test]
    fn pulse_width_and_integrals_are_independent_of_uniform_time_origin() {
        let mut ch = channel(vec![0.0, 1.0, 0.0]);
        for x0 in [0.0, 1_700_000_000.0] {
            ch.x = XAxis::Uniform { dx: 0.001, x0 };
            let m = measure(&ch, PulseOptions::default()).unwrap();
            assert_eq!(m.width, Some(0.001));
            assert_eq!(m.charge, Some(0.00075));
            assert!((m.i2t.unwrap() - 0.001 * 7.0 / 12.0).abs() < 1e-18);
        }
    }

    #[test]
    fn ma_converted_to_amps_and_squared_integral_is_exact_for_triangle() {
        let mut ch = channel(vec![0.0, 1000.0, 0.0]);
        ch.unit = "mA".into();
        ch.x = XAxis::Uniform { dx: 1.0, x0: 0.0 };
        let m = measure(&ch, PulseOptions::default()).unwrap();
        assert!((m.charge.unwrap() - 0.75).abs() < 1e-12);
        assert!((m.i2t.unwrap() - 7.0 / 12.0).abs() < 1e-12);
    }
    #[test]
    fn segment_boundary_is_not_interpolated() {
        let mut ch = channel(vec![0.0, 10.0, 0.0]);
        ch.metadata.segments = vec![
            crate::data::Segment {
                start: 0,
                len: 2,
                x0: 2.0,
                add_time: 0.0,
            },
            crate::data::Segment {
                start: 2,
                len: 1,
                x0: 3.0,
                add_time: 0.0,
            },
        ];
        assert!(measure(&ch, PulseOptions::default()).unwrap().width.is_none());
    }
}
