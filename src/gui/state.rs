//! Zustand der Oberfläche: geladene Dateien, Kanalauswahl, Parameter aller
//! Auswertungen, aktuelle Ergebnisse und Berichtsinhalt.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Result, anyhow};

use crate::analysis::{Signal, correlation, fatigue, norms, uncertainty};
use crate::data::{Dataset, RawTable, TableConfig};
use crate::dsp::{filter::FilterSpec, window::Window};
use crate::io::imc::ChannelReport;
use crate::report::{AnalysisOutput, document::ReportMeta};

pub struct LoadedData {
    /// Geöffnete Datei. Bei Austauschformaten kann `ds.source` die ursprüngliche Messung bezeichnen.
    pub path: PathBuf,
    pub ds: Arc<Dataset>,
    /// Bleibt beim Anhängen von Kanälen stabil; wechselt beim Neuaufbau der Daten.
    pub revision: Arc<()>,
    pub reports: Vec<ChannelReport>,
    /// Bei CSV/Excel: Rohtabelle, damit die Zeitspalte neu gewählt werden kann
    pub table: Option<Arc<RawTable>>,
    pub table_cfg: TableConfig,
}

impl LoadedData {
    /// Decode the bundled example in memory so concurrent sessions cannot
    /// replace one another's files in the system temp directory.
    pub fn demo() -> Result<Self> {
        let (mut ds, reports) = crate::io::imc::read_bytes(&crate::demo::demo_raw())?;
        ds.source = "Didi_Demo_Pruefstand.raw".into();
        Ok(Self {
            path: ds.source.clone(),
            ds: Arc::new(ds),
            revision: Arc::new(()),
            reports,
            table: None,
            table_cfg: Default::default(),
        })
    }

