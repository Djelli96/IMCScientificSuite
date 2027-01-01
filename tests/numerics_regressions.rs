//! Regression tests for numerical defects found in review. Expected values come from
//! closed-form results or, where noted, from SciPy 1.18.

use std::f64::consts::PI;

use scientific_suite::analysis::{Signal, calculator, correlation, electrical, events, frequency, norms, quality, timefreq, vibration};
use scientific_suite::data::{Channel, Dataset, Segment, XAxis, align_pair};
use scientific_suite::dsp::{self, filter::FilterKind, filter::FilterSpec, spectral, window::Window};
use scientific_suite::report::{AnalysisOutput, PlotSpec, Value};

fn signal(unit: &str, values: Vec<f64>, fs: f64) -> Signal {
    Signal {
        name: "s".into(),
        unit: unit.into(),
        values,
        fs,
        t0: 0.0,
        processing: None,
    }
}

fn channel(name: &str, values: Vec<f64>, x: XAxis) -> Channel {
    Channel {
        name: name.into(),
        unit: "V".into(),
        comment: String::new(),
        values,
        x,
        x_is_time: true,
        x_unit: "s".into(),
        source_x_unit: "s".into(),
        metadata: Default::default(),
    }
}

fn uniform(fs: f64) -> XAxis {
    XAxis::Uniform { dx: 1.0 / fs, x0: 0.0 }
}

fn sine(amplitude: f64, frequency: f64, fs: f64, n: usize) -> Vec<f64> {
    (0..n).map(|i| amplitude * (2.0 * PI * frequency * i as f64 / fs).sin()).collect()
}

fn number(out: &AnalysisOutput, label: &str) -> f64 {
    let row = out.tables.iter().flat_map(|t| &t.rows).find(|row| row[0].display().starts_with(label));
    match &row.unwrap_or_else(|| panic!("no row '{label}'"))[1] {
        Value::Num(v) => *v,
        other => panic!("'{label}' is not numeric: {other:?}"),
    }
}

fn close(actual: f64, expected: f64, tolerance: f64) {
    assert!((actual - expected).abs() <= tolerance, "{actual} instead of {expected} ± {tolerance}");
}

// --- filters ---------------------------------------------------------------

/// Chebyshev?, order, fs, f1, f2, output samples 0 / 5000 / 12345 / 19999 from
/// `scipy.signal.sosfiltfilt(butter|cheby1(..., 0.5 dB, output="sos"), x, padlen=3 * (2 * order + 1))`
type BandpassReference = (bool, usize, f64, f64, f64, [f64; 4]);
#[rustfmt::skip]
const BANDPASS: &[BandpassReference] = &[
    (false, 6, 50000.0, 1.0, 5000.0, [0.004107599512662818, 0.8422839743879434, 0.5092444329066521, 0.04576094265504124]),
    (false, 7, 50000.0, 1.0, 5000.0, [-0.352396624877732, 0.5638568478566907, 0.5942913917240727, -0.20095774549176776]),
    (false, 8, 50000.0, 1.0, 5000.0, [-0.5244221211922782, 0.31723686128382067, 0.6775561721523048, -0.6408336007037477]),
    (false, 9, 50000.0, 1.0, 5000.0, [-0.28244764323806854, 0.20834033994621848, 0.5978563760656062, -0.9033534510172551]),
    (false, 10, 50000.0, 1.0, 5000.0, [0.1880263128285362, 0.2889754001076481, 0.36343599124908765, -0.771351310566416]),
    (true, 6, 50000.0, 1.0, 5000.0, [-0.04432590128801975, 0.5776896832346361, 0.38044602055035137, 0.06262056661192]),
    (true, 7, 50000.0, 1.0, 5000.0, [-0.21062817849866367, 0.36423674287575075, 0.39228613415414415, -0.06088443482461518]),
    (true, 8, 50000.0, 1.0, 5000.0, [-0.08763580287201465, 0.2840815764348046, 0.21297099990088053, -0.32865618670552366]),
    (true, 9, 50000.0, 1.0, 5000.0, [0.3942447536234307, 0.3944328926276258, 0.02329876837506041, -0.7345066068299473]),
    (true, 10, 50000.0, 1.0, 5000.0, [0.8135483930289733, 0.6207010054168938, -0.28081839863936364, -0.7700875735884636]),
    (false, 6, 10000.0, 1.0, 1000.0, [0.5022136976836871, -0.514920633402117, 0.0820326906289012, -0.10251352911549316]),
    (false, 7, 10000.0, 1.0, 1000.0, [0.25623870489261097, -0.41869014054216896, 0.2530038607171682, -0.35110985116474863]),
    (false, 8, 10000.0, 1.0, 1000.0, [0.09898547157683954, -0.25484000765196824, 0.3619000623911275, -0.7572745052048464]),
    (false, 9, 10000.0, 1.0, 1000.0, [0.20403985637095395, -0.14429795164877035, 0.28165850087699285, -0.9847462195399345]),
    (false, 10, 10000.0, 1.0, 1000.0, [0.48684809073802254, -0.2026194803468408, 0.04133512733530158, -0.8623863538759394]),
    (false, 6, 50000.0, 20.0, 10000.0, [0.2647466464496006, -0.4865018652903406, 0.34265038045226637, -0.10174737672720256]),
    (false, 7, 50000.0, 20.0, 10000.0, [0.20571879946877078, -0.48862726786302835, 0.3434110721283396, -0.2274555020663831]),
    (false, 8, 50000.0, 20.0, 10000.0, [0.3523453196802757, -0.48647972074205326, 0.3580948889520305, 0.34007033497833516]),
    (false, 9, 50000.0, 20.0, 10000.0, [-0.21221455864467265, -0.5014599167509047, 0.36383932367360416, 0.21309584362316125]),
    (false, 10, 50000.0, 20.0, 10000.0, [-0.12023078218239139, -0.5008869812973836, 0.35153078020122325, 0.060974130355966716]),
];

