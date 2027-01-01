//! Eingangsdaten und Herkunft einer Auswertung: Kanäle samt manueller Abtastrate für die
//! Hintergrundjobs sowie Datei, Trigger und Parameter zu jedem Ergebnis.

use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Result, anyhow, ensure};

use super::state::LoadedData;
use crate::analysis::Signal;
use crate::data::{Channel, Dataset, XAxis};
use crate::io::imc::ChannelReport;
use crate::report::{AnalysisOutput, Table, Value, fmt_num};

/// Kanäle der aktiven Messung. Die manuelle Abtastrate gilt für den Hauptkanal und alle
/// Kanäle mit demselben Zeitraster, damit gemeinsam erfasste Kanäle synchron bleiben.
#[derive(Clone)]
pub struct AnalysisInput {
    dataset: Arc<Dataset>,
    primary: usize,
    rate: Option<f64>,
}

fn same_clock(a: &Channel, b: &Channel) -> bool {
    a.x_is_time == b.x_is_time
        && match (&a.x, &b.x) {
            (XAxis::Uniform { dx: a, .. }, XAxis::Uniform { dx: b, .. }) => a == b || ((a - b) / a).abs() < 1e-9,
            (XAxis::Explicit(a), XAxis::Explicit(b)) => a == b,
            _ => false,
        }
}

pub fn manual_rate_note(rate: f64) -> String {
    tr_fmt!("Abtastrate manuell überschrieben: {rate} Hz", "Sample rate manually overridden: {rate} Hz")
}

impl AnalysisInput {
    pub fn new(dataset: Arc<Dataset>, primary: usize, rate: Option<f64>) -> Self {
        Self { dataset, primary, rate }
    }

    /// Ohne manuelle Abtastrate – für Auswertungen, die nur die Messreihenfolge nutzen.
    pub fn with_recorded_rate(mut self) -> Self {
        self.rate = None;
        self
    }

    pub fn has_manual_rate(&self) -> bool {
        self.rate.is_some()
    }

    pub fn manual_rate(&self, index: usize) -> Option<f64> {
        let channels = &self.dataset.channels;
        self.rate
            .filter(|_| index == self.primary || channels.get(self.primary).zip(channels.get(index)).is_some_and(|(a, b)| same_clock(a, b)))
    }

    /// Kanal genau so, wie er in der Datei steht.
    pub fn recorded(&self, index: usize) -> Result<&Channel> {
        self.dataset
            .channels
            .get(index)
            .ok_or_else(|| anyhow!(tr!("Kein Kanal ausgewählt", "No channel selected")))
    }

