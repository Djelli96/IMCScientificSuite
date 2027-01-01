//! Register „Frequenz“: Amplitudenspektrum, Leistungsdichte, Bandleistung,
//! Oktav-/Terzspektrum sowie Zeit-Frequenz-Darstellungen.

use eframe::egui;

use super::{channel_pair, combo, int, log_err, num, run_tip, section};
use crate::analysis::{frequency, spectral_transfer, timefreq};
use crate::dsp::window::Window;
use crate::gui::app::App;
use crate::gui::source::parameter;

const SEGMENTS: [usize; 14] = [8, 16, 32, 64, 128, 256, 512, 1024, 2048, 4096, 8192, 16384, 32768, 65536];
const MAX_TIME_FREQUENCY_SEGMENT: usize = 16384;

/// Bandgrenzen aus „0; 10; 100; 1000“ (Dezimalkomma erlaubt).
fn parse_edges(s: &str) -> anyhow::Result<Vec<f64>> {
    let mut v = Vec::new();
    for part in s.split([';', ' ', '\t', '\n']).map(str::trim).filter(|p| !p.is_empty()) {
        let x: f64 = part
            .replace(',', ".")
            .parse()
            .map_err(|_| anyhow::anyhow!(tr_fmt!("Bandgrenze „{part}“ ist keine Zahl", "Band edge “{part}” is not a number")))?;
        anyhow::ensure!(
            x.is_finite() && x >= 0.0,
            "{}",
            tr_fmt!(
                "Bandgrenze „{part}“ muss endlich und nicht negativ sein",
                "Band edge “{part}” must be finite and nonnegative"
            )
        );
        v.push(x);
    }
    anyhow::ensure!(
        v.len() >= 2,
        tr!(
            "Mindestens zwei Bandgrenzen angeben, getrennt durch Semikolon",
            "Enter at least two band edges separated by semicolons"
        )
    );
    anyhow::ensure!(
        v.windows(2).all(|w| w[1] > w[0]),
        tr!("Bandgrenzen müssen aufsteigend sein", "Band edges must be in ascending order")
    );
    Ok(v)
}