#[test]
fn high_order_bandpass_is_stable_and_matches_scipy() {
    for &(chebyshev, order, fs, f1, f2, expected) in BANDPASS {
        let x: Vec<f64> = (0..20_000)
            .map(|i| {
                let t = i as f64 / fs;
                (2.0 * PI * (f1 * f2).sqrt() * t).sin() + 0.5 * (2.0 * PI * 0.3 * f2 * t).cos()
            })
            .collect();
        let spec = FilterSpec {
            kind: if chebyshev { FilterKind::ChebyBandpass } else { FilterKind::ButterBandpass },
            f1,
            f2,
            order,
            ..Default::default()
        };
        let y = spec.apply(&x, fs).unwrap();
        for (index, want) in [0, 5000, 12_345, 19_999].into_iter().zip(expected) {
            assert!(
                (y[index] - want).abs() < 1e-7,
                "order {order}, {f1}-{f2} Hz @ {fs}: y[{index}] = {}, SciPy {want}",
                y[index]
            );
        }
    }
}

#[test]
fn filter_description_states_zero_phase_attenuation_and_effective_order() {
    let text = FilterSpec::default().describe();
    assert!(text.contains("−6 dB") && text.contains('8'), "{text}");
    let text = FilterSpec {
        kind: FilterKind::ChebyLowpass,
        ..Default::default()
    }
    .describe();
    assert!(text.contains("−1 dB"), "{text}");
}

// --- electrical ------------------------------------------------------------

/// 325 V fundamental with 8 % h5, 5 % h11 and the rest h25, so that THD = 10 %.
fn drifting_mains(seconds: f64, fs: f64, frequency: impl Fn(f64) -> f64) -> Vec<f64> {
    let n = (seconds * fs) as usize;
    let mut phase = 0.0;
    (0..n)
        .map(|i| {
            phase += 2.0 * PI * frequency(i as f64 / n as f64) / fs;
            325.0 * (phase.sin() + 0.08 * (5.0 * phase).sin() + 0.05 * (11.0 * phase).sin() + 0.0011_f64.sqrt() * (25.0 * phase).sin())
        })
        .collect()
}

#[test]
fn harmonics_survive_mains_frequency_drift() {
    for fs in [6000.0, 10_000.0] {
        for (seconds, drift) in [(4.0, 0.05), (20.0, 0.02), (60.0, 0.05)] {
            let linear = drifting_mains(seconds, fs, |p| 50.0 + drift * (2.0 * p - 1.0));
            let wave = drifting_mains(seconds, fs, |p| 50.0 + drift * (2.0 * PI * p).sin());
            for x in [linear, wave] {
                let h = electrical::harmonic_analysis(&x, fs, None, 50).unwrap();
                close(h.thd_percent, 10.0, 0.1);
                close(h.amplitude[0], 325.0, 0.5);
                close(100.0 * h.amplitude[24] / h.amplitude[0], 100.0 * 0.0011_f64.sqrt(), 0.1);
                assert!(h.periods as f64 >= 50.0 * seconds - 2.0, "only {} cycles", h.periods);
            }
        }
    }
}