    /// Kanal mit der für die Auswertung gültigen Zeitachse.
    pub fn channel(&self, index: usize) -> Result<Cow<'_, Channel>> {
        let channel = self.recorded(index)?;
        let Some(rate) = self.manual_rate(index) else {
            return Ok(Cow::Borrowed(channel));
        };
        Signal::validate_time_axis(channel, true)?;
        ensure!(
            rate.is_finite() && rate > 0.0,
            tr_fmt!("Ungültige Abtastrate {rate}", "Invalid sampling rate {rate}")
        );
        let x0 = channel.x_at(0);
        ensure!(
            x0.is_finite() && (x0 + channel.len().saturating_sub(1) as f64 / rate).is_finite(),
            tr!("Ungültige Zeitachse", "Invalid time axis")
        );
        let mut metadata = channel.metadata.for_derived_channel(true);
        metadata.derivation = channel.metadata.derivation.clone();
        for segment in &mut metadata.segments {
            segment.x0 = x0 + segment.start as f64 / rate;
            segment.add_time = 0.0;
        }
        Ok(Cow::Owned(Channel {
            name: channel.name.clone(),
            unit: channel.unit.clone(),
            comment: channel.comment.clone(),
            values: channel.values.clone(),
            x: XAxis::Uniform { dx: rate.recip(), x0 },
            x_is_time: true,
            x_unit: "s".into(),
            source_x_unit: "s".into(),
            metadata,
        }))
    }

    /// Datensatz für Auswertungen, die Kanäle über den Namen ansprechen.
    pub fn dataset(&self, needed: impl Fn(&Channel) -> bool) -> Result<Cow<'_, Dataset>> {
        if self.rate.is_none() {
            return Ok(Cow::Borrowed(&self.dataset));
        }
        let channels = (0..self.dataset.channels.len())
            .filter(|&index| needed(&self.dataset.channels[index]))
            .map(|index| self.channel(index).map(Cow::into_owned))
            .collect::<Result<_>>()?;
        Ok(Cow::Owned(Dataset {
            source: self.dataset.source.clone(),
            format: self.dataset.format.clone(),
            trigger_time: self.dataset.trigger_time.clone(),
            channels,
            ..Default::default()
        }))
    }

    pub fn signal(&self, index: usize) -> Result<Signal> {
        let rate = self.manual_rate(index);
        let mut signal = Signal::from_channel(self.recorded(index)?, rate)?;
        signal.processing = self.note(index, signal.processing);
        Ok(signal)
    }

    pub fn signals(&self, indices: &[usize]) -> Result<Vec<Signal>> {
        indices.iter().map(|&index| self.signal(index)).collect()
    }

    /// Zwei Kanäle auf gemeinsamem Zeitraster (Leistung U·I, Tacho + Schwingung).
    pub fn aligned_pair(&self, first: usize, second: usize) -> Result<(Signal, Signal)> {
        let (a, b) = (self.channel(first)?, self.channel(second)?);
        let (values_a, values_b, fs, t0) = crate::data::align_pair_with_time(&a, &b)?;
        let signal = |channel: &Channel, index: usize, values: Vec<f64>| Signal {
            name: channel.name.clone(),
            unit: channel.unit.clone(),
            values,
            fs,
            t0,
            processing: self.note(index, None),
        };
        Ok((signal(&a, first, values_a), signal(&b, second, values_b)))
    }

    fn note(&self, index: usize, processing: Option<String>) -> Option<String> {
        let manual = self.manual_rate(index).map(manual_rate_note);
        match (processing, manual) {
            (Some(processing), Some(manual)) => Some(format!("{processing}; {manual}")),
            (processing, manual) => processing.or(manual),
        }
    }
}

/// Einstellung, mit der eine Auswertung gestartet wurde.
pub struct Parameter {
    label: String,
    value: Value,
    unit: String,
}

pub fn parameter(label: &str, value: impl Into<Value>, unit: &str) -> Parameter {
    Parameter {
        label: label.into(),
        value: value.into(),
        unit: unit.into(),
    }
}

/// Beschreibung eines ausgewerteten Kanals, unabhängig von den Messwerten.
#[derive(Clone, Debug, PartialEq)]
pub struct SourceChannel {
    name: String,
    unit: String,
    samples: usize,
    recorded_rate: Option<f64>,
    manual_rate: Option<f64>,
    duration: Option<f64>,
    time_unit: String,
    origin: String,
}

/// Herkunft eines Ergebnisses. Hält keine Messwerte und überlebt das Schließen der Datei.
#[derive(Clone, Debug)]
pub struct SourceInfo {
    revision: Arc<()>,
    path: PathBuf,
    original: PathBuf,
    format: String,
    trigger: Option<String>,
    channels: Vec<SourceChannel>,
}

impl SourceInfo {
    pub fn file_name(&self) -> String {
        self.path
            .file_name()
            .map_or_else(|| self.path.display().to_string(), |name| name.to_string_lossy().into_owned())
    }

    pub fn path(&self) -> &std::path::Path {
        &self.path
    }
}

/// Alles, was nach der Rechnung zur Dokumentation des Ergebnisses nötig ist.
pub struct AnalysisContext {
    pub input: AnalysisInput,
    revision: Arc<()>,
    path: PathBuf,
    reports: Vec<ChannelReport>,
    used: Vec<usize>,
    parameters: Vec<Parameter>,
}

