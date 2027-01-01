//! Frequenzbereich: FFT mit Oberwellen, PSD (Welch), Bandleistungen, Terzspektrum.

use anyhow::{Result, ensure};

use crate::dsp::{self, fft::amplitude_spectrum, spectral, window::Window};
use crate::report::{AnalysisOutput, DataBlock, PlotSpec, Series, SeriesStyle, Table, Value, fmt_num};

use super::Signal;

#[derive(Clone, Debug, Default)]
pub struct Spectrum {
    pub freq: Vec<f64>,
    pub amp: Vec<f64>,
    pub phase: Vec<f64>,
    pub dominant_freq: f64,
    pub dominant_amp: f64,
    pub harmonics: Vec<Harmonic>,
    pub df: f64,
}

#[derive(Clone, Debug)]
pub struct Harmonic {
    pub order: usize,
    pub expected: f64,
    pub measured: f64,
    pub amplitude: f64,
    pub relative: f64,
}

/// Amplitudenspektrum mit Fensterkorrektur (Amplitudentreue für Sinusanteile).
pub fn spectrum(x: &[f64], fs: f64, window: Window, n_harmonics: usize) -> Spectrum {
    let n = x.len();
    if n < 4 {
        return Spectrum::default();
    }
    let xd = dsp::detrend_constant(x);
    let w = window.coefficients(n);
    let gain = w.iter().sum::<f64>() / n as f64; // kohärente Verstärkung
    let xw: Vec<f64> = xd.iter().zip(&w).map(|(a, b)| a * b).collect();
    let (freq, mut amp, phase) = amplitude_spectrum(&xw, fs);
    amp.iter_mut().for_each(|a| *a /= gain);
    let k = if amp.len() > 1 {
        (1..amp.len()).max_by(|&a, &b| amp[a].total_cmp(&amp[b])).unwrap()
    } else {
        0
    };
    // Frequenz und Amplitude liegen meist zwischen zwei Linien: über die Nachbarlinien
    // und das bekannte Fensterspektrum verfeinern.
    let df = fs / n as f64;
    let (offset, dominant_amp) = refine_peak(&amp, k, window);
    let f0 = if amp[k] > 0.0 { (k as f64 + offset) * df } else { f64::NAN };
    let mut harmonics = harmonics(&freq, &amp, f0, n_harmonics, 0.03, df);
    for h in &mut harmonics {
        h.amplitude = refine_peak(&amp, (h.measured / df).round() as usize, window).1;
        h.relative = h.amplitude / dominant_amp;
    }
    Spectrum {
        dominant_freq: f0,
        dominant_amp,
        harmonics,
        freq,
        amp,
        phase,
        df,
    }
}

/// Versatz in Linien und Amplitude. Ohne lokales Maximum (Rand, Flanke) unverändert.
fn refine_peak(a: &[f64], k: usize, window: Window) -> (f64, f64) {
    if k < 2 || k + 2 >= a.len() || a[k] < a[k - 1] || a[k] < a[k + 1] {
        return (0.0, a.get(k).copied().unwrap_or(f64::NAN));
    }
    window.refine_line(a[k - 1], a[k], a[k + 1])
}

