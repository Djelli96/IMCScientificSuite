//! Edit reusable test profiles and evaluate completed recordings.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use eframe::egui;

use super::worker::{Output, Worker};
use crate::{
    acceptance::{ChannelProfile, Polarity, TestProfile, TestReport, evaluate},
    acceptance_report::{self, metric_label, verdict_label},
    report::fmt_num,
};

pub(super) struct AcceptanceDialog {
    pub open: bool,
    profile: TestProfile,
    measurement: Option<PathBuf>,
    report: Option<Arc<TestReport>>,
    status: Option<Result<String, String>>,
    pending: Option<String>,
}

impl Default for AcceptanceDialog {
    fn default() -> Self {
        Self {
            open: false,
            profile: new_profile(),
            measurement: None,
            report: None,
            status: None,
            pending: None,
        }
    }
}

impl AcceptanceDialog {
    pub fn show(&mut self, ctx: &egui::Context, worker: &mut Worker) {
        if !self.open {
            return;
        }
        let mut open = self.open;
        egui::Window::new(tr!("Prüfprofile", "Test profiles"))
            .id(egui::Id::unique("acceptance-profile"))
            .open(&mut open)
            .default_width(730.0)
            .max_height(ctx.content_rect().height() * 0.9)
            .collapsible(false)
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().auto_shrink([false, true]).show(ui, |ui| self.contents(ui, worker));
            });
        self.open = open;
    }

    fn contents(&mut self, ui: &mut egui::Ui, worker: &mut Worker) {
        ui.add_enabled_ui(self.pending.is_none(), |ui| {
            let changed = self.profile_editor(ui) | self.recording_picker(ui);
            if changed {
                self.report = None;
                self.status = None;
            }
            if ui
                .add_enabled(self.measurement.is_some(), egui::Button::new(tr!("Aufnahme bewerten", "Evaluate recording")))
                .clicked()
            {
                self.evaluate(worker, ui.ctx());
            }
        });
        if let Some(title) = &self.pending {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(title);
            });
        }
        if let Some(status) = &self.status {
            match status {
                Ok(text) => ui.label(text),
                Err(text) => ui.colored_label(ui.visuals().error_fg_color, text),
            };
        }

        if let Some(report) = self.report.clone() {
            ui.separator();
            show_report(ui, &report);
            ui.add_enabled_ui(self.pending.is_none(), |ui| {
                ui.horizontal(|ui| {
                    if ui.button(tr!("JSON speichern …", "Save JSON …")).clicked() {
                        self.export(worker, ui.ctx(), report.clone(), ReportFormat::Json);
                    }
                    if ui.button(tr!("PDF speichern …", "Save PDF …")).clicked() {
                        self.export(worker, ui.ctx(), report, ReportFormat::Pdf);
                    }
                });
            });
        }
    }

    fn profile_editor(&mut self, ui: &mut egui::Ui) -> bool {
        let mut changed = false;
        ui.horizontal_wrapped(|ui| {
            if ui.button(tr!("Neues Profil", "New profile")).clicked() {
                self.profile = new_profile();
                self.status = None;
                changed = true;
            }
            if ui.button(tr!("Profil öffnen …", "Open profile …")).clicked()
                && let Some(path) = profile_picker().pick_file()
            {
                match TestProfile::read(&path) {
                    Ok(profile) => {
                        self.profile = profile;
                        self.status = None;
                        changed = true;
                    }
                    Err(error) => self.status = Some(Err(format!("{error:#}"))),
                }
            }
            if ui.button(tr!("Profil speichern unter …", "Save profile as …")).clicked() {
                self.save_profile();
            }
        });

        ui.horizontal_wrapped(|ui| {
            ui.label(tr!("Name", "Name"));
            changed |= ui.add(egui::TextEdit::singleline(&mut self.profile.name).desired_width(240.0)).changed();
            ui.label(tr!("Revision", "Revision"));
            changed |= ui.add(egui::TextEdit::singleline(&mut self.profile.revision).desired_width(80.0)).changed();
        });
        changed |= ui
            .checkbox(
                &mut self.profile.allow_import_warnings,
                tr!("Importwarnungen für die Bewertung zulassen", "Allow import warnings during evaluation"),
            )
            .changed();
        ui.separator();

        let mut remove = None;
        for (index, channel) in self.profile.channels.iter_mut().enumerate() {
            ui.push_id(index, |ui| {
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        let number = index + 1;
                        ui.strong(tr_fmt!("Kanal {number}", "Channel {number}"));
                        if ui.small_button(tr!("Entfernen", "Remove")).clicked() {
                            remove = Some(index);
                        }
                    });
                    changed |= edit_channel(ui, channel);
                });
            });
        }
        if let Some(index) = remove {
            self.profile.channels.remove(index);
            changed = true;
        }
        if ui.button(tr!("Kanal hinzufügen", "Add channel")).clicked() {
            self.profile.channels.push(ChannelProfile::default());
            changed = true;
        }
        changed
    }

    fn recording_picker(&mut self, ui: &mut egui::Ui) -> bool {
        ui.separator();
        let mut changed = false;
        if ui.button(tr!("Abgeschlossene Messung wählen …", "Choose completed recording …")).clicked()
            && let Some(path) = rfd::FileDialog::new()
                .add_filter(
                    tr!("Messdaten", "Measurement data"),
                    &[
                        "raw", "dat", "csv", "txt", "tsv", "asc", "xlsx", "xlsm", "xls", "xlsb", "ods", "json", "h5", "hdf5", "hdf", "parquet",
                    ],
                )
                .pick_file()
        {
            self.measurement = Some(path);
            self.status = None;
            changed = true;
        }
        if let Some(path) = &self.measurement {
            let path = path.display().to_string();
            ui.add(egui::Label::new(&path).truncate()).on_hover_text(&path);
        }
        changed
    }

    fn save_profile(&mut self) {
        if let Err(error) = self.profile.validate() {
            self.status = Some(Err(format!("{error:#}")));
            return;
        }
        if let Some(path) = profile_picker().set_file_name("test-profile.json").save_file() {
            self.status = Some(
                self.profile
                    .write(&path)
                    .map(|()| tr_fmt!("Profil gespeichert: {}", "Profile saved: {}", path.display()))
                    .map_err(|error| format!("{error:#}")),
            );
        }
    }

    fn evaluate(&mut self, worker: &mut Worker, ctx: &egui::Context) {
        let Some(source) = self.measurement.clone() else { return };
        if let Err(error) = self.profile.validate() {
            self.status = Some(Err(format!("{error:#}")));
            return;
        }
        let profile = self.profile.clone();
        let title = tr!("Prüfprofil auswerten", "Evaluate test profile").to_string();
        self.report = None;
        self.status = None;
        self.pending = Some(title.clone());
        worker.spawn(ctx, title, move || Ok(Output::TestEvaluated(Arc::new(evaluate(&profile, &source)?))));
    }

    fn export(&mut self, worker: &mut Worker, ctx: &egui::Context, report: Arc<TestReport>, format: ReportFormat) {
        let extension = format.extension();
        let Some(path) = rfd::FileDialog::new()
            .set_title(tr!("Prüfbericht speichern", "Save test report"))
            .add_filter(extension.to_ascii_uppercase(), &[extension])
            .set_file_name(tr_fmt!("Prüfbericht.{extension}", "test-report.{extension}"))
            .save_file()
        else {
            return;
        };
        let title = tr_fmt!("Prüfbericht speichern ({extension})", "Save test report ({extension})");
        self.status = None;
        self.pending = Some(title.clone());
        worker.spawn(ctx, title, move || {
            match format {
                ReportFormat::Json => acceptance_report::write_json(&report, &path),
                ReportFormat::Pdf => acceptance_report::write_pdf(&report, &path),
            }?;
            Ok(Output::Exported(path))
        });
    }

    pub fn finished_evaluation(&mut self, report: Arc<TestReport>) {
        self.report = Some(report);
        self.pending = None;
    }

    pub fn finished_export(&mut self, title: &str, path: &Path) {
        if self.pending.as_deref() == Some(title) {
            self.pending = None;
            self.status = Some(Ok(tr_fmt!("Bericht gespeichert: {}", "Report saved: {}", path.display())));
        }
    }

    pub fn failed(&mut self, title: &str, error: &str) {
        if self.pending.as_deref() == Some(title) {
            self.pending = None;
            self.status = Some(Err(error.into()));
        }
    }
}