impl AnalysisContext {
    pub fn new(data: &LoadedData, input: AnalysisInput, used: &[usize], parameters: Vec<Parameter>) -> Self {
        Self {
            input,
            revision: data.revision.clone(),
            path: data.path.clone(),
            reports: data.reports.clone(),
            used: used.to_vec(),
            parameters,
        }
    }

    /// Bei berechneten Kanälen stehen die tatsächlich verwendeten Eingänge erst danach fest.
    pub fn use_inputs_of(&mut self, channel: &Channel) {
        if let Some(derivation) = &channel.metadata.derivation {
            let channels = &self.input.dataset.channels;
            self.used = derivation
                .inputs
                .iter()
                .filter_map(|name| channels.iter().position(|channel| channel.name == *name))
                .collect();
        }
    }

    /// Manuelle Abtastrate und die betroffenen Eingänge.
    pub fn manual_rate(&self) -> Option<(f64, Vec<&str>)> {
        let names: Vec<_> = self
            .used
            .iter()
            .filter(|&&index| self.input.manual_rate(index).is_some())
            .map(|&index| self.input.dataset.channels[index].name.as_str())
            .collect();
        self.input.rate.filter(|_| !names.is_empty()).map(|rate| (rate, names))
    }

    /// Ergänzt jedes Ergebnis um Datei, Trigger und Parameter.
    pub fn document(&self, results: &mut [AnalysisOutput]) -> Arc<SourceInfo> {
        let source = self.source();
        let names = |indices: &[usize]| {
            const LISTED: usize = 8;
            let mut text = indices
                .iter()
                .take(LISTED)
                .filter_map(|&index| self.input.recorded(index).ok())
                .map(Channel::label)
                .collect::<Vec<_>>()
                .join(", ");
            if indices.len() > LISTED {
                text.push_str(&tr_fmt!(" und {} weitere", " and {} more", indices.len() - LISTED));
            }
            text
        };
        let mut table = Table::new(
            tr!("Herkunft und Parameter", "Source and parameters"),
            &[tr!("Angabe", "Item"), tr!("Wert", "Value"), tr!("Einheit", "Unit")],
        );
        let mut row = |label: &str, value: Value, unit: &str| table.push(vec![label.into(), value, unit.into()]);
        row(tr!("Datei", "File"), source.file_name().into(), "");
        row(
            "Trigger",
            source
                .trigger
                .clone()
                .unwrap_or_else(|| tr!("nicht aufgezeichnet", "not recorded").into())
                .into(),
            "",
        );
        row(tr!("Eingangskanäle", "Input channels"), names(&self.used).into(), "");
        if let Some((rate, channels)) = self.manual_rate() {
            row(tr!("Manuelle Abtastrate", "Manual sample rate"), rate.into(), "Hz");
            row(
                tr!("Manuelle Abtastrate gilt für", "Manual sample rate applies to"),
                channels.join(", ").into(),
                "",
            );
        }
        for parameter in &self.parameters {
            row(&parameter.label, parameter.value.clone(), &parameter.unit);
        }
        for result in results {
            result.tables.push(table.clone());
        }
        source
    }