    pub fn extend_channels(&mut self, channels: Vec<crate::data::Channel>) {
        // The dataset Arc is the view's structural version. Appending does
        // not replace the source-data revision used by already running jobs.
        if !channels.is_empty() {
            Arc::make_mut(&mut self.ds).channels.extend(channels);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Data,
    Time,
    Frequency,
    Filter,
    Correlation,
    Vibration,
    Electrical,
    Mechanics,
    Report,
}

impl Tab {
    pub const ALL: [Tab; 9] = [
        Tab::Data,
        Tab::Time,
        Tab::Frequency,
        Tab::Filter,
        Tab::Correlation,
        Tab::Vibration,
        Tab::Electrical,
        Tab::Mechanics,
        Tab::Report,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Tab::Data => tr!("Messdaten", "Measurements"),
            Tab::Time => tr!("Zeitbereich", "Time domain"),
            Tab::Frequency => tr!("Frequenz", "Frequency"),
            Tab::Filter => tr!("Filter & Qualität", "Filters & quality"),
            Tab::Correlation => tr!("Korrelation", "Correlation"),
            Tab::Vibration => tr!("Schwingung", "Vibration"),
            Tab::Electrical => tr!("Strom & Spannung", "Current & voltage"),
            Tab::Mechanics => tr!("Mechanik & Ereignisse", "Mechanics & events"),
            Tab::Report => tr!("Bericht", "Report"),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Info,
    Warn,
    Error,
}

pub struct LogLine {
    pub level: LogLevel,
    pub time: String,
    pub text: String,
}

/// Parameter aller Auswertungen (bleiben beim Tabwechsel erhalten).
pub struct Params {
    // Zeit/Frequenz
    pub window: Window,
    pub n_harmonics: usize,
    pub nperseg: usize,
    pub time_frequency_nperseg: usize,
    pub overlap_pct: f64,
    pub trend_window_s: f64,
    pub hist_bins: usize,
    pub peak_height: Option<f64>,
    pub peak_distance_s: f64,
    pub peak_prominence: Option<f64>,
    pub band_edges: String,
    pub octave_fraction: usize,
    pub waterfall_lines: usize,
    // Filter & Qualität
    pub filter: FilterSpec,
    pub resample_rate_hz: f64,
    pub resample_max_gap_s: f64,
    pub resample_to_reference: bool,
    pub contamination: f64,
    pub type_b: Vec<uncertainty::TypeB>,
    pub coverage_k: f64,
    pub coverage_k_automatic: bool,
    // Korrelation
    pub corr_method: correlation::Method,
    // Schwingung
    pub machine_class: norms::MachineClass,
    pub f_low: f64,
    pub f_high: f64,
    pub env_f1: f64,
    pub env_f2: f64,
    pub shaft_rpm: f64,
    pub use_bearing: bool,
    pub bearing_z: f64,
    pub bearing_d: f64,
    pub bearing_dp: f64,
    pub bearing_alpha: f64,
    pub order_max: f64,
    pub order_use_tacho: bool,
    pub pulses_per_rev: f64,
    pub weighting: norms::Weighting,
    pub exposure_h: f64,
    pub din_limit_g: f64,
    // Elektrisch
    pub max_harmonic: usize,
    pub show_measured_peak: bool,
    pub peak_in_view: bool,
    pub export_all_files: bool,
    pub pulse_limit_range: bool,
    pub pulse_start: f64,
    pub pulse_end: f64,
    pub pulse_baseline: f64,
    pub pulse_fraction: f64,
    pub pulse_mode: crate::analysis::pulse::PeakMode,
    pub curve_bins: usize,
    pub curve_view: super::curve::CurveSettings,
    pub export_delimiter: char,
    pub export_absolute_time: bool,
    pub export_zero_x: bool,
    // Mechanik & Ereignisse
    pub rainflow_bins: usize,
    pub rainflow_matrix: fatigue::MatrixSettings,
    pub use_sn: bool,
    pub sn: fatigue::SnCurve,
    pub threshold: f64,
    pub threshold_above: bool,
    pub threshold_min_s: f64,
    pub step_band_pct: f64,
    pub calc_formula: String,
    pub calc_name: String,
    pub calc_unit: String,
}

impl Params {
    pub fn pulse_options(&self) -> crate::analysis::pulse::PulseOptions {
        crate::analysis::pulse::PulseOptions {
            range: self.pulse_limit_range.then_some((self.pulse_start, self.pulse_end)),
            mode: self.pulse_mode,
            baseline: self.pulse_baseline,
            fraction: self.pulse_fraction,
        }
    }
}

impl Default for Params {
    fn default() -> Self {
        Self {
            window: Window::Hann,
            n_harmonics: 5,
            nperseg: 1024,
            time_frequency_nperseg: 1024,
            overlap_pct: 50.0,
            trend_window_s: 1.0,
            hist_bins: 50,
            peak_height: None,
            peak_distance_s: 0.0,
            peak_prominence: None,
            band_edges: "0; 10; 100; 1000".into(),
            octave_fraction: 3,
            waterfall_lines: 30,
            filter: FilterSpec::default(),
            resample_rate_hz: 1000.0,
            resample_max_gap_s: 0.0,
            resample_to_reference: false,
            contamination: 0.01,
            type_b: vec![uncertainty::TypeB {
                name: tr!("Kalibrierung Sensor", "Sensor calibration").into(),
                half_width: 0.0,
                distribution: uncertainty::Distribution::Normal,
            }],
            coverage_k: 2.0,
            coverage_k_automatic: true,
            corr_method: correlation::Method::Pearson,
            machine_class: norms::MachineClass::Iso10816_3Group2Rigid,
            f_low: 10.0,
            f_high: 1000.0,
            env_f1: 2000.0,
            env_f2: 5000.0,
            shaft_rpm: 1500.0,
            use_bearing: false,
            bearing_z: 9.0,
            bearing_d: 7.94,
            bearing_dp: 39.04,
            bearing_alpha: 0.0,
            order_max: 10.0,
            order_use_tacho: false,
            pulses_per_rev: 1.0,
            weighting: norms::Weighting::Wk,
            exposure_h: 8.0,
            din_limit_g: 10.0,
            max_harmonic: 50,
            show_measured_peak: true,
            peak_in_view: false,
            export_all_files: false,
            pulse_limit_range: false,
            pulse_start: 0.0,
            pulse_end: 1.0,
            pulse_baseline: 0.0,
            pulse_fraction: 0.5,
            pulse_mode: crate::analysis::pulse::PeakMode::Absolute,
            curve_bins: 32,
            curve_view: Default::default(),
            export_delimiter: ';',
            export_absolute_time: false,
            export_zero_x: false,
            rainflow_bins: 32,
            rainflow_matrix: fatigue::MatrixSettings::default(),
            use_sn: false,
            sn: fatigue::SnCurve {
                slope: 5.0,
                s_ref: 1000.0,
                n_ref: 2e6,
                endurance: None,
            },
            threshold: 0.0,
            threshold_above: true,
            threshold_min_s: 0.0,
            step_band_pct: 2.0,
            calc_formula: String::new(),
            calc_name: tr!("Rechenkanal", "Calculated channel").into(),
            calc_unit: String::new(),
        }
    }
}

pub struct AppState {
    pub files: Vec<LoadedData>,
    pub active: Option<usize>,
    pub primary: usize,
    pub secondary: usize,
    pub checked: Vec<bool>,
    pub fs_override_on: bool,
    pub fs_override: f64,
    pub tab: Tab,
    pub analysis_tab: Tab,
    pub channel_search: String,
    pub results: Vec<Arc<AnalysisOutput>>,
    pub last_analysis_job: Option<u64>,
    /// Zähler, damit Diagramm-IDs/Texturen bei neuen Ergebnissen erneuert werden
    pub result_generation: u64,
    pub report: Vec<Arc<AnalysisOutput>>,
    pub report_preview: Option<String>,
    pub meta: ReportMeta,
    pub include_sources: bool,
    pub include_plots: bool,
    /// Tabellen in der Ergebnisanzeige eingeklappt (Screenshot-Modus)
    pub compact_results: bool,
    pub log: Vec<LogLine>,
    pub p: Params,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            files: vec![],
            active: None,
            primary: 0,
            secondary: 1,
            checked: vec![],
            fs_override_on: false,
            fs_override: 1000.0,
            tab: Tab::Data,
            analysis_tab: Tab::Electrical,
            channel_search: String::new(),
            results: vec![],
            last_analysis_job: None,
            result_generation: 0,
            report: vec![],
            report_preview: None,
            meta: ReportMeta {
                title: tr!("Messbericht", "Measurement report").into(),
                date: chrono::Local::now().format(tr!("%d.%m.%Y", "%Y-%m-%d")).to_string(),
                ..Default::default()
            },
            include_sources: true,
            include_plots: true,
            compact_results: false,
            log: vec![],
            p: Params::default(),
        }
    }
}

impl AppState {
    pub fn log(&mut self, level: LogLevel, text: impl Into<String>) {
        self.log.push(LogLine {
            level,
            time: chrono::Local::now().format("%H:%M:%S").to_string(),
            text: text.into(),
        });
        if self.log.len() > 500 {
            self.log.drain(..100);
        }
    }