fn new_profile() -> TestProfile {
    TestProfile {
        revision: "1".into(),
        channels: vec![ChannelProfile::default()],
        ..Default::default()
    }
}

fn profile_picker() -> rfd::FileDialog {
    rfd::FileDialog::new().add_filter(tr!("Prüfprofil", "Test profile"), &["json"])
}

fn edit_channel(ui: &mut egui::Ui, channel: &mut ChannelProfile) -> bool {
    let mut changed = false;
    ui.horizontal_wrapped(|ui| {
        ui.label(tr!("Kanalname", "Channel name"));
        changed |= ui.text_edit_singleline(&mut channel.name).changed();
        ui.label(tr!("Einheit", "Unit"));
        changed |= ui.add(egui::TextEdit::singleline(&mut channel.unit).desired_width(70.0)).changed();
    });
    ui.horizontal_wrapped(|ui| {
        ui.label(tr!("Polarität", "Polarity"));
        let before = channel.polarity;
        egui::ComboBox::from_id_salt("polarity")
            .selected_text(polarity_label(before))
            .show_ui(ui, |ui| {
                for polarity in [Polarity::Absolute, Polarity::Positive, Polarity::Negative] {
                    ui.selectable_value(&mut channel.polarity, polarity, polarity_label(polarity));
                }
            });
        changed |= channel.polarity != before;
        ui.label(tr!("Grundwert", "Baseline"));
        changed |= ui.add(super::number::drag(&mut channel.baseline).max_decimals(12)).changed();
        ui.label(tr!("Breitenanteil", "Width fraction"));
        changed |= ui
            .add(super::number::drag(&mut channel.width_fraction).speed(0.01).max_decimals(4))
            .on_hover_text(tr!("0,5 = Breite bei 50 % der Auslenkung", "0.5 = width at 50% of peak excursion"))
            .changed();
    });
    ui.horizontal_wrapped(|ui| {
        let mut has_window = channel.time_window_s.is_some();
        if ui.checkbox(&mut has_window, tr!("Zeitfenster (s)", "Time window (s)")).changed() {
            channel.time_window_s = has_window.then_some([0.0, 1.0]);
            changed = true;
        }
        if let Some([start, end]) = &mut channel.time_window_s {
            ui.label(tr!("Von", "From"));
            changed |= ui.add(super::number::drag(start).speed(0.001).max_decimals(12)).changed();
            ui.label(tr!("Bis", "To"));
            changed |= ui.add(super::number::drag(end).speed(0.001).max_decimals(12)).changed();
        }
    });
    egui::Grid::new("criteria").num_columns(2).spacing([14.0, 3.0]).show(ui, |ui| {
        let limits = &mut channel.limits;
        for (label, value, speed) in [
            (tr!("Peak mindestens (Kanaleinheit)", "Peak minimum (channel unit)"), &mut limits.peak_min, 0.1),
            (tr!("Peak höchstens (Kanaleinheit)", "Peak maximum (channel unit)"), &mut limits.peak_max, 0.1),
            (tr!("Breite höchstens (s)", "Width maximum (s)"), &mut limits.width_max_s, 0.0001),
            (
                tr!("Ladungsbetrag höchstens (C)", "Charge magnitude maximum (C)"),
                &mut limits.charge_abs_max_c,
                0.0001,
            ),
            (tr!("I²t höchstens (A²s)", "I²t maximum (A²s)"), &mut limits.i2t_max_a2s, 0.0001),
            (tr!("Spannung mindestens (V)", "Voltage minimum (V)"), &mut limits.voltage_min_v, 0.1),
        ] {
            let mut active = value.is_some();
            if ui.checkbox(&mut active, label).changed() {
                *value = active.then_some(0.0);
                changed = true;
            }
            if let Some(number) = value {
                changed |= ui.add(super::number::drag(number).speed(speed).max_decimals(12)).changed();
            } else {
                ui.weak("—");
            }
            ui.end_row();
        }
    });
    changed
}