    fn source(&self) -> Arc<SourceInfo> {
        let dataset = &self.input.dataset;
        // Bei abgeleiteten Kanälen gehören auch die Ausgangskanäle zur Datengrundlage.
        let mut used = self.used.clone();
        let mut next = 0;
        while let Some(&index) = used.get(next) {
            next += 1;
            let derivation = dataset.channels.get(index).and_then(|channel| channel.metadata.derivation.as_ref());
            for name in derivation.iter().flat_map(|derivation| &derivation.inputs) {
                if let Some(input) = dataset.channels.iter().position(|channel| channel.name == *name)
                    && !used.contains(&input)
                {
                    used.push(input);
                }
            }
        }
        used.sort_unstable();
        used.dedup();
        let channels = used
            .iter()
            .filter_map(|&index| dataset.channels.get(index).map(|channel| (index, channel)))
            .map(|(index, channel)| SourceChannel {
                name: channel.name.clone(),
                unit: channel.unit.clone(),
                samples: channel.len(),
                recorded_rate: channel.sample_rate(),
                manual_rate: self.used.contains(&index).then(|| self.input.manual_rate(index)).flatten(),
                duration: channel.x_is_time.then(|| channel.duration()),
                time_unit: channel.source_x_unit.clone(),
                origin: origin(channel, self.reports.get(index)),
            })
            .collect();
        let trigger = dataset
            .trigger_time
            .clone()
            .or_else(|| self.used.iter().find_map(|&index| dataset.channels.get(index)?.metadata.trigger_time.clone()));
        Arc::new(SourceInfo {
            revision: self.revision.clone(),
            path: self.path.clone(),
            original: dataset.source.clone(),
            format: dataset.format.clone(),
            trigger,
            channels,
        })
    }
}

fn origin(channel: &Channel, report: Option<&ChannelReport>) -> String {
    if channel.is_derived() {
        channel.comment.clone()
    } else if let Some(r) = report.filter(|r| r.name == channel.name) {
        tr_fmt!(
            "roh × {} + {} ({})",
            "raw × {} + {} ({})",
            fmt_num(r.factor),
            fmt_num(r.offset),
            r.number_format
        )
    } else {
        "–".into()
    }
}

/// Datengrundlage: je ausgewerteter Messung eine Tabelle der verwendeten Kanäle.
pub fn source_tables<'a>(results: impl IntoIterator<Item = &'a SourceInfo>) -> Vec<Table> {
    let mut files: Vec<SourceInfo> = Vec::new();
    for source in results {
        match files.iter_mut().find(|file| Arc::ptr_eq(&file.revision, &source.revision)) {
            Some(file) => {
                for channel in &source.channels {
                    if !file.channels.contains(channel) {
                        file.channels.push(channel.clone());
                    }
                }
            }
            None => files.push(source.clone()),
        }
    }
    files.iter().map(source_table).collect()
}

fn source_table(file: &SourceInfo) -> Table {
    let or_dash = |text: &str| if text.is_empty() { "–".to_string() } else { text.to_string() };
    let mut table = Table::new(
        tr_fmt!("Datengrundlage: {}", "Data source: {}", file.file_name()),
        &[
            tr!("Kanal", "Channel"),
            tr!("Einheit", "Unit"),
            tr!("Werte", "Samples"),
            tr!("Abtastrate [Hz]", "Sample rate [Hz]"),
            tr!("Dauer [s]", "Duration [s]"),
            tr!("Zeiteinheit in Datei", "Time unit in source file"),
            tr!("Skalierung / Herkunft", "Scaling / origin"),
        ],
    );
    for channel in &file.channels {
        let recorded = channel.recorded_rate.unwrap_or(f64::NAN);
        let (rate, duration) = match channel.manual_rate {
            Some(rate) => (
                tr_fmt!("{} manuell (Datei: {})", "{} manual (file: {})", fmt_num(rate), fmt_num(recorded)).into(),
                channel.samples.saturating_sub(1) as f64 / rate,
            ),
            None => (Value::Num(recorded), channel.duration.unwrap_or(f64::NAN)),
        };
        table.push(vec![
            channel.name.clone().into(),
            or_dash(&channel.unit).into(),
            channel.samples.into(),
            rate,
            duration.into(),
            or_dash(&channel.time_unit).into(),
            channel.origin.clone().into(),
        ]);
    }
    let mut note = format!("{} · {}", file.format, file.path.display());
    if file.original != file.path && !file.original.as_os_str().is_empty() {
        note.push_str(&tr_fmt!(" · Ursprüngliche Quelle {}", " · Original source {}", file.original.display()));
    }
    if let Some(trigger) = &file.trigger {
        note.push_str(&format!(" · Trigger {trigger}"));
    }
    table.with_note(note)
}
