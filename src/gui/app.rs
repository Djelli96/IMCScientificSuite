//! Hauptfenster: Werkzeugleiste, Datei-/Kanal-Leiste, Register und Statuszeile.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use eframe::egui::{self, RichText};

use super::plot_view::Textures;
use super::source::{AnalysisContext, AnalysisInput, Parameter, manual_rate_note};
use super::state::{AppState, LoadedData, LogLevel, Tab, WorkMark};
use super::tabs;
use super::worker::{Output, Worker};
use crate::analysis::Signal;
use crate::data::{Channel, Dataset};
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
    imports: HashMap<u64, ImportRequest>,
    confirm_close: bool,
    /// Beenden ohne Rückfrage zum Bericht
    pub(super) close_confirmed: bool,
    #[cfg(windows)]
    studio: super::studio::StudioDialog,
    pub(super) showcase: Option<super::showcase::Showcase>,
}

/// Arbeitsstand bei der Anforderung eines Imports: Nur wenn seitdem nichts geschehen ist,
/// wechselt die Anzeige zur neuen Datei.
struct ImportRequest {
    mark: WorkMark,
    select: bool,
}

/// Höchstens so viele Importwarnungen einzeln ins Protokoll (es fasst 500 Zeilen).
const LOGGED_WARNINGS: usize = 50;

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
            showcase: super::showcase::Showcase::from_env(),
            ..Self::with_state(ctx, state)
        }
    }

    fn with_state(ctx: egui::Context, state: AppState) -> Self {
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
            imports: HashMap::new(),
            confirm_close: false,
            close_confirmed: false,
            #[cfg(windows)]
            studio: Default::default(),
            showcase: None,
        }
    }

    #[cfg(test)]
    pub(super) fn for_test() -> Self {
        Self::with_state(egui::Context::default(), AppState::default())
    }

    /// Wartet auf alle Hintergrundjobs und übernimmt ihre Ergebnisse.
    #[cfg(test)]
    pub(super) fn finish_jobs(&mut self) {
        while self.worker.busy() {
            std::thread::sleep(std::time::Duration::from_millis(1));
            self.handle_finished();
        }
    }

    /// Startet eine Analyse im Hintergrund; Ergebnis erscheint im Ergebnisbereich.
    /// `used` und `parameters` dokumentieren Eingangskanäle und Einstellungen im Ergebnis.
    pub fn analyze(
        &mut self,
        title: impl Into<String>,
        used: &[usize],
        parameters: Vec<Parameter>,
        job: impl FnOnce(&AnalysisInput) -> Result<Vec<AnalysisOutput>> + Send + 'static,
    ) {
        let Some(input) = self.state.analysis_input() else { return };
        self.analyze_input(title, input, used, parameters, job);
    }

    /// Wie [`App::analyze`], jedoch mit angepassten Eingangsdaten.
    pub fn analyze_input(
        &mut self,
        title: impl Into<String>,
        input: AnalysisInput,
        used: &[usize],
        parameters: Vec<Parameter>,
        job: impl FnOnce(&AnalysisInput) -> Result<Vec<AnalysisOutput>> + Send + 'static,
    ) {
        let Some(data) = self.state.active_data() else { return };
        let revision = data.revision.clone();
        let context = AnalysisContext::new(data, input, used, parameters);
        self.spawn_analysis(title, move || {
            let mut items = job(&context.input)?;
            let source = context.document(&mut items);
            Ok(Output::Results { revision, items, source })
        });
    }

    /// Analyse des Hauptkanals als äquidistantes Signal.
    pub fn analyze_primary(
        &mut self,
        title: impl Into<String>,
        parameters: Vec<Parameter>,
        job: impl FnOnce(Signal) -> Result<Vec<AnalysisOutput>> + Send + 'static,
    ) {
        let index = self.state.primary;
        self.analyze(title, &[index], parameters, move |input| job(input.signal(index)?));
    }

    /// Berechnet einen neuen Kanal der aktiven Messung, wahlweise mit Ergebnisbericht.
    pub fn derive_channel(
        &mut self,
        title: impl Into<String>,
        parameters: Vec<Parameter>,
        job: impl FnOnce(&AnalysisInput) -> Result<(Channel, Option<AnalysisOutput>)> + Send + 'static,
    ) {
        let Some(data) = self.state.active_data() else { return };
        let Some(input) = self.state.analysis_input() else { return };
        let revision = data.revision.clone();
        let mut context = AnalysisContext::new(data, input, &[self.state.primary], parameters);
        self.spawn_analysis(title, move || {
            let (mut channel, mut result) = job(&context.input)?;
            context.use_inputs_of(&channel);
            if let Some((rate, _)) = context.manual_rate() {
                channel.comment = format!("{}; {}", channel.comment, manual_rate_note(rate));
                channel.metadata.properties.insert("manual_sample_rate_hz".into(), rate.to_string());
            }
            let source = context.document(result.as_mut_slice());
            Ok(Output::NewChannel {
                revision,
                channel: Box::new(channel),
                result,
                source,
            })
        });
    }

    /// Das bisherige Ergebnis bleibt sichtbar, bis das neue vorliegt.
    fn spawn_analysis(&mut self, title: impl Into<String>, job: impl FnOnce() -> Result<Output> + Send + 'static) {
        self.state.analysis_error = None;
        self.state.last_analysis_job = Some(self.worker.spawn(&self.ctx, title, job));
    }

    pub fn spawn(&mut self, title: impl Into<String>, job: impl FnOnce() -> Result<Output> + Send + 'static) {
        self.worker.spawn(&self.ctx, title, job);
    }

    /// Reiht einen Import ein. `select` nur für die erste von mehreren gemeinsam geöffneten Dateien.
    fn spawn_import(&mut self, title: impl Into<String>, select: bool, job: impl FnOnce() -> Result<LoadedData> + Send + 'static) {
        let request = ImportRequest {
            mark: self.state.work_mark(),
            select,
        };
        let id = self.worker.enqueue_import(&self.ctx, title, move || Ok(Output::Loaded(Box::new(job()?))));
        self.imports.insert(id, request);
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
            self.load_paths(paths);
        }
    }

    pub fn load_paths(&mut self, paths: Vec<PathBuf>) {
        for (number, path) in paths.into_iter().enumerate() {
            self.load_path(path, number == 0);
        }
    }

    fn load_path(&mut self, path: PathBuf, select: bool) {
        let name = path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        self.spawn_import(tr_fmt!("Lade {name}", "Loading {name}"), select, move || {
            Ok(match io::load(&path)? {
                Loaded::Dataset(ds, reports) => LoadedData::new(path, ds, reports),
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
                    let mut data = LoadedData::new(path, ds, vec![]);
                    data.table = Some(Arc::new(t));
                    data.table_cfg = cfg;
                    data
                }
            })
        });
    }

    pub fn load_demo(&mut self) {
        self.spawn_import(tr!("Beispielmessung laden", "Load sample data"), true, LoadedData::demo);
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
        self.spawn_import(tr!("IMC3-Auswahl laden", "Loading IMC3 selection"), true, move || {
            let (ds, reports) = io::imc3::read_selected_file(&choice.path, &choice.names, choice.time_window_s)?;
            Ok(LoadedData::new(choice.path, ds, reports))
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
                Ok(Output::Results { revision, items: r, source }) => {
                    if !self.accepts_analysis(f.job_id, &revision) {
                        continue;
                    }
                    let n = r.len();
                    self.state.last_analysis_job = None;
                    self.state.set_results(r, &source);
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
                Ok(Output::Loaded(mut data)) => {
                    data.import_id = f.job_id;
                    self.finish_import(f.job_id, *data, &took);
                }
                Ok(Output::TableConverted { revision, config, dataset }) => {
                    if self.state.apply_table(&revision, &config, *dataset) {
                        self.state.log(LogLevel::Info, tr!("Tabellenzeitachse übernommen", "Applied table time axis"));
                    }
                }
                Ok(Output::NewChannel {
                    revision,
                    channel,
                    result,
                    source,
                }) => {
                    let accepted = self.accepts_analysis(f.job_id, &revision);
                    if self.state.last_analysis_job == Some(f.job_id) {
                        self.state.last_analysis_job = None;
                    }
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
                        && accepted
                    {
                        self.state.set_results(vec![r], &source);
                        self.textures.clear();
                    }
                }
                Ok(Output::ReportPreview(text)) => self.state.report_preview = Some(text),
                Ok(Output::Exported(p)) => {
                    self.acceptance.finished_export(&f.title, &p);
                    self.state.log(LogLevel::Info, tr_fmt!("Gespeichert{took}: {}", "Saved{took}: {}", p.display()));
                }
                Ok(Output::ReportExported { path, version }) => {
                    self.state.report_exported(version);
                    self.state
                        .log(LogLevel::Info, tr_fmt!("Gespeichert{took}: {}", "Saved{took}: {}", path.display()));
                }
                Ok(Output::TestEvaluated(report)) => {
                    self.acceptance.finished_evaluation(report);
                    self.state.log(LogLevel::Info, tr_fmt!("{} fertig{took}", "{} finished{took}", f.title));
                }
                Err(e) => {
                    let error = format!("{}: {e:#}", f.title);
                    self.acceptance.failed(&f.title, &error);
                    self.imports.remove(&f.job_id);
                    if self.state.last_analysis_job == Some(f.job_id) {
                        self.state.last_analysis_job = None;
                        self.state.fail_analysis(error);
                    } else {
                        self.state.log(LogLevel::Error, error);
                    }
                }
            }
        }
    }

    fn finish_import(&mut self, job_id: u64, data: LoadedData, took: &str) {
        let name = data.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        self.state.log(
            LogLevel::Info,
            tr_fmt!(
                "Geladen{took}: {name} – {} ({} {})",
                "Loaded{took}: {name} – {} ({} {})",
                data.ds.format,
                data.ds.channels.len(),
                if data.ds.channels.len() == 1 {
                    tr!("Kanal", "channel")
                } else {
                    tr!("Kanäle", "channels")
                }
            ),
        );
        self.log_import_warnings(&data.ds);

        let before = self.state.work_mark();
        let select = self
            .imports
            .remove(&job_id)
            .is_some_and(|request| request.select && request.mark == before && before.is_idle());
        let had_file = self.state.active.is_some();
        self.state.insert_file(data, select);
        if select || !had_file {
            self.state.tab = Tab::Data;
            // Weitere gleichzeitig angeforderte Dateien vergleichen mit dem neuen Stand.
            for request in self.imports.values_mut().filter(|request| request.mark == before) {
                request.mark = self.state.work_mark();
            }
        } else {
            self.state.log(
                LogLevel::Info,
                tr_fmt!(
                    "{name} steht links in der Liste bereit. Die aktuelle Messung bleibt ausgewählt.",
                    "{name} is available in the list on the left. The current measurement stays selected."
                ),
            );
        }
    }

    fn log_import_warnings(&mut self, ds: &Dataset) {
        let warnings = &ds.metadata.import_warnings;
        // Ältere Hinweise ohne Warnkennung nur bei eindeutigem Wortlaut.
        let notes = ds.notes.iter().filter(|note| {
            !warnings.contains(note)
                && ["Warn", "Achtung", "übersprungen", "ausgelassen", "angenommen", "skipped", "assumed"]
                    .iter()
                    .any(|marker| note.contains(marker))
        });
        let total = warnings.len();
        for warning in warnings.iter().take(LOGGED_WARNINGS).chain(notes.take(LOGGED_WARNINGS)) {
            self.state.log(LogLevel::Warn, warning.clone());
        }
        if total > 0 {
            self.state.log(
                LogLevel::Warn,
                tr_fmt!(
                    "{total} Importwarnungen – Einzelheiten unter Messdaten",
                    "{total} import warnings – see Measurements for details"
                ),
            );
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
                let waiting = self.worker.waiting_imports();
                if waiting > 0 {
                    ui.weak(tr_fmt!("{waiting} Dateien warten", "{waiting} files waiting"));
                }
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
        let Some((ds, revision)) = st.active_data().map(|data| (data.ds.clone(), data.revision.clone())) else {
            ui.weak(tr!("Dateien hierher ziehen", "Drop files here"));
            return;
        };
        self.curve_cache.select(&revision);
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
                                ui.colored_label(super::curve::channel_color(i), "━");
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
                self.curve_cache
                    .sample_rate(st.primary, ch)
                    .map(|f| format!("{} Hz", fmt_num(f)))
                    .unwrap_or_else(|| tr!("Zeitbasis unbekannt", "Unknown time base").into())
            ));
            if let Some(rate) = st.fs_override() {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    tr_fmt!("Manuelle Abtastrate: {} Hz", "Manual sample rate: {} Hz", fmt_num(rate)),
                );
            }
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
                ui.checkbox(&mut st.fs_override_on, tr!("Abtastrate manuell", "Manual sample rate"))
                    .on_hover_text(tr!(
                        "Gilt in allen Auswertungen für diesen Kanal und alle Kanäle mit demselben Zeitraster. Kurvenansicht und Datenexport zeigen die Zeitachse der Datei.",
                        "Applies to this channel and every channel with the same time grid in all analyses. The curve view and data export keep the time axis of the file."
                    ));
                if st.fs_override_on {
                    ui.add(super::number::drag(&mut st.fs_override).range(0.001..=1e9).suffix(" Hz"));
                }
                if st.fs_override() != rate {
                    st.invalidate_analysis();
                }
            });
        }
    }
}