pub fn params(ui: &mut egui::Ui, app: &mut App) {
    ui.horizontal_wrapped(|ui| {
        section(ui, tr!("Spektrum", "Spectrum"));
        combo(ui, "fft-window", tr!("Fenster", "Window"), &mut app.state.p.window, &Window::ALL, Window::name);
        int(ui, tr!("Harmonische", "Harmonics"), &mut app.state.p.n_harmonics, 0..=50);
        if run_tip(
            ui,
            tr!("FFT-Amplitudenspektrum", "FFT amplitude spectrum"),
            tr!(
                "Einseitiges Amplitudenspektrum (Spitzenwert) mit Grundfrequenz und Harmonischen.\nFlatTop für genaue Amplituden, Hann für gute Frequenzauflösung.",
                "Single-sided peak amplitude spectrum with the fundamental and its harmonics.\nUse FlatTop for accurate amplitudes or Hann for better frequency resolution.",
            ),
        ) {
            let (w, n) = (app.state.p.window, app.state.p.n_harmonics);
            let settings = vec![parameter(tr!("Fenster", "Window"), w.name(), ""), parameter(tr!("Harmonische", "Harmonics"), n, "")];
            app.analyze_primary("FFT", settings, move |s| Ok(vec![frequency::fft_analysis(&s, w, n)?]));
        }
    });
    ui.horizontal_wrapped(|ui| {
        section(ui, tr!("Leistungsdichte", "Power spectral density"));
        ui.label(tr!("Segmentlänge", "Segment length"));
        let cur = app.state.p.nperseg;
        egui::ComboBox::from_id_salt("nperseg").selected_text(cur.to_string()).show_ui(ui, |ui| {
            for n in SEGMENTS {
                ui.selectable_value(&mut app.state.p.nperseg, n, n.to_string());
            }
        });
        num(ui, tr!("Überlappung", "Overlap"), &mut app.state.p.overlap_pct, 0.0..=95.0, 1.0, "%");
        if run_tip(
            ui,
            "PSD (Welch)",
            tr!(
                "Leistungsdichtespektrum in Einheit²/Hz, gemittelt über Segmente",
                "Power spectral density in unit²/Hz, averaged across segments"
            ),
        ) {
            let (n, w, overlap) = (app.state.p.nperseg, app.state.p.window, app.state.p.overlap_pct);
            let settings = vec![
                parameter(tr!("Fenster", "Window"), w.name(), ""),
                parameter(tr!("Segmentlänge (gewählt)", "Segment length (selected)"), n, tr!("Werte", "Samples")),
                parameter(tr!("Überlappung (gewählt)", "Overlap (selected)"), overlap, "%"),
            ];
            app.analyze_primary("PSD", settings, move |s| Ok(vec![frequency::psd_analysis_with_overlap(&s, n, w, overlap)]));
        }
    });
    ui.horizontal_wrapped(|ui| {
        section(ui, tr!("Spektrogramm / STFT", "Spectrogram / STFT"));
        ui.label(tr!("Segmentlänge", "Segment length"));
        let nperseg = &mut app.state.p.time_frequency_nperseg;
        egui::ComboBox::from_id_salt("time-frequency-nperseg")
            .selected_text(nperseg.to_string())
            .show_ui(ui, |ui| {
                for n in SEGMENTS.into_iter().take_while(|&n| n <= MAX_TIME_FREQUENCY_SEGMENT) {
                    ui.selectable_value(nperseg, n, n.to_string());
                }
            });
        if run_tip(
            ui,
            tr!("Spektrogramm", "Spectrogram"),
            tr!(
                "Frequenzinhalt über der Zeit (Farbskala in dB)",
                "Frequency content over time (color scale in dB)"
            ),
        ) {
            let (n, o) = (app.state.p.time_frequency_nperseg.min(MAX_TIME_FREQUENCY_SEGMENT), app.state.p.overlap_pct);
            let settings = vec![
                parameter(tr!("Segmentlänge (gewählt)", "Segment length (selected)"), n, tr!("Werte", "Samples")),
                parameter(tr!("Überlappung (gewählt)", "Overlap (selected)"), o, "%"),
            ];
            app.analyze_primary(tr!("Spektrogramm", "Spectrogram"), settings, move |s| Ok(vec![timefreq::spectrogram(&s, n, o)]));
        }
        if run_tip(
            ui,
            "STFT",
            tr!("Kurzzeit-Fourier-Transformation (Betrag)", "Short-time Fourier transform (magnitude)"),
        ) {
            let n = app.state.p.time_frequency_nperseg.min(MAX_TIME_FREQUENCY_SEGMENT);
            let settings = vec![parameter(
                tr!("Segmentlänge (gewählt)", "Segment length (selected)"),
                n,
                tr!("Werte", "Samples"),
            )];
            app.analyze_primary("STFT", settings, move |s| Ok(vec![timefreq::stft(&s, n)]));
        }
    });
    ui.horizontal_wrapped(|ui| {
        section(ui, tr!("Zwei Kanäle", "Two channels"));
        if run_tip(
            ui,
            tr!("Frequenzgang H1 und Kohärenz", "H1 frequency response and coherence"),
            tr!(
                "Hauptkanal = Eingang, Zweitkanal = Ausgang. Verwendet das Fenster aus Spektrum sowie Segmentlänge und Überlappung aus Leistungsdichte. Nur gemeinsame Originalsamples, ohne Resampling.",
                "Primary = input, secondary = output. Uses the Spectrum window and the Power spectral density segment length and overlap. Uses coincident recorded samples only, without resampling.",
            ),
        ) {
            run_transfer(app);
        }
    });
    ui.horizontal_wrapped(|ui| {
        section(ui, tr!("Bänder", "Bands"));
        ui.label(tr!("Bandgrenzen", "Band edges"));
        ui.add(egui::TextEdit::singleline(&mut app.state.p.band_edges).desired_width(180.0))
            .on_hover_text(tr!(
                "In Hz, getrennt durch Semikolon, z. B. 0; 10; 100; 1000",
                "In Hz, separated by semicolons, e.g. 0; 10; 100; 1000"
            ));
        ui.label("Hz");
        if run_tip(
            ui,
            tr!("Bandleistung", "Band power"),
            tr!(
                "Anteil der Signalleistung je Frequenzband",
                "Share of total signal power in each frequency band"
            ),
        ) {
            match parse_edges(&app.state.p.band_edges) {
                Ok(edges) => {
                    let settings = vec![parameter(tr!("Bandgrenzen", "Band edges"), app.state.p.band_edges.trim(), "Hz")];
                    app.analyze_primary(tr!("Bandleistung", "Band power"), settings, move |s| {
                        Ok(vec![frequency::band_power(&s, &edges)])
                    });
                }
                Err(e) => log_err(app, e),
            }
        }
        ui.separator();
        ui.label(tr!("Bandbreite", "Bandwidth"));
        let f = app.state.p.octave_fraction;
        egui::ComboBox::from_id_salt("octave")
            .selected_text(if f == 1 {
                tr!("Oktave", "Octave").to_string()
            } else {
                tr_fmt!("1/{f} Oktave", "1/{f} octave")
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut app.state.p.octave_fraction, 1, tr!("Oktave", "Octave"));
                ui.selectable_value(&mut app.state.p.octave_fraction, 3, tr!("1/3 Oktave (Terz)", "1/3 octave"));
                ui.selectable_value(&mut app.state.p.octave_fraction, 6, tr!("1/6 Oktave", "1/6 octave"));
                ui.selectable_value(&mut app.state.p.octave_fraction, 12, tr!("1/12 Oktave", "1/12 octave"));
            });
        if run_tip(
            ui,
            tr!("Oktav-/Terzspektrum", "Fractional-octave spectrum"),
            tr!(
                "Pegel in genormten relativen Bandbreiten (Mittenfrequenzen nach IEC 61260)",
                "Levels in standardized proportional bands (center frequencies per IEC 61260)"
            ),
        ) {
            let f = app.state.p.octave_fraction;
            app.analyze_primary(tr!("Oktavspektrum", "Octave spectrum"), vec![], move |s| {
                Ok(vec![frequency::octave_spectrum(&s, f)?])
            });
        }
    });
    ui.horizontal_wrapped(|ui| {
        section(ui, tr!("Zeit-Frequenz", "Time–frequency"));
        int(ui, tr!("Wasserfall-Linien", "Waterfall traces"), &mut app.state.p.waterfall_lines, 5..=200);
        if run_tip(
            ui,
            tr!("Wasserfall", "Waterfall"),
            tr!(
                "Spektren in gleichmäßigen Zeitabständen übereinander",
                "Stacked spectra at evenly spaced time intervals"
            ),
        ) {
            let (n, l) = (app.state.p.nperseg, app.state.p.waterfall_lines);
            let settings = vec![
                parameter(tr!("Segmentlänge (gewählt)", "Segment length (selected)"), n, tr!("Werte", "Samples")),
                parameter(tr!("Wasserfall-Linien (höchstens)", "Waterfall traces (maximum)"), l, ""),
            ];
            app.analyze_primary(tr!("Wasserfall", "Waterfall"), settings, move |s| Ok(vec![timefreq::waterfall(&s, n, l)]));
        }
        if run_tip(
            ui,
            "Wavelet (CWT)",
            tr!(
                "Kontinuierliche Wavelet-Transformation (Morlet) – gut für kurze, transiente Ereignisse",
                "Continuous Morlet wavelet transform for short, transient events"
            ),
        ) {
            app.analyze_primary("Wavelet", vec![], |s| Ok(vec![timefreq::wavelet(&s)]));
        }
    });
}

fn run_transfer(app: &mut App) {
    let Some((input, output)) = channel_pair(app) else { return };
    let settings = spectral_transfer::Settings {
        window: app.state.p.window,
        segment_len: app.state.p.nperseg,
        overlap_pct: app.state.p.overlap_pct,
    };
    app.analyze(tr!("Frequenzgang H1", "H1 frequency response"), &[input, output], vec![], move |channels| {
        Ok(vec![spectral_transfer::analysis(
            channels.channel(input)?.as_ref(),
            channels.channel(output)?.as_ref(),
            settings,
        )?])
    });
}

#[cfg(test)]
mod tests {
    use super::parse_edges;

    #[test]
    fn edges() {
        assert_eq!(parse_edges("0; 10,5; 100").unwrap(), vec![0.0, 10.5, 100.0]);
        assert!(parse_edges("10; 5").is_err());
        assert!(parse_edges("abc; 5").is_err());
        assert!(parse_edges("0; inf").is_err());
        assert!(parse_edges("-1; 5").is_err());
    }
}
