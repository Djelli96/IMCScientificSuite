//! Hauptfenster: Werkzeugleiste, Datei-/Kanal-Leiste, Register und Statuszeile.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use eframe::egui::{self, RichText};

use super::plot_view::Textures;
use super::state::{AppState, LoadedData, LogLevel, Tab};
use super::tabs;
use super::worker::{Output, Worker};
use crate::io::{self, Loaded};
use crate::locale::Language;
use crate::report::{AnalysisOutput, fmt_num};
use crate::{APP_NAME, APP_VERSION};

pub struct App {
    pub state: AppState,
    pub worker: Worker,
    pub textures: Textures,
    pub(super) curve_cache: super::curve::CurveCache,
    pub ctx: egui::Context,
    show_log: bool,
    acceptance: super::acceptance::AcceptanceDialog,
    preview: super::preview::PreviewDialog,
    import_selection: Option<super::selective_import::ImportDialog>,
    requested_imc3_preview: Option<PathBuf>,
    #[cfg(windows)]
    studio: super::studio::StudioDialog,
    pub(super) showcase: Option<super::showcase::Showcase>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        Language::from_env().set();
        let ctx = cc.egui_ctx.clone();
        ctx.set_theme(egui::ThemePreference::Light);
        ctx.global_style_mut(|s| {
            s.spacing.item_spacing = egui::vec2(8.0, 6.0);
            s.visuals.panel_fill = egui::Color32::from_rgb(240, 242, 245);
            s.visuals.selection.bg_fill = egui::Color32::from_rgb(215, 230, 249);
            s.visuals.selection.stroke = egui::Stroke::new(1.0, egui::Color32::from_rgb(0, 70, 145));
            s.spacing.button_padding = egui::vec2(8.0, 3.0);
        });
        let mut state = AppState::default();
        state.log(
            LogLevel::Info,
            tr_fmt!(
                "{APP_NAME} {APP_VERSION} gestartet. Datei öffnen oder hierher ziehen.",
                "{APP_NAME} {APP_VERSION} started. Open a file or drop it here."
            ),
        );
        Self {
            state,
            worker: Worker::default(),
            textures: Textures::default(),
            curve_cache: Default::default(),
            ctx,
            show_log: false,
            acceptance: Default::default(),
            preview: Default::default(),
            import_selection: None,
            requested_imc3_preview: None,
            #[cfg(windows)]
            studio: Default::default(),
            showcase: super::showcase::Showcase::from_env(),
        }
    }

    /// Startet eine Analyse im Hintergrund; Ergebnis erscheint im Ergebnisbereich.
    pub fn analyze(&mut self, title: impl Into<String>, job: impl FnOnce() -> Result<Vec<AnalysisOutput>> + Send + 'static) {
        let Some(data) = self.state.active_data() else { return };
        let revision = data.revision.clone();
        self.spawn_analysis(title, move || Ok(Output::Results { revision, items: job()? }));
    }

    pub fn spawn_analysis(&mut self, title: impl Into<String>, job: impl FnOnce() -> Result<Output> + Send + 'static) {
        self.state.invalidate_analysis();
        self.state.last_analysis_job = Some(self.worker.spawn(&self.ctx, title, job));
    }

    pub fn spawn(&mut self, title: impl Into<String>, job: impl FnOnce() -> Result<Output> + Send + 'static) {
        self.worker.spawn(&self.ctx, title, job);
    }

    pub fn open_dialog(&mut self) {
        if let Some(paths) = rfd::FileDialog::new()
            .set_title(tr!("Messdaten öffnen", "Open measurement data"))
            .add_filter(
                tr!("Alle unterstützten", "All supported files"),
                &[
                    "raw", "dat", "csv", "txt", "tsv", "asc", "xlsx", "xlsm", "xls", "xlsb", "ods", "json", "h5", "hdf5", "hdf", "parquet", "wav",
                ],
            )
            .add_filter("imc RAW / FAMOS / IMC3", &["raw", "dat"])
            .add_filter("HDF5 / JSON / Parquet", &["h5", "hdf5", "hdf", "json", "parquet"])
            .add_filter("Text/CSV", &["csv", "txt", "tsv", "asc"])
            .add_filter("Excel", &["xlsx", "xlsm", "xls", "xlsb", "ods"])
            .add_filter("WAV", &["wav"])
            .pick_files()
        {
            for p in paths {
                self.load_path(p);
            }
        }
    }

    pub fn load_path(&mut self, path: PathBuf) {
        let name = path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        self.spawn(tr_fmt!("Lade {name}", "Loading {name}"), move || {
            let data = match io::load(&path)? {
                Loaded::Dataset(ds, reports) => LoadedData {
                    path,
                    ds: Arc::new(ds),
                    revision: Arc::new(()),
                    reports,
                    table: None,
                    table_cfg: Default::default(),
                },
                Loaded::Table(t) => {
                    let mut cfg = t.suggest_config();
                    let ds = match t.to_dataset(&cfg) {
                        Err(error) if cfg.time_column.is_some() => {
                            cfg.time_column = None;
                            let mut ds = t.to_dataset(&cfg).map_err(|_| error)?;
                            ds.notes.push(
                                tr!(
                                    "Warnung: Die vorgeschlagene Zeitspalte ergab keine auswertbaren Kanäle. Bitte die Zeitachse prüfen.",
                                    "Warning: The suggested time column produced no usable channels. Check the time axis."
                                )
                                .into(),
                            );
                            ds
                        }
                        result => result?,
                    };
                    LoadedData {
                        path,
                        ds: Arc::new(ds),
                        revision: Arc::new(()),
                        reports: vec![],
                        table: Some(Arc::new(t)),
                        table_cfg: cfg,
                    }
                }
            };
            Ok(Output::Loaded(Box::new(data)))
        });
    }

    pub fn load_demo(&mut self) {
        self.spawn(tr!("Beispielmessung laden", "Load sample data"), || {
            Ok(Output::Loaded(Box::new(LoadedData::demo()?)))
        });
    }

    fn preview_imc3(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .set_title(tr!("Strukturierte IMC3-Aufnahme auswählen", "Select a structured IMC3 recording"))
            .add_filter("IMC3 RAW / DAT", &["raw", "dat"])
            .pick_file()
        else {
            return;
        };
        self.requested_imc3_preview = Some(path.clone());
        self.import_selection = None;
        self.spawn(tr!("IMC3-Kanalindex lesen", "Reading IMC3 channel index"), move || {
            let rows = io::imc3::preview_file(&path)?;
            Ok(Output::Imc3Preview(path, rows))
        });
    }

    fn import_imc3_selection(&mut self, choice: super::selective_import::ImportSelection) {
        self.spawn(tr!("IMC3-Auswahl laden", "Loading IMC3 selection"), move || {
            let (ds, reports) = io::imc3::read_selected_file(&choice.path, &choice.names, choice.time_window_s)?;
            Ok(Output::Loaded(Box::new(LoadedData {
                path: choice.path,
                ds: Arc::new(ds),
                revision: Arc::new(()),
                reports,
                table: None,
                table_cfg: Default::default(),
            })))
        });
    }

    fn handle_finished(&mut self) {
        for f in self.worker.poll() {
            let took = if f.seconds >= 0.5 {
                format!(" ({} s)", fmt_num((f.seconds * 10.0).round() / 10.0))
            } else {
                String::new()
            };
            match f.result {
                Ok(Output::Imc3Preview(path, rows)) => {
                    if self.requested_imc3_preview.as_ref() == Some(&path) {
                        self.requested_imc3_preview = None;
                        self.import_selection = Some(super::selective_import::ImportDialog::new(path, rows));
                    }
                }
                Ok(Output::Results { revision, items: r }) => {
                    if !self.accepts_analysis(f.job_id, &revision) {
                        continue;
                    }
                    let n = r.len();
                    self.state.set_results(r);
                    self.textures.clear();
                    self.state.log(
                        LogLevel::Info,
                        tr_fmt!(
                            "{} fertig{took} – {n} {}",
                            "{} finished{took} – {n} {}",
                            f.title,
                            if n == 1 { tr!("Ergebnis", "result") } else { tr!("Ergebnisse", "results") }
                        ),
                    );
                }
                Ok(Output::Loaded(d)) => {
                    let ds = &d.ds;
                    self.state.log(
                        LogLevel::Info,
                        tr_fmt!(
                            "Geladen{took}: {} – {} ({} {})",
                            "Loaded{took}: {} – {} ({} {})",
                            d.path.file_name().unwrap_or_default().to_string_lossy(),
                            ds.format,
                            ds.channels.len(),
                            if ds.channels.len() == 1 {
                                tr!("Kanal", "channel")
                            } else {
                                tr!("Kanäle", "channels")
                            }
                        ),
                    );
                    for n in ds.notes.iter().filter(|n| {
                        ["Warn", "Achtung", "übersprungen", "angenommen", "skipped", "assumed"]
                            .iter()
                            .any(|marker| n.contains(marker))
                    }) {
                        self.state.log(LogLevel::Warn, n.clone());
                    }
                    self.state.files.push(*d);
                    self.state.select_file(self.state.files.len() - 1);
                    self.state.tab = Tab::Data;
                }
                Ok(Output::TableConverted { revision, config, dataset }) => {
                    if self.state.apply_table(&revision, &config, *dataset) {
                        self.state.log(LogLevel::Info, tr!("Tabellenzeitachse übernommen", "Applied table time axis"));
                    }
                }
                Ok(Output::NewChannel { revision, channel, result }) => {
                    let Some(name) = self.state.append_channel(&revision, *channel) else {
                        self.state.log(
                            LogLevel::Warn,
                            tr_fmt!(
                                "{}: Quelldaten wurden geschlossen oder geändert",
                                "{}: source data was closed or changed",
                                f.title
                            ),
                        );
                        continue;
                    };
                    self.state
                        .log(LogLevel::Info, tr_fmt!("Neuer Kanal „{name}“ angelegt{took}", "Created channel “{name}”{took}"));
                    if let Some(r) = result
                        && self.accepts_analysis(f.job_id, &revision)
                    {
                        self.state.set_results(vec![r]);
                        self.textures.clear();
                    }
                }
                Ok(Output::ReportPreview(text)) => self.state.report_preview = Some(text),
                Ok(Output::Exported(p)) => {
                    self.acceptance.finished_export(&f.title, &p);
                    self.state.log(LogLevel::Info, tr_fmt!("Gespeichert{took}: {}", "Saved{took}: {}", p.display()));
                }
                Ok(Output::TestEvaluated(report)) => {
                    self.acceptance.finished_evaluation(report);
                    self.state.log(LogLevel::Info, tr_fmt!("{} fertig{took}", "{} finished{took}", f.title));
                }
                Err(e) => {
                    let error = format!("{}: {e:#}", f.title);
                    self.acceptance.failed(&f.title, &error);
                    self.state.log(LogLevel::Error, error);
                }
            }
        }
    }

    fn accepts_analysis(&self, job_id: u64, revision: &Arc<()>) -> bool {
        is_current_analysis(
            self.state.last_analysis_job,
            self.state.active_data().map(|data| &data.revision),
            job_id,
            revision,
        )
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("SCIENTIFIC IMC").strong().size(17.0).color(egui::Color32::from_rgb(0, 83, 166)));
            ui.separator();
            if ui.button(tr!("Datei öffnen …", "Open file …")).clicked() {
                self.open_dialog();
            }
            ui.menu_button(tr!("Datei", "File"), |ui| {
                if ui.button(tr!("Prüfprofile …", "Test profiles …")).clicked() {
                    self.acceptance.open = true;
                    ui.close();
                }
                if ui.button(tr!("Lokale Messdatenvorschau …", "Local measurement preview …")).clicked() {
                    self.preview.open = true;
                    ui.close();
                }
                if ui.button(tr!("IMC3 selektiv öffnen …", "Open selected IMC3 channels …")).clicked() {
                    self.preview_imc3();
                    ui.close();
                }
                #[cfg(windows)]
                if ui.button(tr!("imc STUDIO-Experiment starten …", "Launch imc STUDIO experiment …")).clicked() {
                    self.studio.open = true;
                    ui.close();
                }
                if ui.button(tr!("Beispielmessung", "Sample measurement")).clicked() {
                    self.load_demo();
                    ui.close();
                }
                if ui.button(tr!("Bericht öffnen", "Open report")).clicked() {
                    self.state.tab = Tab::Report;
                    ui.close();
                }
                if let Some(i) = self.state.active
                    && ui.button(tr!("Aktuelle Messung schließen", "Close current measurement")).clicked()
                {
                    self.state.close_file(i);
                    ui.close();
                }
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.weak(format!("v{APP_VERSION}"));
                self.language_picker(ui);
                ui.menu_button(tr!("Ansicht", "View"), |ui| {
                    egui::widgets::global_theme_preference_buttons(ui);
                    ui.checkbox(&mut self.state.compact_results, tr!("Tabellen einklappen", "Collapse tables"));
                });
            });
        });
    }

    fn language_picker(&mut self, ui: &mut egui::Ui) {
        let current = Language::current();
        let mut selected = current;
        egui::ComboBox::from_id_salt("language")
            .selected_text(tr!("Deutsch", "English"))
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut selected, Language::German, "Deutsch");
                ui.selectable_value(&mut selected, Language::English, "English");
            })
            .response
            .on_hover_text(tr!("Sprache", "Language"));
        if selected != current {
            let uses_default_title = self.state.meta.title == tr!("Messbericht", "Measurement report");
            let uses_default_channel_name = self.state.p.calc_name == tr!("Rechenkanal", "Calculated channel");
            let default_calibration_name = tr!("Kalibrierung Sensor", "Sensor calibration");
            selected.set();
            if let Some(date) = reformat_report_date(&self.state.meta.date, current, selected) {
                self.state.meta.date = date;
            }
            if uses_default_title {
                self.state.meta.title = tr!("Messbericht", "Measurement report").into();
            }
            if uses_default_channel_name {
                self.state.p.calc_name = tr!("Rechenkanal", "Calculated channel").into();
            }
            for entry in &mut self.state.p.type_b {
                if entry.name == default_calibration_name {
                    entry.name = tr!("Kalibrierung Sensor", "Sensor calibration").into();
                }
            }
            self.state.log(
                LogLevel::Info,
                tr!(
                    "Sprache geändert. Vorhandene Ergebnisse behalten ihre Sprache.",
                    "Language changed. Existing results keep their original language."
                ),
            );
        }
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if self.worker.busy() {
                ui.spinner();
                ui.label(self.worker.running.join(" · "));
                ui.separator();
            }
            if let Some(l) = self.state.log.last() {
                let c = match l.level {
                    LogLevel::Info => ui.visuals().text_color(),
                    LogLevel::Warn => egui::Color32::from_rgb(200, 140, 0),
                    LogLevel::Error => egui::Color32::from_rgb(210, 50, 50),
                };
                ui.label(RichText::new(format!("{}  {}", l.time, l.text)).color(c));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.toggle_value(&mut self.show_log, tr!("Protokoll", "Log"));
            });
        });
        if self.show_log {
            egui::ScrollArea::vertical().max_height(160.0).stick_to_bottom(true).show(ui, |ui| {
                for l in &self.state.log {
                    let c = match l.level {
                        LogLevel::Info => ui.visuals().weak_text_color(),
                        LogLevel::Warn => egui::Color32::from_rgb(200, 140, 0),
                        LogLevel::Error => egui::Color32::from_rgb(210, 50, 50),
                    };
                    ui.label(RichText::new(format!("{}  {}", l.time, l.text)).color(c).monospace());
                }
            });
        }
    }

    fn side_panel(&mut self, ui: &mut egui::Ui) {
        let st = &mut self.state;
        ui.strong(tr!("MESSUNGEN", "MEASUREMENTS"));
        let mut close = None;
        let mut select = None;
        egui::ScrollArea::vertical().id_salt("measurement-list").max_height(140.0).show(ui, |ui| {
            for (i, file) in st.files.iter().enumerate() {
                let name = file.path.file_name().unwrap_or_default().to_string_lossy();
                ui.horizontal(|ui| {
                    if ui
                        .selectable_label(st.active == Some(i), name)
                        .on_hover_text(file.path.display().to_string())
                        .clicked()
                        && st.active != Some(i)
                    {
                        select = Some(i);
                    }
                    if ui.small_button("×").on_hover_text(tr!("Schließen", "Close")).clicked() {
                        close = Some(i);
                    }
                });
            }
        });
        if let Some(i) = select {
            st.select_file(i);
        }
        if let Some(i) = close {
            st.close_file(i);
        }
        st.sync_selection();
        let Some(ds) = st.dataset() else {
            ui.weak(tr!("Dateien hierher ziehen", "Drop files here"));
            return;
        };
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            ui.strong(tr!("KANÄLE", "CHANNELS"));
            ui.weak(ds.channels.len().to_string());
        });
        ui.add(
            egui::TextEdit::singleline(&mut st.channel_search)
                .hint_text(tr!("Kanal suchen …", "Find channel …"))
                .desired_width(ui.available_width()),
        );
        ui.horizontal(|ui| {
            if ui.small_button(tr!("Alle", "All")).clicked() {
                st.checked.fill(true);
            }
            if ui.small_button(tr!("Keine", "None")).clicked() {
                st.checked.fill(false);
            }
            ui.weak(tr!("✓ Kurve · X Referenz", "✓ Plot · X reference"));
        });
        let search = st.channel_search.to_lowercase();
        let mut groups = std::collections::BTreeMap::<i64, Vec<usize>>::new();
        for (i, ch) in ds.channels.iter().enumerate() {
            if search.is_empty() || ch.name.to_lowercase().contains(&search) {
                groups.entry(ch.metadata.group).or_default().push(i);
            }
        }
        egui::ScrollArea::vertical()
            .id_salt("channel-tree")
            .max_height((ui.available_height() - 170.0).max(130.0))
            .show(ui, |ui| {
                for (group, indices) in groups {
                    let group_name = ds.metadata.groups.get(&group).map(|g| g.name.as_str()).unwrap_or("");
                    let render = |ui: &mut egui::Ui| {
                        for i in indices {
                            let ch = &ds.channels[i];
                            ui.horizontal(|ui| {
                                ui.colored_label(super::curve::COLORS[i % super::curve::COLORS.len()], "━");
                                if let Some(checked) = st.checked.get_mut(i) {
                                    ui.checkbox(checked, "");
                                }
                                if ui
                                    .selectable_label(st.primary == i, &ch.name)
                                    .on_hover_text(format!("{}\n{}", ch.label(), ch.comment))
                                    .clicked()
                                {
                                    st.select_primary(i);
                                    st.checked.fill(false);
                                    if let Some(c) = st.checked.get_mut(i) {
                                        *c = true;
                                    }
                                }
                                if ui
                                    .selectable_label(st.secondary == i, "X")
                                    .on_hover_text(tr!("Als X-/Zweitkanal verwenden", "Use as X/secondary channel"))
                                    .clicked()
                                {
                                    st.select_secondary(i);
                                }
                            });
                        }
                    };
                    if group_name.is_empty() {
                        render(ui);
                    } else {
                        egui::CollapsingHeader::new(group_name)
                            .id_salt(("group", group))
                            .default_open(true)
                            .show(ui, render);
                    }
                }
            });
        ui.separator();
        if let Some(ch) = ds.channels.get(st.primary) {
            ui.strong(&ch.name);
            ui.label(format!(
                "{} · {}",
                ch.unit,
                ch.sample_rate()
                    .map(|f| format!("{} Hz", fmt_num(f)))
                    .unwrap_or_else(|| tr!("Zeitbasis unbekannt", "Unknown time base").into())
            ));
            if let Some(x) = ds.channels.get(st.secondary) {
                ui.weak(format!("X: {} [{}]", x.name, x.unit));
            }
            egui::CollapsingHeader::new(tr!("Kanaldetails", "Channel details")).show(ui, |ui| {
                ui.label(format!("{} {}", ch.len(), tr!("Messwerte", "samples")));
                ui.label(format!("{} {}", fmt_num(ch.duration()), ch.x_unit));
                if let Some(t) = &ch.metadata.trigger_time {
                    ui.label(t);
                }
                if !ch.comment.is_empty() {
                    ui.label(&ch.comment);
                }
                let rate = st.fs_override();
                ui.checkbox(&mut st.fs_override_on, tr!("Abtastrate manuell", "Manual sample rate"));
                if st.fs_override_on {
                    ui.add(egui::DragValue::new(&mut st.fs_override).range(0.001..=1e9).suffix(" Hz"));
                }
                if st.fs_override() != rate {
                    st.invalidate_analysis();
                }
            });
        }
    }
}