impl App {
    /// Hält das Schließen an, solange der Bericht nicht exportierte Abschnitte enthält.
    fn check_close(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.viewport().close_requested()) && !self.close_confirmed && self.state.report_unsaved() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.confirm_close = true;
        }
        if !self.confirm_close {
            return;
        }
        let response = egui::Modal::new(egui::Id::unique("confirm-close")).show(ctx, |ui| {
            ui.set_max_width(440.0);
            ui.heading(tr!("Bericht nicht gespeichert", "Report not saved"));
            ui.label(tr_fmt!(
                "Der Bericht enthält {} Abschnitte mit Änderungen seit dem letzten Export. Beim Beenden gehen sie verloren.",
                "The report contains {} sections with changes since the last export. They are lost when the program closes.",
                self.state.report.len()
            ));
            ui.horizontal(|ui| {
                if ui.button(tr!("Zum Bericht", "Go to report")).clicked() {
                    self.state.tab = Tab::Report;
                    ui.close();
                }
                if ui.button(tr!("Abbrechen", "Cancel")).clicked() {
                    ui.close();
                }
                if ui.button(tr!("Ohne Speichern beenden", "Close without saving")).clicked() {
                    self.close_confirmed = true;
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                    ui.close();
                }
            });
        });
        if response.should_close() {
            self.confirm_close = false;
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
        self.load_paths(dropped);
        self.check_close(ui.ctx());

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
    use crate::data::XAxis;
    use crate::report::Value;
    use std::f64::consts::PI;

    fn channel(name: &str, unit: &str, rate: f64, values: Vec<f64>) -> Channel {
        Channel {
            name: name.into(),
            unit: unit.into(),
            comment: String::new(),
            values,
            x: XAxis::Uniform { dx: rate.recip(), x0: 0.0 },
            x_is_time: true,
            x_unit: "s".into(),
            source_x_unit: "s".into(),
            metadata: Default::default(),
        }
    }

    fn open(app: &mut App, name: &str, channels: Vec<Channel>) {
        let ds = Dataset {
            source: name.into(),
            channels,
            ..Default::default()
        };
        let mut data = LoadedData::new(name.into(), ds, vec![]);
        data.import_id = app.state.files.len() as u64;
        app.state.insert_file(data, true);
    }

    fn sine(frequency: f64, rate: f64, amplitude: f64, phase: f64) -> Vec<f64> {
        (0..20_000)
            .map(|i| amplitude * (2.0 * PI * frequency * i as f64 / rate + phase).sin())
            .collect()
    }

    fn value(app: &App, result: usize, label: &str) -> f64 {
        let rows = app.state.results[result].output.tables.iter().flat_map(|table| &table.rows);
        rows.filter(|row| row[0] == Value::Text(label.into()))
            .find_map(|row| if let Value::Num(v) = row[1] { Some(v) } else { None })
            .unwrap_or_else(|| panic!("{label}: {}", app.state.results[result].output.to_text()))
    }

    fn text(app: &App) -> String {
        app.state.results[0].output.to_text()
    }

    /// Die Datei nennt 1 kHz, tatsächlich wurde mit 10 kHz aufgezeichnet.
    fn app_with_wrong_file_rate() -> App {
        let mut app = App::for_test();
        let (u, i) = (sine(50.0, 10_000.0, 325.0, 0.0), sine(50.0, 10_000.0, 10.0, -0.5));
        open(&mut app, "netz.raw", vec![channel("U", "V", 1000.0, u), channel("I", "A", 1000.0, i)]);
        app.state.fs_override_on = true;
        app.state.fs_override = 10_000.0;
        app
    }

    #[test]
    fn manual_sample_rate_reaches_analyses_of_two_channels() {
        let mut app = app_with_wrong_file_rate();
        tabs::run_power(&mut app);
        app.finish_jobs();
        assert!((value(&app, 0, "Frequenz") - 50.0).abs() < 0.01);
        assert!((value(&app, 0, "Energie über Messdauer") - 0.792).abs() < 0.01);
        assert!(text(&app).contains("U, I"));

        tabs::run_pulse(&mut app);
        app.finish_jobs();
        assert!((value(&app, 0, "Pulsbreite") - 0.006_666).abs() < 1e-4);

        tabs::run_curve(&mut app);
        app.finish_jobs();
        assert!(app.state.analysis_error.is_none());
        assert!(text(&app).contains("Manuelle Abtastrate"));
    }

    #[test]
    fn manual_sample_rate_reaches_calculated_channels() {
        let mut app = app_with_wrong_file_rate();
        app.state.p.calc_formula = "diff([U])".into();
        app.state.p.calc_name = "dU".into();
        tabs::run_calculator(&mut app);
        app.finish_jobs();
        let derived = app.state.files[0].ds.find("dU").unwrap();
        assert_eq!(derived.sample_rate(), Some(10_000.0));
        assert!(derived.is_derived() && derived.comment.contains("10000"));
        let peak = derived.values.iter().copied().fold(0.0, f64::max);
        assert!((peak / (325.0 * 2.0 * PI * 50.0) - 1.0).abs() < 0.01, "{peak}");
    }

    #[test]
    fn manual_sample_rate_reaches_resampling_correlation_and_order_tracking() {
        let mut app = app_with_wrong_file_rate();
        app.state.p.resample_rate_hz = 5000.0;
        tabs::run_resampling(&mut app);
        app.finish_jobs();
        let resampled = app.state.files[0].ds.channels.last().unwrap();
        assert_eq!(resampled.len(), 10_000);

        // Zeitversatz zweier gleicher Impulse: 50 Werte sind bei 10 kHz 5 ms.
        let pulse = |at: usize| (0..2000).map(|i| f64::from(u8::from((at..at + 20).contains(&i)))).collect();
        open(
            &mut app,
            "impuls.raw",
            vec![channel("links", "g", 1000.0, pulse(500)), channel("rechts", "g", 1000.0, pulse(550))],
        );
        app.state.fs_override_on = true;
        app.state.fs_override = 10_000.0;
        tabs::run_cross_correlation(&mut app);
        app.finish_jobs();
        assert!(app.state.analysis_error.is_none());
        assert!((value(&app, 0, "Zeitversatz").abs() - 0.005).abs() < 1e-6, "{}", text(&app));

        // 50-Hz-Schwingung bei 25 Umdrehungen je Sekunde ist 2. Ordnung.
        let tacho = (0..20_000).map(|i| if i % 400 < 40 { 5.0 } else { 0.0 }).collect();
        open(
            &mut app,
            "welle.raw",
            vec![channel("a", "g", 1000.0, sine(50.0, 10_000.0, 1.0, 0.0)), channel("Tacho", "V", 1000.0, tacho)],
        );
        app.state.fs_override_on = true;
        app.state.fs_override = 10_000.0;
        app.state.p.order_use_tacho = true;
        tabs::run_order_analysis(&mut app);
        app.finish_jobs();
        assert!(app.state.analysis_error.is_none(), "{:?}", app.state.analysis_error);
        assert!(text(&app).contains("1500"), "{}", text(&app));
    }

    #[test]
    fn pulse_result_states_window_and_baseline_and_a_new_file_starts_without_them() {
        let mut app = App::for_test();
        open(&mut app, "a.raw", vec![channel("I", "A", 1000.0, vec![0.0, 1.0, 0.0])]);
        app.state.p.pulse_limit_range = true;
        app.state.p.pulse_baseline = 0.25;
        tabs::run_pulse(&mut app);
        app.finish_jobs();
        assert!(text(&app).contains("Zeitfenster: 0 … 1 s; Grundwert: 0,25 A."), "{}", text(&app));

        let mut values = vec![0.1; 20_000];
        (values[500], values[15_000]) = (5.0, 250.0);
        open(&mut app, "b.raw", vec![channel("I", "A", 1000.0, values)]);
        tabs::run_pulse(&mut app);
        app.finish_jobs();
        assert_eq!(value(&app, 0, "Gemessener Spitzenwert"), 250.0);
        assert!(text(&app).contains("gesamte Aufnahme"));
    }

    #[test]
    fn failed_analysis_keeps_the_previous_result_and_shows_the_error() {
        let mut app = App::for_test();
        open(&mut app, "a.raw", vec![channel("I", "A", 1000.0, vec![0.0, 1.0, 0.0])]);
        tabs::run_pulse(&mut app);
        app.finish_jobs();
        let shown = app.state.results_id;
        app.analyze_primary("Test", vec![], |_| anyhow::bail!("zu kurz"));
        assert_eq!(app.state.results_id, shown);
        app.finish_jobs();
        assert_eq!((app.state.results.len(), app.state.results_id), (1, shown));
        assert_eq!(app.state.analysis_error.as_deref(), Some("Test: zu kurz"));
        assert!(app.state.last_analysis_job.is_none());
        tabs::run_pulse(&mut app);
        app.finish_jobs();
        assert!(app.state.analysis_error.is_none());
    }

    #[test]
    fn finished_import_does_not_interrupt_work_started_meanwhile() {
        let mut app = App::for_test();
        open(&mut app, "a.raw", vec![channel("I", "A", 1000.0, vec![0.0, 1.0, 0.0])]);
        app.worker.skip_job_ids(10);
        app.load_demo();
        app.state.checked = vec![true];
        tabs::run_pulse(&mut app);
        app.state.tab = Tab::Electrical;
        app.finish_jobs();
        assert_eq!((app.state.files.len(), app.state.active), (2, Some(0)));
        assert_eq!((app.state.tab, app.state.results.len()), (Tab::Electrical, 1));
        assert_eq!(app.state.checked, [true]);

        // Ohne zwischenzeitliche Eingabe zeigt die App die neue Datei.
        app.load_demo();
        app.finish_jobs();
        assert_eq!((app.state.files.len(), app.state.active, app.state.tab), (3, Some(2), Tab::Data));
        app.state.select_file(0);
        assert_eq!(app.state.results.len(), 1);
    }

    #[test]
    fn several_files_opened_together_select_the_first_one() {
        let dir = tempfile::tempdir().unwrap();
        let paths: Vec<_> = (0..5)
            .map(|number| {
                let path = dir.path().join(format!("{number}.csv"));
                // Die erste Datei ist am größten und daher meist zuletzt fertig.
                let rows = if number == 0 { 20_000 } else { 10 };
                let body: String = (0..rows).map(|i| format!("{};{}\n", i as f64 * 0.001, i % 7)).collect();
                std::fs::write(&path, format!("Zeit [s];U [V]\n{body}")).unwrap();
                path
            })
            .collect();
        let mut app = App::for_test();
        app.load_paths(paths.clone());
        app.finish_jobs();
        let order: Vec<_> = app.state.files.iter().map(|file| file.path.clone()).collect();
        assert_eq!(order, paths);
        assert_eq!(app.state.active, Some(0));
    }

    #[test]
    fn every_import_warning_is_logged() {
        let mut app = App::for_test();
        let mut ds = Dataset::default();
        ds.warn_import("Kanal 'U': ganzzahlige Rohwerte ohne CR-Key (Skalierung) – Werte sind ADC-Counts".into());
        ds.warn_import("Channel 'U': truncated Cb buffer: 10/20 bytes".into());
        ds.notes.push("Kanal U: 1000 Werte".into());
        app.log_import_warnings(&ds);
        let warnings: Vec<_> = app.state.log.iter().filter(|line| line.level == LogLevel::Warn).collect();
        assert_eq!(warnings.len(), 3);
        assert!(warnings[0].text.contains("ADC-Counts") && warnings[1].text.contains("truncated"));
        assert!(warnings[2].text.starts_with("2 Importwarnungen"));
    }

    #[test]
    fn warnings_and_errors_are_visible_without_opening_the_log() {
        let visible_text = |app: &mut App| {
            let ctx = app.ctx.clone();
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0))),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| tabs::show(ui, app));
            output.textures_delta.clear();
            let texts = output.shapes.iter().filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_string()),
                _ => None,
            });
            texts.collect::<Vec<_>>().join("\n")
        };
        let mut app = App::for_test();
        open(&mut app, "a.raw", vec![channel("I", "A", 1000.0, vec![0.0, 1.0, 0.0])]);
        assert!(!visible_text(&mut app).contains("Importwarnung"));
        for number in 0..5 {
            Arc::make_mut(&mut app.state.files[0].ds).warn_import(format!("Rohwerte ohne Skalierung {number}"));
        }
        let text = visible_text(&mut app);
        assert!(
            text.contains("5 Importwarnungen") && text.contains("Skalierung 0") && text.contains("2 weitere"),
            "{text}"
        );

        tabs::run_pulse(&mut app);
        app.finish_jobs();
        app.state.tab = Tab::Electrical;
        app.state.fail_analysis("Test: zu kurz".into());
        let text = visible_text(&mut app);
        assert!(
            text.contains("Auswertung fehlgeschlagen") && text.contains("Test: zu kurz") && text.contains("Stromstoß / Impuls"),
            "{text}"
        );
    }

    #[test]
    fn closing_asks_while_the_report_is_not_exported() {
        let close = |app: &mut App| {
            let ctx = app.ctx.clone();
            let mut input = egui::RawInput::default();
            input
                .viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .events
                .push(egui::ViewportEvent::Close);
            let mut output = ctx.run_ui(input, |ui| app.check_close(ui.ctx()));
            output.textures_delta.clear();
            output.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .contains(&egui::ViewportCommand::CancelClose)
        };
        let mut app = App::for_test();
        open(&mut app, "a.raw", vec![channel("I", "A", 1000.0, vec![0.0, 1.0, 0.0])]);
        assert!(!close(&mut app));
        tabs::run_pulse(&mut app);
        app.finish_jobs();
        app.state.report.push(app.state.results[0].clone());
        app.state.report_changed();
        assert!(close(&mut app) && app.confirm_close);
        app.close_confirmed = true;
        assert!(!close(&mut app));
        app.close_confirmed = false;
        app.state.report_exported(app.state.report_version());
        assert!(!close(&mut app));
    }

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
