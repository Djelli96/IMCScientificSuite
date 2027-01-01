//! Register „Zeitbereich“: Kennwerte, Statistik der Auswahl, Verteilung,
//! Spitzensuche, gleitender Trend, Hüllkurve und Autokorrelation.

use eframe::egui;

use super::{int, num, opt_num, run_button, run_tip, section};
use crate::analysis::{statistics, timedomain};
use crate::dsp::peaks::PeakOptions;
use crate::gui::app::App;
use crate::gui::source::parameter;

pub fn params(ui: &mut egui::Ui, app: &mut App) {
    ui.horizontal_wrapped(|ui| {
        section(ui, tr!("Überblick", "Overview"));
        if run_tip(
            ui,
            tr!("Kennwerte", "Signal metrics"),
            tr!(
                "Mittelwert, Effektivwert, Spitze, Crest-Faktor, Kurtosis, Schiefe … des Hauptkanals",
                "Mean, RMS, peak, crest factor, kurtosis, skewness and more for the primary channel"
            ),
        ) {
            app.analyze_primary(tr!("Zeitbereich", "Time domain"), vec![], |s| Ok(vec![timedomain::time_domain(&s)]));
        }
        if run_button(ui, tr!("Statistik der Auswahl", "Statistics for selected channels")) {
            let used = app.state.checked_indices();
            app.analyze(tr!("Statistik", "Statistics"), &used.clone(), vec![], move |input| {
                // Nur aufgezeichnete Werte: interpolierte Fehlwerte würden die Kennwerte verfälschen.
                let channels = used.iter().map(|&index| input.channel(index)).collect::<anyhow::Result<Vec<_>>>()?;
                Ok(vec![statistics::channel_statistics_table(
                    &channels.iter().map(AsRef::as_ref).collect::<Vec<_>>(),
                )])
            });
        }
        if run_button(ui, tr!("Hüllkurve", "Envelope")) {
            app.analyze_primary(tr!("Hüllkurve", "Envelope"), vec![], |s| Ok(vec![timedomain::envelope(&s)]));
        }
        if run_button(ui, tr!("Autokorrelation", "Autocorrelation")) {
            app.analyze_primary(tr!("Autokorrelation", "Autocorrelation"), vec![], |s| Ok(vec![timedomain::autocorrelation(&s)]));
        }
    });
    ui.horizontal_wrapped(|ui| {
        section(ui, tr!("Verteilung", "Distribution"));
        int(ui, tr!("Klassen", "Bins"), &mut app.state.p.hist_bins, 5..=500);
        if run_button(ui, tr!("Histogramm", "Histogram")) {
            let bins = app.state.p.hist_bins;
            let settings = vec![parameter(tr!("Klassen", "Bins"), bins, "")];
            app.analyze_primary(tr!("Verteilung", "Distribution"), settings, move |s| {
                Ok(vec![statistics::distribution(&s, bins)])
            });
        }
        ui.separator();
        section(ui, "Trend");
        num(ui, tr!("Fenster", "Window"), &mut app.state.p.trend_window_s, 0.001..=1e6, 0.05, "s");
        if run_button(ui, tr!("Gleitender Trend", "Moving trend")) {
            let w = app.state.p.trend_window_s;
            let settings = vec![parameter(tr!("Fenster", "Window"), w, "s")];
            app.analyze_primary("Trend", settings, move |s| Ok(vec![timedomain::trend(&s, w)]));
        }
    });
    ui.horizontal_wrapped(|ui| {
        section(ui, tr!("Spitzen", "Peaks"));
        opt_num(ui, tr!("Mindesthöhe", "Minimum height"), &mut app.state.p.peak_height, 0.0);
        num(
            ui,
            tr!("Mindestabstand", "Minimum spacing"),
            &mut app.state.p.peak_distance_s,
            0.0..=1e6,
            0.001,
            "s",
        );
        opt_num(ui, tr!("Mindestprominenz", "Minimum prominence"), &mut app.state.p.peak_prominence, 0.0);
        if run_button(ui, tr!("Spitzen suchen", "Find peaks")) {
            let (h, d, pr) = (app.state.p.peak_height, app.state.p.peak_distance_s, app.state.p.peak_prominence);
            let mut settings = vec![parameter(tr!("Mindestabstand", "Minimum spacing"), d, "s")];
            settings.extend(h.map(|h| parameter(tr!("Mindesthöhe", "Minimum height"), h, "")));
            settings.extend(pr.map(|pr| parameter(tr!("Mindestprominenz", "Minimum prominence"), pr, "")));
            app.analyze_primary(tr!("Spitzensuche", "Peak detection"), settings, move |s| {
                let distance = (d > 0.0).then(|| ((d * s.fs).round() as usize).max(1));
                let opt = PeakOptions {
                    height: h,
                    distance,
                    prominence: pr,
                };
                Ok(vec![timedomain::peak_analysis(&s, &opt)])
            });
        }
    });
}