pub fn harmonics(freq: &[f64], amp: &[f64], f0: f64, n: usize, tol: f64, df: f64) -> Vec<Harmonic> {
    let mut out = Vec::new();
    if n == 0 || !f0.is_finite() || f0 <= 0.0 || !df.is_finite() || df <= 0.0 || amp.len() < 2 || amp.len() != freq.len() {
        return out;
    }
    // Bei explizit vorgegebener Grundfrequenz kann eine Oberwelle stärker sein.
    let right = freq.partition_point(|&f| f < f0).clamp(1, freq.len() - 1);
    let fundamental = if right > 1 && (freq[right - 1] - f0).abs() < (freq[right] - f0).abs() {
        right - 1
    } else {
        right
    };
    let a0 = amp[fundamental];
    if !a0.is_finite() || a0 <= 0.0 {
        return out;
    }
    let highest = freq[freq.len() - 1];
    for order in 2..=n.saturating_add(1) {
        let target = f0 * order as f64;
        if target > highest + highest.abs() * 4.0 * f64::EPSILON {
            break;
        }
        // Keine Spektrallinie zweimal zählen, auch bei wenigen Perioden
        // im Fenster oder bei überlappenden Toleranzbändern hoher Ordnungen.
        let win = (target * tol).max(2.0 * df).min(f0 / 2.0);
        let start = freq.partition_point(|&f| f < target - win);
        let end = freq.partition_point(|&f| f <= target + win);
        let best = (start..end)
            .filter(|&i| i != fundamental && (freq[i] - target).abs() < f0 / 2.0)
            .max_by(|&a, &b| amp[a].total_cmp(&amp[b]));
        if let Some(i) = best {
            out.push(Harmonic {
                order,
                expected: target,
                measured: freq[i],
                amplitude: amp[i],
                relative: amp[i] / a0,
            });
        }
    }
    out
}

pub fn fft_analysis(sig: &Signal, window: Window, n_harmonics: usize) -> Result<AnalysisOutput> {
    ensure!(
        sig.values.len() >= 4,
        tr!("Für die FFT sind mindestens vier Werte erforderlich", "The FFT requires at least four samples")
    );
    let sp = spectrum(&sig.values, sig.fs, window, n_harmonics);
    let mut out = AnalysisOutput::new(tr!("Frequenzbereich", "Frequency domain"), tr!("FFT-Spektrum", "FFT spectrum"), sig.label());
    let u = sig.unit.as_str();
    out.tables.push(Table::key_values(
        tr!("Spektrum", "Spectrum"),
        vec![
            (tr!("Fenster", "Window"), Value::Text(window.name().into()), ""),
            (tr!("Frequenzauflösung Δf", "Frequency resolution Δf"), sp.df.into(), "Hz"),
            (tr!("Dominante Frequenz", "Dominant frequency"), sp.dominant_freq.into(), "Hz"),
            (tr!("Amplitude (Spitze)", "Peak amplitude"), sp.dominant_amp.into(), u),
            (tr!("Nyquist-Frequenz", "Nyquist frequency"), (sig.fs / 2.0).into(), "Hz"),
        ],
    ));
    let mut h = Table::new(
        tr!("Oberwellen", "Harmonics"),
        &[
            tr!("Ordnung", "Order"),
            tr!("Soll [Hz]", "Expected [Hz]"),
            tr!("Gemessen [Hz]", "Measured [Hz]"),
            "Amplitude",
            tr!("Relativ zur Grundwelle [%]", "Relative to fundamental [%]"),
        ],
    );
    for hm in &sp.harmonics {
        h.push(vec![
            Value::Int(hm.order as i64),
            hm.expected.into(),
            hm.measured.into(),
            hm.amplitude.into(),
            (hm.relative * 100.0).into(),
        ]);
    }
    out.tables.push(h);
    let thd = if sp.dominant_amp > 0.0 {
        sp.harmonics.iter().map(|h| h.amplitude.powi(2)).sum::<f64>().sqrt() / sp.dominant_amp * 100.0
    } else {
        f64::NAN
    };
    out.summary.push(tr_fmt!(
        "Dominante Frequenz {} Hz mit Amplitude {} {u}; Klirrfaktor (THD, {} Oberwellen) {} %.",
        "Dominant frequency {} Hz with amplitude {} {u}; total harmonic distortion (THD, {} harmonics) {}%.",
        fmt_num(sp.dominant_freq),
        fmt_num(sp.dominant_amp),
        sp.harmonics.len(),
        fmt_num(thd)
    ));
    let (fx, fy) = dsp::decimate_minmax(&sp.freq, &sp.amp, 5000);
    let vlines = sp.harmonics.iter().map(|h| (h.measured, format!("{}.", h.order))).collect();
    out.plots.push(
        PlotSpec::xy(
            tr_fmt!("Amplitudenspektrum – {}", "Amplitude spectrum – {}", sig.name),
            tr!("Frequenz [Hz]", "Frequency [Hz]"),
            format!("Amplitude [{}]", sig.unit_or("–")),
            vec![Series::line("Amplitude", fx, fy)],
        )
        .with_vlines(vlines),
    );
    out.data.push(DataBlock {
        name: format!("FFT {}", sig.name),
        columns: vec![
            (tr!("Frequenz [Hz]", "Frequency [Hz]").into(), sp.freq.clone()),
            (format!("Amplitude [{}]", sig.unit_or("–")), sp.amp.clone()),
        ],
        chart: true,
        log_y: false,
    });
    Ok(out)
}