    pub fn active_data(&self) -> Option<&LoadedData> {
        self.active.and_then(|i| self.files.get(i))
    }

    fn reset_sample_rate(&mut self) {
        self.fs_override_on = false;
        self.fs_override = 1000.0;
    }

    pub fn invalidate_analysis(&mut self) {
        self.results.clear();
        self.last_analysis_job = None;
    }

    fn reset_time_axis(&mut self) {
        self.invalidate_analysis();
        self.reset_sample_rate();
        let view = &mut self.p.curve_view;
        view.a = None;
        view.b = None;
        view.next_b = false;
        view.reset = view.reset.wrapping_add(1);
    }

    fn reset_file_selection(&mut self) {
        self.primary = 0;
        self.secondary = 1;
        self.checked.clear();
        self.channel_search.clear();
        self.reset_time_axis();
    }

    pub fn select_file(&mut self, index: usize) {
        if self.active != Some(index) {
            self.active = Some(index);
            self.reset_file_selection();
        }
        self.sync_selection();
    }

    pub fn select_primary(&mut self, index: usize) {
        if self.primary != index {
            if self.secondary == index {
                self.secondary = self.primary;
            }
            self.primary = index;
            self.reset_sample_rate();
            self.invalidate_analysis();
        }
    }

    pub fn select_secondary(&mut self, index: usize) {
        if index == self.secondary {
            return;
        }
        if index == self.primary {
            self.select_primary(self.secondary);
        } else {
            self.secondary = index;
            self.invalidate_analysis();
        }
    }