#[test]
fn harmonics_handle_fractional_cycles_hints_and_short_records() {
    // 1000 / 61.7 = 16.2 samples per cycle
    let x: Vec<f64> = (0..1000)
        .map(|i| {
            let w = 2.0 * PI * 61.7 * i as f64 / 1000.0;
            0.3 + w.sin() + 0.1 * (3.0 * w).sin() + 0.05 * (7.0 * w + 0.4).sin()
        })
        .collect();
    let h = electrical::harmonic_analysis(&x, 1000.0, None, 50).unwrap();
    close(h.thd_percent, 125.0_f64.sqrt(), 0.1);
    // The 5th harmonic dominates: only the hint identifies the 50 Hz fundamental.
    let x: Vec<f64> = sine(1.0, 50.02, 5000.0, 5000)
        .iter()
        .zip(sine(3.0, 250.1, 5000.0, 5000))
        .map(|(a, b)| a + b)
        .collect();
    let h = electrical::harmonic_analysis(&x, 5000.0, Some(50.0), 10).unwrap();
    close(h.f0, 50.02, 0.005);
    close(h.amplitude[0], 1.0, 0.01);
    close(h.amplitude[4], 3.0, 0.01);
    // Three cycles only
    let h = electrical::harmonic_analysis(&sine(2.0, 50.0, 5000.0, 300), 5000.0, None, 5).unwrap();
    assert_eq!(h.periods, 3);
    close(h.amplitude[0], 2.0, 0.01);
}

#[test]
fn power_covers_the_whole_recording_when_the_load_changes() {
    let fs = 10_000.0;
    let u = sine(325.27, 50.0, fs, 200_000);
    let i: Vec<f64> = sine(1.0, 50.0, fs, 200_000)
        .iter()
        .enumerate()
        .map(|(k, v)| if k < 50_000 { 0.1 * v } else { 14.142 * v })
        .collect();
    let out = electrical::power_analysis(&signal("V", u, fs), &signal("A", i, fs)).unwrap();
    close(number(&out, tr("Wirkleistung", "Active")), 1729.054, 0.5);
    close(number(&out, tr("Strom", "Current")), 8.66024, 0.002);
    close(number(&out, tr("Ausgewertete Dauer", "Evaluated duration")), 20.0, 0.001);
    close(number(&out, tr("Energie", "Energy")), 1729.054 * 20.0 / 3600.0, 0.01);
}

#[test]
fn power_of_dc_signals_is_defined_without_a_fundamental() {
    let fs = 10_000.0;
    let out = electrical::power_analysis(&signal("V", vec![48.0; 1000], fs), &signal("A", vec![2.0; 1000], fs)).unwrap();
    close(number(&out, tr("Wirkleistung", "Active")), 96.0, 1e-9);
    close(number(&out, tr("Scheinleistung", "Apparent")), 96.0, 1e-9);
    assert!(number(&out, tr("Grundschwingungs-Blind", "Fundamental reactive")).is_nan());
    assert!(number(&out, tr("Phasenwinkel", "Phase angle")).is_nan());
    // DC bus with 1 kHz ripple, load 1 A -> 20 A after 1 s of 10 s
    let u: Vec<f64> = sine(0.5, 1000.0, fs, 100_000).iter().map(|v| 48.0 + v).collect();
    let i: Vec<f64> = (0..100_000).map(|k| if k < 10_000 { 1.0 } else { 20.0 }).collect();
    let out = electrical::power_analysis(&signal("V", u, fs), &signal("A", i, fs)).unwrap();
    close(number(&out, tr("Wirkleistung", "Active")), 868.8, 0.01);
}

fn tr(german: &'static str, english: &'static str) -> &'static str {
    if scientific_suite::locale::Language::current() == scientific_suite::locale::Language::German {
        german
    } else {
        english
    }
}

// --- pairing channels ------------------------------------------------------