fn is_current_analysis(latest: Option<u64>, current_revision: Option<&Arc<()>>, id: u64, revision: &Arc<()>) -> bool {
    latest == Some(id) && current_revision.is_some_and(|current| Arc::ptr_eq(current, revision))
}

fn reformat_report_date(date: &str, from: Language, to: Language) -> Option<String> {
    let format = |language| match language {
        Language::German => "%d.%m.%Y",
        Language::English => "%Y-%m-%d",
    };
    chrono::NaiveDate::parse_from_str(date, format(from))
        .ok()
        .map(|value| value.format(format(to)).to_string())
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.ctx = ui.ctx().clone();
        self.handle_finished();

        let dropped: Vec<PathBuf> = ui.ctx().input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        for p in dropped {
            self.load_path(p);
        }

        egui::Panel::top("toolbar").show(ui, |ui| {
            ui.add_space(3.0);
            self.toolbar(ui);
            ui.add_space(2.0);
        });
        egui::Panel::bottom("status").show(ui, |ui| self.status_bar(ui));
        egui::Panel::left("side").resizable(true).default_size(255.0).show(ui, |ui| {
            egui::ScrollArea::vertical().id_salt("side-scroll").show(ui, |ui| self.side_panel(ui));
        });
        egui::CentralPanel::default().show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                if !matches!(self.state.tab, Tab::Data | Tab::Report) {
                    self.state.analysis_tab = self.state.tab;
                }
                if ui
                    .selectable_label(self.state.tab == Tab::Data, RichText::new(tr!("Messdaten", "Measurements")).size(16.0))
                    .clicked()
                {
                    self.state.tab = Tab::Data;
                }
                if ui
                    .selectable_label(
                        !matches!(self.state.tab, Tab::Data | Tab::Report),
                        RichText::new(tr!("Auswertung", "Analysis")).size(16.0),
                    )
                    .clicked()
                {
                    self.state.tab = self.state.analysis_tab;
                }
                if ui
                    .selectable_label(
                        self.state.tab == Tab::Report,
                        RichText::new(tr_fmt!("Bericht ({})", "Report ({})", self.state.report.len())).size(16.0),
                    )
                    .clicked()
                {
                    self.state.tab = Tab::Report;
                }
                if !matches!(self.state.tab, Tab::Data | Tab::Report) {
                    ui.separator();
                    egui::ComboBox::from_id_salt("analysis-category")
                        .selected_text(self.state.tab.name())
                        .show_ui(ui, |ui| {
                            for t in Tab::ALL.into_iter().filter(|t| !matches!(t, Tab::Data | Tab::Report)) {
                                ui.selectable_value(&mut self.state.tab, t, t.name());
                            }
                        });
                }
                if self.state.tab == Tab::Data && self.state.active.is_some() {
                    ui.separator();
                    if ui.button(tr!("Stromstoß / Peak", "Current pulse / peak")).clicked() {
                        self.state.tab = Tab::Electrical;
                        tabs::run_pulse(self);
                    }
                    if ui.button(tr!("Kennlinie / XY", "Power curve / XY")).clicked() {
                        self.state.tab = Tab::Electrical;
                        tabs::run_curve(self);
                    }
                }
            });
            ui.separator();
            tabs::show(ui, self);
        });

        #[cfg(windows)]
        self.studio.show(ui.ctx());
        self.acceptance.show(ui.ctx(), &mut self.worker);
        self.preview.show(ui.ctx());
        if let Some(dialog) = &mut self.import_selection {
            let (open, selection) = dialog.show(ui.ctx());
            if !open {
                self.import_selection = None;
            }
            if let Some(selection) = selection {
                self.import_imc3_selection(selection);
            }
        }

        // Hinweis beim Ziehen von Dateien über das Fenster
        if ui.ctx().input(|i| !i.raw.hovered_files.is_empty()) {
            let screen = ui.ctx().content_rect();
            let painter = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("drop")));
            painter.rect_filled(screen, 0.0, egui::Color32::from_black_alpha(150));
            painter.text(
                screen.center(),
                egui::Align2::CENTER_CENTER,
                tr!("Datei loslassen zum Laden", "Drop file to load it"),
                egui::FontId::proportional(28.0),
                egui::Color32::WHITE,
            );
        }

        if self.state.results.is_empty() {
            self.textures.clear();
        }
        // Nur mit SUITE_SCREENSHOTS: automatische Bildschirmfotos für die Doku
        let ctx = ui.ctx().clone();
        super::showcase::tick(self, &ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_the_latest_analysis_for_the_active_revision() {
        let active = Arc::new(());
        let other = Arc::new(());
        assert!(is_current_analysis(Some(8), Some(&active), 8, &active));
        assert!(!is_current_analysis(Some(8), Some(&active), 7, &active));
        assert!(!is_current_analysis(Some(8), Some(&active), 8, &other));
        assert!(!is_current_analysis(Some(8), None, 8, &active));
    }

    #[test]
    fn changing_language_formats_report_dates_without_replacing_custom_text() {
        assert_eq!(
            reformat_report_date("08.12.2026", Language::German, Language::English).as_deref(),
            Some("2026-12-08")
        );
        assert_eq!(
            reformat_report_date("2026-12-08", Language::English, Language::German).as_deref(),
            Some("08.12.2026")
        );
        assert_eq!(reformat_report_date("Calibration week", Language::English, Language::German), None);
    }
}