pub fn psd_analysis(sig: &Signal, nperseg: usize, window: Window) -> AnalysisOutput {
    psd_analysis_with_overlap(sig, nperseg, window, 50.0)
}

pub fn psd_analysis_with_overlap(sig: &Signal, nperseg: usize, window: Window, overlap_pct: f64) -> AnalysisOutput {
    let nperseg = spectral::segment_length(sig.values.len(), nperseg);
    let noverlap = ((nperseg as f64 * overlap_pct / 100.0) as usize).min(nperseg - 1);
    let p = spectral::welch_with_overlap(&sig.values, sig.fs, nperseg, window, noverlap);
    let mut out = AnalysisOutput::new(
        tr!("Frequenzbereich", "Frequency domain"),
        tr!("Leistungsdichtespektrum (Welch)", "Power spectral density (Welch)"),
        sig.label(),
    );
    if p.nperseg == 0 {
        out.summary
            .push(tr!("Für die PSD sind mindestens vier Werte erforderlich", "The PSD requires at least four samples").into());
        return out;
    }
    let df = p.freq[1] - p.freq[0];
    let total: f64 = p.psd.iter().sum::<f64>() * df;
    let u = sig.unit_or("–");
    out.tables.push(Table::key_values(
        "PSD",
        vec![
            (tr!("Segmentlänge", "Segment length"), p.nperseg.into(), tr!("Werte", "Samples")),
            (tr!("Überlappung", "Overlap"), (100.0 * noverlap as f64 / nperseg as f64).into(), "%"),
            (
                tr!("Segmente", "Segments"),
                (1 + (sig.values.len() - nperseg) / (nperseg - noverlap)).into(),
                "",
            ),
            (tr!("Frequenzauflösung Δf", "Frequency resolution Δf"), df.into(), "Hz"),
            (
                tr!("Gesamt-RMS aus PSD (ohne DC)", "Total RMS from PSD (excluding DC)"),
                total.sqrt().into(),
                u.as_str(),
            ),
        ],
    ));
    let unit = format!("{u}²/Hz");
    let pos: Vec<(f64, f64)> = p.freq.iter().zip(&p.psd).filter(|(_, v)| **v > 0.0).map(|(f, v)| (*f, *v)).collect();
    out.plots.push(
        PlotSpec::xy(
            format!("PSD – {}", sig.name),
            tr!("Frequenz [Hz]", "Frequency [Hz]"),
            format!("PSD [{unit}]"),
            vec![Series::line("PSD", pos.iter().map(|p| p.0).collect(), pos.iter().map(|p| p.1).collect())],
        )
        .log_y(),
    );
    out.data.push(DataBlock {
        name: format!("PSD {}", sig.name),
        columns: vec![
            (tr!("Frequenz [Hz]", "Frequency [Hz]").into(), p.freq.clone()),
            (format!("PSD [{unit}]"), p.psd.clone()),
        ],
        chart: true,
        log_y: true,
    });
    out
}