#[test]
fn different_sample_rates_do_not_alias_into_a_false_correlation() {
    // 95 Hz sampled at 100 S/s looks exactly like an inverted 5 Hz sine.
    let slow = channel("slow", sine(1.0, 5.0, 100.0, 1000), uniform(100.0));
    let fast = channel("fast", sine(-1.0, 95.0, 10_000.0, 100_000), uniform(10_000.0));
    for (a, b) in [(&slow, &fast), (&fast, &slow)] {
        let (va, vb, fs) = align_pair(a, b).unwrap();
        close(fs, 10_000.0, 1e-6);
        assert!(correlation::pearson(&va, &vb).abs() < 0.01);
    }
}

#[test]
fn calculator_low_passes_a_faster_channel_before_thinning_it_out() {
    let slow = channel("slow", vec![0.0; 1000], uniform(100.0));
    let mut fast = channel("fast", sine(1.0, 95.0, 10_000.0, 100_000), uniform(10_000.0));
    for (v, low) in fast.values.iter_mut().zip(sine(1.0, 5.0, 10_000.0, 100_000)) {
        *v += low;
    }
    let ds = Dataset {
        channels: vec![slow, fast],
        ..Default::default()
    };
    let out = calculator::compute(&ds, "slow + fast", "sum", "V").unwrap();
    for (i, v) in out.values.iter().enumerate().take(900).skip(100) {
        close(*v, (2.0 * PI * 5.0 * i as f64 / 100.0).sin(), 0.01);
    }
    assert!(out.comment.contains("40 Hz"), "{}", out.comment);
}

#[test]
fn pairing_refuses_acquisition_gaps_inside_the_common_span() {
    let time = |gap: f64| XAxis::Explicit((0..4000).map(|i| i as f64 / 1000.0 + if i >= 2000 { gap } else { 0.0 }).collect());
    let values = sine(1.0, 50.0, 1000.0, 4000);
    let segments = vec![
        Segment {
            start: 0,
            len: 2000,
            x0: 0.0,
            add_time: 0.0,
        },
        Segment {
            start: 2000,
            len: 2000,
            x0: 0.0,
            add_time: 12.0,
        },
    ];
    // undocumented 10 s jump, then a documented pause of only two samples
    for (gap, documented) in [(10.0, false), (10.0, true), (0.002, true)] {
        let mut a = channel("a", values.clone(), time(gap));
        let mut b = channel("b", values.clone(), time(gap));
        if documented {
            a.metadata.segments = segments.clone();
            b.metadata.segments = segments.clone();
        }
        let error = align_pair(&a, &b).unwrap_err().to_string();
        assert!(error.contains(tr("Aufnahmelücke", "acquisition gap")), "{error}");
    }
    // A gap outside the common time span does not matter.
    let a = channel("a", values.clone(), time(10.0));
    let b = channel("b", values[..1000].to_vec(), uniform(1000.0));
    assert_eq!(align_pair(&a, &b).unwrap().0.len(), 1000);
}

// --- spectra ---------------------------------------------------------------

#[test]
fn fractional_octaves_split_bins_at_the_band_edges() {
    let g = 10f64.powf(0.3);
    for df in [0.5, 1.5259] {
        let n = (20_000.0 / df) as usize;
        let psd = spectral::Psd {
            freq: (0..n).map(|k| k as f64 * df).collect(),
            psd: vec![1.0; n],
            nperseg: 2 * (n - 1),
        };
        for fraction in [1usize, 3, 12] {
            let bands = spectral::fractional_octave_bands(&psd, fraction, 1.0, 2000.0).unwrap();
            assert!(bands.len() > 8);
            for (fm, rms) in bands {
                let half = 0.5 / fraction as f64;
                let width = fm * (g.powf(half) - g.powf(-half));
                close(10.0 * (rms * rms / width).log10(), 0.0, 0.01);
            }
        }
    }
}

#[test]
fn band_power_resolves_low_bands_at_high_sample_rates() {
    for fs in [4000.0, 50_000.0, 100_000.0] {
        let out = frequency::band_power(&signal("V", sine(1.0, 5.0, fs, (10.0 * fs) as usize), fs), &[10.0, 100.0, 1000.0]);
        close(number(&out, "0–10 Hz"), 0.5_f64.sqrt(), 0.01);
        assert!(number(&out, "10–100 Hz") < 0.01);
    }
    // 0.1 s cannot resolve a 10 Hz wide band: say so instead of reporting 0.
    let out = frequency::band_power(&signal("V", sine(1.0, 200.0, 10_000.0, 1000), 10_000.0), &[10.0, 1000.0]);
    assert!(matches!(&out.tables[0].rows[0][1], Value::Text(_)));
    close(number(&out, "10–1000 Hz"), 0.5_f64.sqrt(), 0.01);
}

