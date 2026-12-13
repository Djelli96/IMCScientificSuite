//! Register der Oberfläche. Jedes Register zeigt oben seine Parameter und
//! Schaltflächen, darunter die Ergebnisse.

mod correlation;
mod data;
mod electrical;
mod filter;
mod frequency;
mod mechanics;
mod report;
mod timedomain;
mod vibration;

use eframe::egui::{self, RichText};
pub(super) use electrical::{run_curve, run_pulse};

use super::app::App;
use super::results;
use super::state::{LogLevel, Tab};
use crate::analysis::Signal;

pub fn show(ui: &mut egui::Ui, app: &mut App) {
    match app.state.tab {
        Tab::Data => data::show(ui, app),
        Tab::Report => report::show(ui, app),
        tab => {
            if app.state.active_data().is_none() {
                no_data(ui, app);
                return;
            }
            egui::CollapsingHeader::new(tr!("Einstellungen und Analysefunktionen", "Settings and analysis functions"))
                .id_salt(("analysis-settings", tab as u8))
                .default_open(app.state.results.is_empty())
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    match tab {
                        Tab::Time => timedomain::params(ui, app),
                        Tab::Frequency => frequency::params(ui, app),
                        Tab::Filter => filter::params(ui, app),
                        Tab::Correlation => correlation::params(ui, app),
                        Tab::Vibration => vibration::params(ui, app),
                        Tab::Electrical => electrical::params(ui, app),
                        Tab::Mechanics => mechanics::params(ui, app),
                        Tab::Data | Tab::Report => {}
                    }
                });
            ui.add_space(4.0);
            egui::ScrollArea::vertical().id_salt("results").auto_shrink([false, false]).show(ui, |ui| {
                results::show(ui, &mut app.state, &mut app.textures);
            });
        }
    }
}

pub fn no_data(ui: &mut egui::Ui, app: &mut App) {
    ui.add_space(40.0);
    ui.vertical_centered(|ui| {
        ui.heading(tr!("Noch keine Messdaten geladen", "No measurement data loaded"));
        ui.add_space(8.0);
        ui.label(tr!(
            "IMC2/IMC3, CSV, Excel, JSON, HDF5 oder Parquet öffnen – oder ins Fenster ziehen.",
            "Open IMC2/IMC3, CSV, Excel, JSON, HDF5 or Parquet files, or drop them here."
        ));
        ui.add_space(12.0);
        if ui.button(RichText::new(tr!("📂 Datei öffnen …", "📂 Open file …")).size(16.0)).clicked() {
            app.open_dialog();
        }
        ui.add_space(6.0);
        if ui
            .button(RichText::new(tr!("🧪 Beispielmessung laden", "🧪 Load sample data")).size(16.0))
            .clicked()
        {
            app.load_demo();
        }
    });
}

/// Hauptkanal als Signal, Fehler ins Protokoll.
pub fn primary(app: &mut App) -> Option<Signal> {
    match app.state.primary_signal() {
        Ok(s) => Some(s),
        Err(e) => {
            app.state.log(LogLevel::Error, format!("{e:#}"));
            None
        }
    }
}

pub fn confirm(title: &str, description: &str) -> bool {
    rfd::MessageDialog::new()
        .set_title(title)
        .set_description(description)
        .set_level(rfd::MessageLevel::Warning)
        .set_buttons(rfd::MessageButtons::YesNo)
        .show()
        == rfd::MessageDialogResult::Yes
}

pub fn secondary(app: &mut App) -> Option<Signal> {
    match app.state.secondary_signal() {
        Ok(s) => Some(s),
        Err(e) => {
            app.state.log(LogLevel::Error, format!("{e:#}"));
            None
        }
    }
}