    pub fn close_file(&mut self, index: usize) {
        self.files.remove(index);
        self.active = match self.active {
            Some(active) if active == index => {
                self.reset_file_selection();
                self.files.len().checked_sub(1).map(|last| index.min(last))
            }
            Some(active) if active > index => Some(active - 1),
            active => active,
        };
        self.sync_selection();
    }

    pub fn append_channel(&mut self, revision: &Arc<()>, mut channel: crate::data::Channel) -> Option<String> {
        let data = self.files.iter_mut().find(|data| Arc::ptr_eq(&data.revision, revision))?;
        if data.ds.find(&channel.name).is_some() {
            let base = channel.name.clone();
            channel.name = (2..).map(|n| format!("{base} ({n})")).find(|name| data.ds.find(name).is_none())?;
        }
        let name = channel.name.clone();
        Arc::make_mut(&mut data.ds).channels.push(channel);
        self.sync_selection();
        Some(name)
    }

    /// Applying a new table time base or removing channels can change indexes.
    fn with_named_selection(&mut self, change: impl FnOnce(&mut LoadedData)) {
        let Some(index) = self.active else { return };
        let channels = &self.files[index].ds.channels;
        let name = |index: usize| channels.get(index).map(|channel| channel.name.clone());
        let primary = name(self.primary);
        let secondary = name(self.secondary);
        let checked: BTreeSet<_> = channels
            .iter()
            .zip(&self.checked)
            .filter(|(_, included)| **included)
            .map(|(channel, _)| channel.name.clone())
            .collect();
        change(&mut self.files[index]);
        let channels = &self.files[index].ds.channels;
        let find = |name: Option<&str>| name.and_then(|name| channels.iter().position(|channel| channel.name == name));
        let new_primary = find(primary.as_deref());
        let new_secondary = find(secondary.as_deref());
        self.primary = new_primary.unwrap_or(usize::from(new_secondary == Some(0) && channels.len() > 1));
        self.secondary = new_secondary.unwrap_or(channels.len());
        self.checked = channels.iter().map(|channel| checked.contains(&channel.name)).collect();
        if new_primary.is_none() {
            self.reset_sample_rate();
        }
        self.invalidate_analysis();
        self.sync_selection();
    }

    pub fn apply_table(&mut self, revision: &Arc<()>, config: &TableConfig, dataset: Dataset) -> bool {
        let Some(index) = self
            .files
            .iter()
            .position(|data| Arc::ptr_eq(&data.revision, revision) && data.table_cfg == *config)
        else {
            return false;
        };
        let apply = move |data: &mut LoadedData| {
            data.ds = Arc::new(dataset);
            data.revision = Arc::new(());
        };
        if self.active == Some(index) {
            self.with_named_selection(apply);
            self.reset_time_axis();
        } else {
            apply(&mut self.files[index]);
        }
        true
    }