fn show_report(ui: &mut egui::Ui, report: &TestReport) {
    ui.horizontal_wrapped(|ui| {
        ui.heading(tr!("Prüfergebnis", "Test result"));
        ui.strong(verdict_label(report.verdict));
    });
    ui.label(tr_fmt!(
        "Profil: {} (Revision {})",
        "Profile: {} (revision {})",
        report.profile.name,
        report.profile.revision
    ));
    let source = report.source.display().to_string();
    ui.add(egui::Label::new(&source).truncate()).on_hover_text(&source);
    if let Some(reason) = &report.reason {
        ui.label(crate::acceptance_report::reason_label(reason));
    }

    for (index, channel) in report.channels.iter().enumerate() {
        let title = format!("{} · {}", channel.name, verdict_label(channel.verdict));
        egui::CollapsingHeader::new(title)
            .id_salt(("acceptance-channel-result", index))
            .default_open(true)
            .show(ui, |ui| {
                if let Some(reason) = &channel.reason {
                    ui.label(crate::acceptance_report::reason_label(reason));
                }
                if let Some(measured) = &channel.measured
                    && let (Some(peak), Some(time)) = (measured.signed_peak, measured.time_s)
                {
                    ui.label(tr_fmt!(
                        "Originalpeak: {} {} bei {} s",
                        "Original peak: {} {} at {} s",
                        fmt_num(peak),
                        channel.unit.as_deref().unwrap_or_default(),
                        fmt_num(time)
                    ));
                }
                egui::Grid::new("result-criteria").striped(true).show(ui, |ui| {
                    for title in [
                        tr!("Kriterium", "Criterion"),
                        tr!("Einheit", "Unit"),
                        tr!("Minimum", "Minimum"),
                        tr!("Maximum", "Maximum"),
                        tr!("Messwert", "Measured"),
                        tr!("Ergebnis", "Result"),
                    ] {
                        ui.strong(title);
                    }
                    ui.end_row();
                    for check in &channel.checks {
                        ui.label(metric_label(check.metric));
                        ui.label(&check.unit);
                        ui.label(format_value(check.minimum));
                        ui.label(format_value(check.maximum));
                        ui.label(format_value(check.measured));
                        ui.label(verdict_label(check.verdict));
                        ui.end_row();
                    }
                });
            });
    }
    if !report.import_warnings.is_empty() {
        egui::CollapsingHeader::new(tr!("Importwarnungen", "Import warnings"))
            .default_open(true)
            .show(ui, |ui| {
                for warning in &report.import_warnings {
                    ui.label(warning);
                }
            });
    }
    if !report.import_notes.is_empty() {
        egui::CollapsingHeader::new(tr!("Importprotokoll", "Import notes")).show(ui, |ui| {
            for note in &report.import_notes {
                ui.label(note);
            }
        });
    }
}

fn format_value(value: Option<f64>) -> String {
    value.map_or_else(|| "—".into(), fmt_num)
}

fn polarity_label(polarity: Polarity) -> &'static str {
    match polarity {
        Polarity::Absolute => tr!("Betrag", "Absolute"),
        Polarity::Positive => tr!("Positiv", "Positive"),
        Polarity::Negative => tr!("Negativ", "Negative"),
    }
}

enum ReportFormat {
    Json,
    Pdf,
}

impl ReportFormat {
    fn extension(&self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Pdf => "pdf",
        }
    }
}