/// Bandleistungen. Die alte Version summierte Amplituden (physikalisch bedeutungslos);
/// hier wird die Leistung je Band aus der PSD integriert und als RMS und Anteil
/// angegeben. Bandgrenzen frei wählbar.
pub fn band_power(sig: &Signal, edges: &[f64]) -> AnalysisOutput {
    let nyquist = sig.fs / 2.0;
    let mut e: Vec<f64> = edges.iter().copied().filter(|f| *f > 0.0 && *f < nyquist).collect();
    e.sort_by(f64::total_cmp);
    e.insert(0, 0.0);
    e.push(nyquist);
    e.dedup();
    // Mindestens acht Linien im schmalsten Band, damit das Hann-Fenster (Hauptkeule
    // vier Linien) kaum Leistung in die Nachbarbänder verschmiert.
    let narrowest = e.windows(2).map(|w| w[1] - w[0]).fold(f64::INFINITY, f64::min);
    let wanted = (8.0 * sig.fs / narrowest).ceil().clamp(4096.0, sig.values.len().max(4096) as f64) as usize;
    let p = spectral::welch(&sig.values, sig.fs, wanted.next_power_of_two(), Window::Hann);
    let df = if p.freq.len() > 1 { p.freq[1] - p.freq[0] } else { f64::INFINITY };
    let total = spectral::band_mean_square(&p, 0.0, nyquist);
    let mut out = AnalysisOutput::new(
        tr!("Frequenzbereich", "Frequency domain"),
        tr!("Leistung in Frequenzbändern", "Power by frequency band"),
        sig.label(),
    );
    let mut t = Table::new(
        tr!("Frequenzbänder", "Frequency bands"),
        &["Band", "RMS", tr!("Leistungsanteil [%]", "Power share [%]")],
    );
    let mut labels = Vec::new();
    let mut shares = Vec::new();
    for w in e.windows(2) {
        let label = format!("{}–{} Hz", fmt_num(w[0]), fmt_num(w[1]));
        // Unter zwei Linien Breite sagt die PSD nichts über das Band aus.
        if w[1] - w[0] < 2.0 * df {
            let unknown = || Value::from(tr!("nicht bestimmbar", "not determinable"));
            t.push(vec![Value::Text(label.clone()), unknown(), unknown()]);
            out.summary.push(tr_fmt!(
                "Band {label}: Messdauer zu kurz für dieses Band (Frequenzauflösung {} Hz).",
                "Band {label}: the recording is too short for this band (frequency resolution {} Hz).",
                fmt_num(df)
            ));
            labels.push(label);
            shares.push(f64::NAN);
            continue;
        }
        let pw = spectral::band_mean_square(&p, w[0], w[1]);
        let share = if total > 0.0 { 100.0 * pw / total } else { 0.0 };
        t.push(vec![Value::Text(label.clone()), pw.sqrt().into(), share.into()]);
        labels.push(label);
        shares.push(share);
    }
    out.tables.push(t.with_note(tr_fmt!(
        "Welch-PSD mit Hann-Fenster, Frequenzauflösung {} Hz; Linien an den Bandgrenzen zählen anteilig.",
        "Welch PSD with a Hann window, frequency resolution {} Hz; bins at band edges count proportionally.",
        fmt_num(df)
    )));
    let x: Vec<f64> = (0..shares.len()).map(|i| i as f64).collect();
    out.plots.push(PlotSpec::xy(
        tr_fmt!("Leistungsanteile – {} ({})", "Power shares – {} ({})", sig.name, labels.join(" | ")),
        tr!("Band-Nr.", "Band number"),
        tr!("Anteil [%]", "Share [%]"),
        vec![Series::line(tr!("Anteil", "Share"), x, shares).with_style(SeriesStyle::Bars)],
    ));
    out
}