    pub fn remove_derived_channels(&mut self) {
        self.with_named_selection(|data| {
            Arc::make_mut(&mut data.ds).channels.retain(|channel| !channel.is_derived());
            data.revision = Arc::new(());
        });
    }

    pub fn dataset(&self) -> Option<Arc<Dataset>> {
        self.active_data().map(|d| d.ds.clone())
    }

    pub fn channel_names(&self) -> Vec<String> {
        self.active_data().map(|d| d.ds.channel_names()).unwrap_or_default()
    }

    pub fn fs_override(&self) -> Option<f64> {
        (self.fs_override_on && self.fs_override > 0.0).then_some(self.fs_override)
    }

    pub fn signal(&self, idx: usize) -> Result<Signal> {
        let d = self.active_data().ok_or_else(|| anyhow!(tr!("Keine Datei geladen", "No file loaded")))?;
        let ch =
            d.ds.channels
                .get(idx)
                .ok_or_else(|| anyhow!(tr!("Kein Kanal ausgewählt", "No channel selected")))?;
        let rate = if idx == self.primary { self.fs_override() } else { None };
        let mut signal = Signal::from_channel(ch, rate)?;
        if let Some(rate) = rate {
            let note = tr_fmt!("Abtastrate manuell überschrieben: {rate} Hz", "Sample rate manually overridden: {rate} Hz");
            signal.processing = Some(match signal.processing {
                Some(processing) => format!("{processing}; {note}"),
                None => note,
            });
        }
        Ok(signal)
    }

    pub fn primary_signal(&self) -> Result<Signal> {
        self.signal(self.primary)
    }

    pub fn secondary_signal(&self) -> Result<Signal> {
        anyhow::ensure!(
            self.secondary != self.primary,
            tr!(
                "Bitte einen zweiten, anderen Kanal wählen (linke Leiste)",
                "Select a different secondary channel in the left panel"
            )
        );
        self.signal(self.secondary)
    }

    /// Angehakte Kanäle; ohne Auswahl der Hauptkanal.
    pub fn checked_indices(&self) -> Vec<usize> {
        let v: Vec<usize> = self.checked.iter().enumerate().filter(|(_, c)| **c).map(|(i, _)| i).collect();
        if v.is_empty() { vec![self.primary] } else { v }
    }

    pub fn checked_signals(&self) -> Result<Vec<Signal>> {
        self.checked_indices().into_iter().map(|i| self.signal(i)).collect()
    }

    /// Nach Laden/Wechsel der Datei: Auswahl an Kanalzahl anpassen.
    pub fn sync_selection(&mut self) {
        let n = self.active_data().map(|d| d.ds.channels.len()).unwrap_or(0);
        self.checked.resize(n, false);
        if self.primary >= n {
            self.primary = 0;
        }
        if self.secondary >= n || (self.secondary == self.primary && n > 1) {
            self.secondary = if n > 1 { (self.primary + 1) % n } else { 0 };
        }
    }