#[test]
fn stft_of_a_sine_shows_its_peak_amplitude() {
    let out = timefreq::stft(&signal("V", sine(10.0, 50.0, 1000.0, 2000), 1000.0), 100);
    let PlotSpec::Heatmap { z, .. } = &out.plots[0] else {
        panic!("expected a heatmap")
    };
    close(z.iter().flatten().copied().fold(0.0, f64::max), 10.0, 1e-9);
    // DC is not doubled
    let tf = spectral::stft(&vec![3.0; 1000], 1000.0, 100, 50);
    close(tf.values[0][10], 3.0, 1e-9);
}

#[test]
fn dominant_amplitude_does_not_depend_on_the_bin_position() {
    for window in Window::ALL {
        for frequency in [50.0, 50.1, 50.25, 50.5, 50.8] {
            let sp = frequency::spectrum(&sine(10.0, frequency, 10_000.0, 10_000), 10_000.0, window, 0);
            close(sp.dominant_amp, 10.0, 0.05);
            close(sp.dominant_freq, frequency, 0.02);
        }
    }
    // Harmonics are corrected the same way, so their ratio stays right.
    let x: Vec<f64> = sine(10.0, 50.5, 10_000.0, 10_000)
        .iter()
        .zip(sine(1.0, 101.0, 10_000.0, 10_000))
        .map(|(a, b)| a + b)
        .collect();
    let sp = frequency::spectrum(&x, 10_000.0, Window::Hann, 1);
    close(sp.harmonics[0].relative, 0.1, 0.001);
}

// --- events ----------------------------------------------------------------

/// Second-order response: 5 Hz, damping 0.3, overshoot exp(-pi*0.3/sqrt(1-0.09)) = 37.23 %.
fn second_order_step(at: f64, fs: f64, n: usize) -> Vec<f64> {
    let (w, d) = (2.0 * PI * 5.0, 0.3_f64);
    let root = (1.0 - d * d).sqrt();
    (0..n)
        .map(|i| {
            let t = i as f64 / fs - at;
            if t <= 0.0 {
                0.0
            } else {
                1.0 - (-d * w * t).exp() * ((w * root * t).cos() + d / root * (w * root * t).sin())
            }
        })
        .collect()
}

#[test]
fn step_response_does_not_depend_on_the_length_of_the_pre_trigger() {
    for at in [0.01, 0.02, 0.1, 0.5, 1.5] {
        for (offset, gain) in [(0.0, 1.0), (5.0, -3.0)] {
            let x = second_order_step(at, 1000.0, 3000).iter().map(|v| offset + gain * v).collect();
            let m = events::step_metrics(&signal("V", x, 1000.0), 2.0, None).unwrap();
            close(m.initial, offset, 1e-6);
            close(m.overshoot_percent, 37.23, 0.2);
            close(m.rise_time, 0.0421, 0.0005);
        }
    }
}

#[test]
fn step_response_tolerates_noise_and_hum_in_the_pre_trigger() {
    let hum = sine(0.03, 50.0, 1000.0, 3000);
    let x = second_order_step(0.5, 1000.0, 3000)
        .iter()
        .zip(hum)
        .enumerate()
        .map(|(i, (v, h))| v + h + 0.01 * ((i * 7919 % 101) as f64 / 50.0 - 1.0))
        .collect();
    let m = events::step_metrics(&signal("V", x, 1000.0), 2.0, None).unwrap();
    close(m.initial, 0.0, 0.005);
    close(m.overshoot_percent, 37.2, 5.0);
}

#[test]
fn step_response_without_pre_trigger_is_reported_as_undetermined() {
    for fs in [1000.0, 50_000.0] {
        let sig = signal("V", second_order_step(0.0, fs, (3.0 * fs) as usize), fs);
        let m = events::step_metrics(&sig, 2.0, None).unwrap();
        assert!(m.initial.is_nan() && m.overshoot_percent.is_nan() && m.rise_time.is_nan() && m.settling_time.is_nan());
        let out = events::step_response(&sig, 2.0, None).unwrap();
        assert!(out.summary[0].contains(tr("Vorlauf", "pre-trigger")), "{}", out.summary[0]);
    }
}