/// Terz- (fraction = 3) bzw. Oktavspektrum (fraction = 1).
pub fn octave_spectrum(sig: &Signal, fraction: usize) -> Result<AnalysisOutput> {
    let nper = ((sig.fs / 0.5) as usize).clamp(256, 1 << 16).min(sig.values.len());
    let p = spectral::welch(&sig.values, sig.fs, nper, Window::Hann);
    let bands = spectral::fractional_octave_bands(&p, fraction, 1.0, sig.fs / 2.56)?;
    let name = if fraction == 3 {
        tr!("Terzspektrum", "One-third-octave spectrum").to_string()
    } else {
        tr_fmt!("1/{fraction}-Oktavspektrum", "1/{fraction}-octave spectrum")
    };
    let mut out = AnalysisOutput::new(tr!("Frequenzbereich", "Frequency domain"), name.clone(), sig.label());
    let u = sig.unit_or("–");
    let mut t = Table::new(
        tr!("Bänder", "Bands"),
        &[
            tr!("Mittenfrequenz [Hz]", "Center frequency [Hz]"),
            "RMS",
            tr!("Pegel [dB re 1]", "Level [dB re 1]"),
        ],
    );
    for (fm, rms) in &bands {
        t.push(vec![(*fm).into(), (*rms).into(), (20.0 * rms.max(1e-300).log10()).into()]);
    }
    out.tables.push(t.with_note(tr_fmt!(
        "RMS in {u}; Bänder nach IEC 61260 (Basis 10).",
        "RMS in {u}; bands according to IEC 61260 (base 10)."
    )));
    out.plots.push(
        PlotSpec::xy(
            format!("{name} – {}", sig.name),
            tr!("Mittenfrequenz [Hz]", "Center frequency [Hz]"),
            format!("RMS [{u}]"),
            vec![Series::line("RMS", bands.iter().map(|b| b.0).collect(), bands.iter().map(|b| b.1).collect()).with_style(SeriesStyle::Stems)],
        )
        .log_x(),
    );
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    #[test]
    fn welch_uses_selected_overlap_and_reports_actual_segments() {
        let sig = Signal {
            name: "Step".into(),
            unit: "V".into(),
            values: vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0],
            fs: 4.0,
            t0: 0.0,
            processing: None,
        };
        let separate = psd_analysis_with_overlap(&sig, 4, Window::Rectangular, 0.0);
        assert_eq!(separate.tables[0].rows[2][1], Value::Int(2));
        assert!(separate.data[0].columns[1].1.iter().all(|&p| p == 0.0));

        // Only the middle segment crosses the step. Its variance is 1/4.
        let overlapping = psd_analysis(&sig, 4, Window::Rectangular);
        assert_eq!(overlapping.tables[0].rows[1][1], Value::Num(50.0));
        assert_eq!(overlapping.tables[0].rows[2][1], Value::Int(3));
        assert!((overlapping.data[0].columns[1].1[1] - 1.0 / 12.0).abs() < 1e-12);

        let shortened = psd_analysis_with_overlap(&sig, 64, Window::Hann, 70.0);
        assert_eq!(shortened.tables[0].rows[1][1], Value::Num(62.5));
        assert_eq!(shortened.tables[0].rows[2][1], Value::Int(1));
    }

    #[test]
    fn fft_output_uses_english_labels_and_summary() {
        std::thread::spawn(|| {
            crate::locale::Language::English.set();
            let sig = Signal {
                name: "Signal".into(),
                unit: "V".into(),
                values: (0..256).map(|i| (2.0 * PI * i as f64 / 16.0).sin()).collect(),
                fs: 256.0,
                t0: 0.0,
                processing: None,
            };
            let output = fft_analysis(&sig, Window::Hann, 1).unwrap();
            assert_eq!(output.section, "Frequency domain");
            assert_eq!(output.title, "FFT spectrum");
            assert_eq!(output.tables[0].rows[2][0], Value::Text("Dominant frequency".into()));
            assert_eq!(output.tables[1].title, "Harmonics");
            assert!(output.summary[0].starts_with("Dominant frequency"));
            assert_eq!(output.plots[0].title(), "Amplitude spectrum – Signal");
            assert_eq!(output.data[0].columns[0].0, "Frequency [Hz]");
        })
        .join()
        .unwrap();
    }

    #[test]
    fn fft_rejects_short_signals_and_omits_thd_without_a_fundamental() {
        let mut signal = Signal {
            name: "Constant".into(),
            unit: "V".into(),
            values: vec![3.0; 128],
            fs: 128.0,
            t0: 0.0,
            processing: None,
        };
        let report = fft_analysis(&signal, Window::Hann, 5).unwrap();
        assert!(report.summary[0].contains(tr!(") – %", ") –%")));
        assert!(report.tables[1].rows.is_empty());
        let dc = spectrum(&[0.1; 128], 128.0, Window::Hann, 5);
        assert!(dc.dominant_freq.is_nan());
        assert_eq!(dc.dominant_amp, 0.0);
        assert!(dc.harmonics.is_empty());
        signal.values.truncate(3);
        assert!(fft_analysis(&signal, Window::Hann, 5).is_err());
    }

    #[test]
    fn short_fft_never_counts_fundamental_or_reuses_bins_for_harmonics() {
        let x: Vec<_> = (0..16)
            .map(|i| {
                let phase = 2.0 * PI * i as f64 / 8.0;
                phase.sin() + 0.2 * (2.0 * phase).sin()
            })
            .collect();
        let sp = spectrum(&x, 16.0, Window::Rectangular, 20);
        assert_eq!(sp.harmonics.len(), 3);
        assert!((sp.harmonics[0].relative - 0.2).abs() < 1e-12);
        assert!(sp.harmonics[1..].iter().all(|h| h.relative < 1e-12));
        assert!(sp.harmonics.windows(2).all(|pair| pair[0].measured < pair[1].measured));
    }

    #[test]
    fn explicit_fundamental_is_the_reference_even_if_the_second_harmonic_is_stronger() {
        let harmonics = harmonics(&[0.0, 1.0, 2.0, 3.0], &[0.0, 2.0, 5.0, 1.0], 1.0, 4, 0.03, 1.0);
        assert_eq!(harmonics.len(), 2);
        assert_eq!(harmonics[0].relative, 2.5);
        assert_eq!(harmonics[1].relative, 0.5);
    }

    #[test]
    fn band_power_has_zero_shares_when_total_power_is_zero() {
        let signal = Signal {
            name: "Constant".into(),
            unit: "V".into(),
            values: vec![3.0; 128],
            fs: 128.0,
            t0: 0.0,
            processing: None,
        };
        let report = band_power(&signal, &[20.0]);
        assert!(report.tables[0].rows.iter().all(|row| row[2] == Value::Num(0.0)));
    }

    #[test]
    fn band_power_partitions_all_non_dc_bins_including_nyquist() {
        let sig = Signal {
            name: "Nyquist".into(),
            unit: "V".into(),
            values: (0..256).map(|i| if i % 2 == 0 { 1.0 } else { -1.0 }).collect(),
            fs: 256.0,
            t0: 0.0,
            processing: None,
        };
        let out = band_power(&sig, &[100.0, 20.0, 100.0]);
        let rows = &out.tables[0].rows;
        assert_eq!(rows.len(), 3);
        let shares: Vec<f64> = rows
            .iter()
            .map(|row| match &row[2] {
                Value::Num(value) => *value,
                _ => panic!("expected a numeric power share"),
            })
            .collect();
        assert!((shares.iter().sum::<f64>() - 100.0).abs() < 1e-10);
        assert!(shares[2] > 99.9);
    }

    #[test]
    fn hann_amplitude_correct_and_refined_frequency() {
        let fs = 1000.0;
        // 50,3 Hz liegt zwischen zwei Bins
        let x: Vec<f64> = (0..2000).map(|i| 2.0 * (2.0 * PI * 50.3 * i as f64 / fs).sin()).collect();
        let sp = spectrum(&x, fs, Window::FlatTop, 3);
        assert!((sp.dominant_freq - 50.3).abs() < 0.05, "f = {}", sp.dominant_freq);
        assert!((sp.dominant_amp - 2.0).abs() < 0.02, "A = {}", sp.dominant_amp);
    }
}