    pub fn set_results(&mut self, r: Vec<AnalysisOutput>) {
        self.results = r.into_iter().map(Arc::new).collect();
        self.result_generation += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::{Channel, XAxis};

    fn file_with_channel(name: &str) -> LoadedData {
        LoadedData {
            path: name.into(),
            ds: Arc::new(Dataset {
                channels: vec![Channel {
                    name: name.into(),
                    unit: "V".into(),
                    comment: String::new(),
                    values: vec![0.0, 1.0],
                    x: XAxis::Uniform { dx: 1.0, x0: 0.0 },
                    x_is_time: true,
                    x_unit: "s".into(),
                    source_x_unit: "s".into(),
                    metadata: Default::default(),
                }],
                ..Default::default()
            }),
            revision: Arc::new(()),
            reports: vec![],
            table: None,
            table_cfg: Default::default(),
        }
    }

    #[test]
    fn pulse_actions_use_the_selected_window_and_peak_settings() {
        use crate::analysis::pulse::PeakMode;
        let mut params = Params {
            pulse_start: 0.02,
            pulse_end: 0.08,
            pulse_limit_range: true,
            pulse_mode: PeakMode::Negative,
            pulse_baseline: 1.0,
            pulse_fraction: 0.3,
            ..Default::default()
        };
        let options = params.pulse_options();
        assert_eq!(options.range, Some((0.02, 0.08)));
        assert_eq!(options.mode, PeakMode::Negative);
        assert_eq!(options.baseline, 1.0);
        assert_eq!(options.fraction, 0.3);
        params.pulse_limit_range = false;
        assert!(params.pulse_options().range.is_none());
    }

    #[test]
    fn pending_channel_targets_the_original_data_revision() {
        let mut state = AppState {
            files: vec![file_with_channel("A"), file_with_channel("B"), file_with_channel("C")],
            active: Some(1),
            checked: vec![true],
            ..Default::default()
        };
        let revision = state.files[1].revision.clone();
        let channel = state.files[1].ds.channels[0].clone();

        state.close_file(0);
        assert_eq!(state.active, Some(0));
        assert_eq!(state.checked, vec![true]);
        assert_eq!(state.append_channel(&revision, channel.clone()).as_deref(), Some("B (2)"));
        assert_eq!(state.append_channel(&revision, channel.clone()).as_deref(), Some("B (3)"));
        assert_eq!(state.files[0].ds.channels.len(), 3);
        assert_eq!(state.files[1].ds.channels.len(), 1);

        state.files[0].revision = Arc::new(());
        assert!(state.append_channel(&revision, channel.clone()).is_none());
        let revision = state.files[0].revision.clone();
        state.close_file(0);
        assert!(state.append_channel(&revision, channel).is_none());
        assert_eq!(state.channel_names(), vec!["C"]);
        assert_eq!(state.checked, vec![false]);
    }

    #[test]
    fn switching_measurements_discards_only_the_current_view_and_pending_analysis() {
        let mut state = AppState {
            files: vec![file_with_channel("A"), file_with_channel("B"), file_with_channel("C")],
            active: Some(1),
            last_analysis_job: Some(13),
            channel_search: "B".into(),
            ..Default::default()
        };
        state.set_results(vec![AnalysisOutput::new("Test", "Peak", "B")]);
        state.report = state.results.clone();
        state.p.curve_view.a = Some(0.75);
        state.p.curve_view.next_b = true;
        state.close_file(0);
        assert_eq!(state.last_analysis_job, Some(13));
        assert_eq!(state.results.len(), 1);
        assert_eq!(state.p.curve_view.a, Some(0.75));
        state.close_file(0);
        assert_eq!(state.channel_names(), ["C"]);
        assert!(state.results.is_empty());
        assert!(state.last_analysis_job.is_none());
        assert!(state.channel_search.is_empty());
        assert!(state.p.curve_view.a.is_none() && !state.p.curve_view.next_b);
        assert_eq!(state.report[0].channel, "B");

        state.files.push(file_with_channel("D"));
        state.set_results(vec![AnalysisOutput::new("Test", "Peak", "C")]);
        state.p.curve_view.b = Some(0.5);
        state.select_file(1);
        assert!(state.results.is_empty());
        assert!(state.p.curve_view.b.is_none());
        assert_eq!(state.report.len(), 1);
    }

    #[test]
    fn choosing_the_other_role_swaps_the_pair_without_picking_a_third_channel() {
        let mut file = file_with_channel("A");
        file.extend_channels(vec![
            file_with_channel("B").ds.channels[0].clone(),
            file_with_channel("C").ds.channels[0].clone(),
        ]);
        let mut state = AppState {
            files: vec![file],
            active: Some(0),
            fs_override_on: true,
            fs_override: 42.0,
            ..Default::default()
        };
        state.sync_selection();
        state.select_secondary(2);
        assert_eq!(state.fs_override(), Some(42.0));
        state.set_results(vec![AnalysisOutput::new("Test", "Peak", "A")]);
        state.last_analysis_job = Some(17);
        state.select_secondary(0);
        state.sync_selection();
        assert_eq!((state.primary, state.secondary), (2, 0));
        assert_eq!(state.checked_indices(), [2]);
        assert!(state.fs_override().is_none());
        assert!(state.results.is_empty());
        assert!(state.last_analysis_job.is_none());
        state.checked = vec![true, true, false];
        state.select_secondary(2);
        assert_eq!((state.primary, state.secondary), (0, 2));
        assert_eq!(state.checked_indices(), [0, 1]);
        state.select_primary(2);
        assert_eq!((state.primary, state.secondary), (2, 0));
    }

    #[test]
    fn manual_sample_rate_is_scoped_to_the_current_channel_and_file() {
        let mut file = file_with_channel("A");
        Arc::make_mut(&mut file.ds).channels.push(file_with_channel("B").ds.channels[0].clone());
        let mut state = AppState {
            files: vec![file, file_with_channel("C")],
            active: Some(0),
            ..Default::default()
        };
        state.fs_override_on = true;
        state.fs_override = 23.0;
        let primary = state.primary_signal().unwrap();
        assert_eq!(primary.fs, 23.0);
        assert!(primary.processing.unwrap().contains("23"));
        assert_eq!(state.secondary_signal().unwrap().fs, 1.0);
        state.select_primary(1);
        assert_eq!(state.fs_override(), None);
        assert_eq!(state.primary_signal().unwrap().fs, 1.0);
        state.fs_override_on = true;
        state.select_file(1);
        assert_eq!(state.fs_override(), None);
    }

    #[test]
    fn appending_multiple_channels_changes_the_view_but_not_the_running_job_revision() {
        let mut file = file_with_channel("A");
        let original_dataset = file.ds.clone();
        let job_revision = file.revision.clone();
        file.extend_channels(vec![file_with_channel("B").ds.channels[0].clone()]);
        assert!(Arc::ptr_eq(&file.revision, &job_revision));
        assert!(!Arc::ptr_eq(&file.ds, &original_dataset));
        assert_eq!(original_dataset.channel_names(), vec!["A"]);
        assert_eq!(file.ds.channel_names(), vec!["A", "B"]);
    }

    #[test]
    fn applying_table_and_removing_channels_restore_selection_by_name() {
        let mut file = file_with_channel("A");
        let mut derived = file_with_channel("derived").ds.channels[0].clone();
        derived.comment = "berechnet: test".into();
        Arc::make_mut(&mut file.ds)
            .channels
            .extend([derived, file_with_channel("B").ds.channels[0].clone()]);
        let mut state = AppState {
            files: vec![file],
            active: Some(0),
            primary: 2,
            secondary: 0,
            checked: vec![false, true, true],
            ..Default::default()
        };
        state.remove_derived_channels();
        assert_eq!((state.primary, state.secondary), (1, 0));
        assert_eq!(state.checked, vec![false, true]);
        let original = state.files[0].revision.clone();
        let config = state.files[0].table_cfg.clone();
        let mut dataset = (*state.files[0].ds).clone();
        dataset.channels.reverse();
        state.set_results(vec![AnalysisOutput::new("Test", "Peak", "B")]);
        state.last_analysis_job = Some(19);
        state.p.curve_view.a = Some(1.0);
        assert!(state.apply_table(&original, &config, dataset.clone()));
        assert!(state.results.is_empty());
        assert!(state.last_analysis_job.is_none());
        assert!(state.p.curve_view.a.is_none());
        assert!(!state.apply_table(&original, &config, dataset));
        assert_eq!((state.primary, state.secondary), (0, 1));
        assert_eq!(state.checked, vec![true, false]);
    }
}