/// Haupt- und Zweitkanal auf gemeinsamem Zeitraster (Leistung U·I, Tacho + Schwingung).
/// Unterschiedliche Abtastraten oder Startzeiten werden über `align_pair` ausgeglichen.
pub fn aligned_pair(app: &mut App) -> Option<(Signal, Signal)> {
    let res = (|| -> anyhow::Result<(Signal, Signal)> {
        let st = &app.state;
        let d = st.active_data().ok_or_else(|| anyhow::anyhow!(tr!("Keine Datei geladen", "No file loaded")))?;
        anyhow::ensure!(
            st.secondary != st.primary,
            tr!(
                "Bitte einen zweiten, anderen Kanal wählen (linke Leiste)",
                "Select a different secondary channel in the left sidebar"
            )
        );
        let a =
            d.ds.channels
                .get(st.primary)
                .ok_or_else(|| anyhow::anyhow!(tr!("Hauptkanal fehlt", "Primary channel is missing")))?;
        let b =
            d.ds.channels
                .get(st.secondary)
                .ok_or_else(|| anyhow::anyhow!(tr!("Zweitkanal fehlt", "Secondary channel is missing")))?;
        let (va, vb, fs, t0) = crate::data::align_pair_with_time(a, b)?;
        let mk = |c: &crate::data::Channel, v: Vec<f64>| Signal {
            name: c.name.clone(),
            unit: c.unit.clone(),
            values: v,
            fs,
            t0,
            processing: None,
        };
        Ok((mk(a, va), mk(b, vb)))
    })();
    match res {
        Ok(p) => Some(p),
        Err(e) => {
            app.state.log(LogLevel::Error, format!("{e:#}"));
            None
        }
    }
}

/// Auswahlliste für Aufzählungen mit `name()`.
pub fn combo<T: Copy + PartialEq>(ui: &mut egui::Ui, id: &str, label: &str, value: &mut T, all: &[T], name: fn(T) -> &'static str) {
    if !label.is_empty() {
        ui.label(label);
    }
    egui::ComboBox::from_id_salt(id).selected_text(name(*value)).show_ui(ui, |ui| {
        for &v in all {
            ui.selectable_value(value, v, name(v));
        }
    });
}

/// Fehler einer GUI-Aktion ins Protokoll.
pub fn log_err(app: &mut App, e: anyhow::Error) {
    app.state.log(LogLevel::Error, format!("{e:#}"));
}

/// Hervorgehobene Schaltfläche „Berechnen“.
pub fn run_button(ui: &mut egui::Ui, text: &str) -> bool {
    ui.add(egui::Button::new(RichText::new(format!("▶ {text}")).strong())).clicked()
}

/// Schaltfläche mit Erklärung beim Überfahren.
pub fn run_tip(ui: &mut egui::Ui, text: &str, tip: &str) -> bool {
    ui.add(egui::Button::new(RichText::new(format!("▶ {text}")).strong()))
        .on_hover_text(tip)
        .clicked()
}

pub fn num(ui: &mut egui::Ui, label: &str, v: &mut f64, range: std::ops::RangeInclusive<f64>, speed: f64, unit: &str) {
    ui.label(label);
    ui.add(egui::DragValue::new(v).range(range).speed(speed).max_decimals(6));
    if !unit.is_empty() {
        ui.label(unit);
    }
}

pub fn int(ui: &mut egui::Ui, label: &str, v: &mut usize, range: std::ops::RangeInclusive<usize>) {
    ui.label(label);
    ui.add(egui::DragValue::new(v).range(range));
}

pub fn opt_num(ui: &mut egui::Ui, label: &str, v: &mut Option<f64>, default: f64) {
    let mut on = v.is_some();
    if ui.checkbox(&mut on, label).changed() {
        *v = if on { Some(default) } else { None };
    }
    if let Some(x) = v {
        ui.add(egui::DragValue::new(x).speed(0.01).max_decimals(6));
    }
}

/// Abschnittsüberschrift in einer Parameterzeile.
pub fn section(ui: &mut egui::Ui, title: &str) {
    ui.label(RichText::new(title).strong().color(egui::Color32::from_rgb(40, 100, 170)));
}

/// Hinweis zum Hauptkanal (Größe aus Einheit).
pub fn channel_hint(ui: &mut egui::Ui, app: &App, wanted: &[crate::analysis::quantity::Quantity], what: &str) {
    let Some(d) = app.state.active_data() else { return };
    let Some(ch) = d.ds.channels.get(app.state.primary) else { return };
    let q = crate::analysis::quantity::quantity(&ch.unit);
    let ok = wanted.contains(&q);
    let text = tr_fmt!(
        "Hauptkanal: {} [{}] → {}",
        "Primary channel: {} [{}] → {}",
        ch.name,
        if ch.unit.is_empty() { tr!("ohne Einheit", "no unit") } else { &ch.unit },
        q.name()
    );
    if ok || wanted.is_empty() {
        ui.label(RichText::new(text).weak());
    } else {
        ui.label(
            RichText::new(tr_fmt!(
                "{text} – für {what} wird {} erwartet",
                "{text} – {what} expects {}",
                wanted.iter().map(|q| q.name()).collect::<Vec<_>>().join(tr!(" oder ", " or "))
            ))
            .color(egui::Color32::from_rgb(200, 130, 0)),
        );
    }
}