#[test]
fn mean_speed_of_a_run_up_is_revolutions_per_time() {
    let fs = 20_000.0;
    let mut revolutions = 0.0;
    let values: Vec<f64> = (0..200_000)
        .map(|i| {
            revolutions += (600.0 + 5400.0 * i as f64 / 200_000.0) / 60.0 / fs;
            if revolutions % 1.0 < 0.5 { 5.0 } else { 0.0 }
        })
        .collect();
    let (_, _, out) = events::tacho_speed(&signal("V", values.clone(), fs), 1.0, None).unwrap();
    let mean = number(&out, tr("Mittlere Drehzahl", "Mean rotational speed"));
    close(mean, 3300.0, 35.0);
    let source = vibration::SpeedSource::Tacho {
        values: &values,
        pulses_per_rev: 1.0,
        level: None,
    };
    let order = vibration::order_analysis(&signal("g", sine(1.0, 30.0, fs, 200_000), fs), source, 3.0).unwrap();
    close(mean, number(&order, tr("Mittlere Drehzahl", "Mean rotational speed")), 1e-6);
}

// --- assessments and calculator ---------------------------------------------

#[test]
fn din_en_60068_gives_no_verdict_for_other_quantities() {
    let out = norms::din_en_60068(&signal("bar", vec![2.0, -3.0, 4.0, 1.0], 100.0), Some(10.0));
    assert!(
        out.tables[0]
            .rows
            .iter()
            .all(|row| !matches!(row[1], Value::Bool(_)) && row[2].display() != "g")
    );
    assert!(out.summary.iter().all(|s| !s.contains(tr("Bestanden", "Pass"))));
    let out = norms::din_en_60068(&signal("g", vec![2.0, -3.0, 4.0, 1.0], 100.0), Some(10.0));
    assert!(out.tables[0].rows.iter().any(|row| row[1] == Value::Bool(true)));
}

#[test]
fn iso_10816_warns_when_the_sample_rate_cuts_the_band() {
    for (fs, warns) in [(500.0, true), (10_000.0, false)] {
        let out = norms::iso_10816(&signal("mm/s", sine(1.0, 50.0, fs, 10_000), fs), norms::MachineClass::Iso10816_1ClassI, 10.0).unwrap();
        assert_eq!(out.summary.iter().any(|s| s.contains(tr("Achtung", "Warning"))), warns);
    }
}

#[test]
fn quality_makes_no_claim_about_the_sensor() {
    let mut state = 1u64;
    let noise: Vec<f64> = (0..20_000)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state as f64 / u64::MAX as f64 - 0.5
        })
        .collect();
    for values in [noise, vec![1.0; 100]] {
        let out = quality::quality_analysis(&signal("g", values, 1000.0));
        let texts = out.tables.iter().flat_map(|t| &t.rows).flatten().map(Value::display).chain(out.summary.clone());
        for text in texts {
            for claim in [
                "Sensor geeignet",
                "Sensor nicht geeignet",
                "Sensor prüfen",
                "mangelhaft",
                "Sensor suitable",
                "Sensor unsuitable",
                "Check the sensor",
            ] {
                assert!(!text.contains(claim), "{text}");
            }
        }
    }
}

#[test]
fn calculator_keeps_missing_values_in_min_max_and_has_sign_zero() {
    let ds = Dataset {
        channels: vec![channel("a", vec![1.0, f64::NAN, 5.0, 0.0, -2.0], uniform(1.0))],
        ..Default::default()
    };
    for (formula, expected) in [
        ("min(a, 3)", [1.0, f64::NAN, 3.0, 0.0, -2.0]),
        ("max(3, a)", [3.0, f64::NAN, 5.0, 3.0, 3.0]),
        ("sign(a)", [1.0, f64::NAN, 1.0, 0.0, -1.0]),
    ] {
        let values = calculator::compute(&ds, formula, "y", "").unwrap().values;
        for (v, e) in values.iter().zip(expected) {
            assert!(*v == e || (v.is_nan() && e.is_nan()), "{formula}: {values:?}");
        }
    }
}

#[test]
fn high_order_low_pass_keeps_its_result() {
    // The pole/zero pairing change must not alter filters that were right before.
    let x = sine(1.0, 5.0, 1000.0, 2000);
    let spec = FilterSpec {
        f1: 50.0,
        order: 10,
        ..Default::default()
    };
    let y = spec.apply(&x, 1000.0).unwrap();
    close(dsp::rms(&y[500..1500]), 0.5_f64.sqrt(), 1e-9);
}
