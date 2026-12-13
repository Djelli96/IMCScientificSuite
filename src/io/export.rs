//! Measurement export shared by the GUI, CLI and language bindings.
//!
//! Delimited output uses a separate X column per channel, so channels with different
//! sample rates or gaps are never silently resampled. JSON retains the full model.
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{BufReader, BufWriter, Write},
    path::Path,
};

use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, NaiveDateTime, SecondsFormat, Utc};
use serde_json::{Value, json};

use crate::data::{Channel, Dataset, ExactIntegers, XAxis};

#[derive(Clone, Debug)]
pub struct ExportOptions {
    pub delimiter: char,
    pub absolute_time: bool,
    pub zero_x_offset: bool,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            delimiter: ',',
            absolute_time: false,
            zero_x_offset: false,
        }
    }
}

/// Writes one dataset. The caller chooses/approves the destination file.
pub fn write_dataset(ds: &Dataset, path: &Path, options: &ExportOptions) -> Result<()> {
    validate_dataset(ds)?;
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "csv" | "tsv" | "txt" => {
            let mut opts = options.clone();
            if ext == "tsv" {
                opts.delimiter = '\t';
            }
            super::write_atomic(path, |temp| {
                let mut output = BufWriter::new(File::create(temp)?);
                write_delimited(ds, &mut output, &opts)?;
                Ok(output.flush()?)
            })?;
        }
        "json" => {
            super::write_atomic(path, |temp| {
                let mut output = BufWriter::new(File::create(temp)?);
                serde_json::to_writer_pretty(&mut output, ds)?;
                Ok(output.flush()?)
            })?;
        }
        "raw" | "dat" => super::raw_export::write_dataset(ds, path)?,
        "h5" | "hdf5" => super::hdf5::write_dataset(ds, path)?,
        "parquet" => super::parquet::write_dataset(ds, path)?,
        "xlsx" => crate::report::xlsx::export_dataset(ds, path)?,
        _ => bail!("Unsupported export extension: {ext}"),
    }
    Ok(())
}

pub fn read_json(path: &Path) -> Result<Dataset> {
    let ds: Dataset = serde_json::from_reader(BufReader::new(File::open(path)?)).with_context(|| format!("Invalid measurement JSON: {}", path.display()))?;
    validate_dataset(&ds)?;
    Ok(ds)
}

/// Combines independent channels and metadata without interpolation or clock alignment.
/// Duplicate names gain a source prefix; groups are remapped for every source.
pub fn combine_datasets(datasets: &[impl std::borrow::Borrow<Dataset>]) -> Result<Dataset> {
    let mut result = Dataset {
        source: "combined".into(),
        format: "Combined measurements".into(),
        ..Default::default()
    };
    let mut counts = BTreeMap::<&str, usize>::new();
    for channel in datasets.iter().flat_map(|d| &d.borrow().channels) {
        *counts.entry(&channel.name).or_default() += 1;
    }
    let mut next_group = 1i64;
    for (source_index, dataset) in datasets.iter().map(|d| d.borrow()).enumerate() {
        validate_dataset(dataset)?;
        let source = dataset.source.display().to_string();
        let stem = dataset
            .source
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("measurement");
        result.notes.push(format!("Source: {source} ({})", dataset.format));
        result.notes.extend(dataset.notes.clone());
        result.metadata.import_warnings.extend(dataset.metadata.import_warnings.iter().cloned());
        let prefix = format!("source.{source_index}");
        for (key, value) in [
            ("path", source.clone()),
            ("format", dataset.format.clone()),
            ("origin", dataset.metadata.origin.clone()),
            ("codepage", dataset.metadata.codepage.clone()),
            ("language", dataset.metadata.language.clone()),
        ] {
            result.metadata.properties.insert(format!("{prefix}.{key}"), value);
        }
        for (key, value) in &dataset.metadata.properties {
            result.metadata.properties.insert(format!("{prefix}.property.{key}"), value.clone());
        }
        let mut group_ids: BTreeSet<i64> = dataset.metadata.groups.keys().copied().collect();
        group_ids.extend(dataset.channels.iter().map(|c| c.metadata.group));
        group_ids.extend(dataset.metadata.texts.iter().map(|t| t.group));
        group_ids.extend(dataset.metadata.single_values.iter().map(|v| v.group));
        let mut group_map = BTreeMap::new();
        for old_id in group_ids {
            group_map.insert(old_id, next_group);
            let mut group = dataset.metadata.groups.get(&old_id).cloned().unwrap_or_default();
            group.name = if group.name.is_empty() {
                stem.into()
            } else {
                format!("{stem}: {}", group.name)
            };
            result.metadata.groups.insert(next_group, group);
            next_group = next_group.checked_add(1).context("Too many groups")?;
        }
        for mut text in dataset.metadata.texts.clone() {
            text.group = group_map[&text.group];
            result.metadata.texts.push(text);
        }
        for mut value in dataset.metadata.single_values.clone() {
            value.group = group_map[&value.group];
            result.metadata.single_values.push(value);
        }
        for mut channel in dataset.channels.clone() {
            channel.metadata.group = group_map[&channel.metadata.group];
            if channel.metadata.trigger_time.is_none() {
                channel.metadata.trigger_time = dataset.trigger_time.clone();
            }
            channel.metadata.properties.insert("source_file".into(), source.clone());
            let original_name = channel.name.clone();
            let base = if counts[original_name.as_str()] > 1 {
                format!("{stem}: {original_name}")
            } else {
                original_name.clone()
            };
            channel.name = base.clone();
            let mut index = 2;
            while result.find(&channel.name).is_some() {
                channel.name = format!("{base} ({index})");
                index += 1;
            }
            if channel.name != original_name {
                channel.metadata.properties.insert("original_name".into(), original_name);
            }
            result.channels.push(channel);
        }
    }
    Ok(result)
}

/// Structural checks apply before creating an output file.
pub fn validate_dataset(ds: &Dataset) -> Result<()> {
    for channel in &ds.channels {
        match &channel.x {
            XAxis::Explicit(x) => {
                ensure!(x.len() == channel.len(), "Channel '{}': X and Y lengths differ", channel.name);
                ensure!(x.iter().all(|v| v.is_finite()), "Channel '{}': non-finite X coordinates", channel.name);
            }
            XAxis::Uniform { dx, x0 } => {
                ensure!(dx.is_finite() && x0.is_finite(), "Channel '{}': non-finite X axis", channel.name);
                ensure!(
                    !channel.x_is_time || *dx > 0.0,
                    "Channel '{}': time sampling interval must be positive",
                    channel.name
                );
            }
        }
        if let Some(component) = &channel.metadata.complex {
            ensure!(
                (4..=6).contains(&component.field_type),
                "Channel '{}': unsupported complex representation",
                channel.name
            );
            ensure!(
                component.values.len() == channel.len(),
                "Channel '{}': complex component length differs",
                channel.name
            );
        }
        let exact_len = channel.metadata.exact_integers.as_ref().map(|x| match x {
            ExactIntegers::Unsigned(v) => v.len(),
            ExactIntegers::Signed(v) => v.len(),
        });
        ensure!(
            exact_len.is_none_or(|n| n == channel.len()),
            "Channel '{}': exact integer length differs",
            channel.name
        );
        for segment in &channel.metadata.segments {
            ensure!(
                segment.start.checked_add(segment.len).is_some_and(|end| end <= channel.len()),
                "Channel '{}': segment exceeds sample count",
                channel.name
            );
            ensure!(
                segment.x0.is_finite() && segment.add_time.is_finite(),
                "Channel '{}': non-finite segment timing",
                channel.name
            );
        }
    }
    Ok(())
}

/// A get_channels-style listing, deliberately excluding all sample arrays.
pub fn metadata_json(ds: &Dataset) -> Value {
    json!({
        "source": ds.source, "format": ds.format, "trigger_time": ds.trigger_time,
        "metadata": ds.metadata, "notes": ds.notes,
        "channels": ds.channels.iter().map(|c| {
            let axis = match &c.x {
                XAxis::Uniform { dx, x0 } => json!({"kind":"uniform", "dx":dx,"x0":x0}),
                XAxis::Explicit(x) => json!({"kind":"explicit", "samples":x.len()}),
            };
            json!({"name":c.name,"unit":c.unit,"comment":c.comment,"samples":c.len(),
                "sample_rate_hz":c.sample_rate(),"x":axis,"x_is_time":c.x_is_time,
                "x_unit":c.x_unit,"source_x_unit":c.source_x_unit,
                "group":c.metadata.group,"trigger_time":c.metadata.trigger_time,
                "segments":c.metadata.segments,"properties":c.metadata.properties,"derivation":c.metadata.derivation,
                "complex":c.metadata.complex.as_ref().map(|v| json!({"field_type":v.field_type,"unit":v.unit,"samples":v.values.len()})),
                "exact_integer_type":c.metadata.exact_integers.as_ref().map(|v| match v { ExactIntegers::Unsigned(_)=>"uint64",ExactIntegers::Signed(_)=>"int64" })})
        }).collect::<Vec<_>>()
    })
}

pub fn write_metadata_json(ds: &Dataset, output: &mut impl Write) -> Result<()> {
    serde_json::to_writer_pretty(output, &metadata_json(ds))?;
    Ok(())
}

pub fn validate_delimiter(delimiter: char) -> Result<()> {
    ensure!(
        delimiter == '\t' || (!delimiter.is_control() && delimiter != '"'),
        tr!("Ungültiges Trennzeichen", "Invalid delimiter")
    );
    Ok(())
}

/// Reject exporting over the source, including a different path to the same entry.
pub fn ensure_output_is_not_source(source: &Path, output: &Path) -> Result<()> {
    if source.as_os_str().is_empty() {
        return Ok(());
    }
    let same_canonical = std::fs::canonicalize(source)
        .ok()
        .zip(std::fs::canonicalize(output).ok())
        .is_some_and(|(source, output)| source == output);
    ensure!(
        source != output && !same_canonical,
        tr!("Quelldatei darf nicht überschrieben werden", "Cannot overwrite the source file")
    );
    Ok(())
}

pub fn write_delimited(ds: &Dataset, output: &mut impl Write, options: &ExportOptions) -> Result<()> {
    validate_dataset(ds)?;
    ensure!(
        !(options.absolute_time && options.zero_x_offset),
        "Absolute timestamps cannot be combined with resetting X to zero"
    );
    let delimiter = options.delimiter;
    validate_delimiter(delimiter)?;
    let mut triggers = Vec::new();
    let mut headers = Vec::new();
    for c in &ds.channels {
        let trigger = if options.absolute_time && c.x_is_time {
            let text = c
                .metadata
                .trigger_time
                .as_deref()
                .or(ds.trigger_time.as_deref())
                .with_context(|| format!("Channel '{}': absolute time requires a trigger timestamp", c.name))?;
            Some(parse_trigger(text).with_context(|| format!("Channel '{}': invalid trigger timestamp '{text}'", c.name))?)
        } else {
            None
        };
        triggers.push(trigger);
        headers.push(if trigger.is_some() {
            format!("{}: time [UTC]", c.name)
        } else {
            format!("{}: X [{}]", c.name, c.x_unit)
        });
        headers.push(c.label());
        if let Some(complex) = &c.metadata.complex {
            let component_name = if complex.field_type == 4 { "imaginary" } else { "phase" };
            headers.push(format!("{}: {component_name} [{}]", c.name, complex.unit));
        }
        if c.metadata.exact_integers.is_some() {
            headers.push(format!("{}: exact ADC count", c.name));
        }
    }
    // Headers are text; data rows contain formatted measurements, not formulas.
    for header in &mut headers {
        if header.starts_with(['=', '+', '-', '@']) {
            header.insert(0, '\'');
        }
    }
    write_row(output, &headers, delimiter)?;
    let n = ds.channels.iter().map(Channel::len).max().unwrap_or(0);
    for i in 0..n {
        let mut row = Vec::with_capacity(headers.len());
        for (c, trigger) in ds.channels.iter().zip(&triggers) {
            let width = 2 + usize::from(c.metadata.complex.is_some()) + usize::from(c.metadata.exact_integers.is_some());
            if i >= c.len() {
                row.extend(std::iter::repeat_n(String::new(), width));
                continue;
            }
            let mut x = c.x_at(i);
            if options.zero_x_offset {
                x -= c.x_at(0);
            }
            row.push(if let Some(trigger) = trigger {
                timestamp_at(*trigger, x)?.to_rfc3339_opts(SecondsFormat::Nanos, true)
            } else {
                numeric(x)
            });
            row.push(numeric(c.values[i]));
            if let Some(complex) = &c.metadata.complex {
                row.push(numeric(complex.values[i]));
            }
            if let Some(exact) = &c.metadata.exact_integers {
                row.push(match exact {
                    ExactIntegers::Unsigned(v) => v[i].to_string(),
                    ExactIntegers::Signed(v) => v[i].to_string(),
                });
            }
        }
        write_row(output, &row, delimiter)?;
    }
    Ok(())
}

fn numeric(value: f64) -> String {
    if value.is_nan() { String::new() } else { value.to_string() }
}

fn write_row(output: &mut impl Write, row: &[String], delimiter: char) -> Result<()> {
    for (i, field) in row.iter().enumerate() {
        if i != 0 {
            write!(output, "{delimiter}")?;
        }
        if field.contains([delimiter, '"', '\r', '\n']) {
            write!(output, "\"{}\"", field.replace('"', "\"\""))?;
        } else {
            output.write_all(field.as_bytes())?;
        }
    }
    output.write_all(b"\r\n")?;
    Ok(())
}

pub(crate) fn parse_trigger(text: &str) -> Result<DateTime<Utc>> {
    if let Ok(date) = DateTime::parse_from_rfc3339(text) {
        return Ok(date.with_timezone(&Utc));
    }
    for format in ["%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%dT%H:%M:%S%.f"] {
        if let Ok(date) = NaiveDateTime::parse_from_str(text, format) {
            return Ok(DateTime::from_naive_utc_and_offset(date, Utc));
        }
    }
    bail!("Expected ISO 8601 UTC timestamp")
}

pub(crate) fn timestamp_at(trigger: DateTime<Utc>, seconds: f64) -> Result<DateTime<Utc>> {
    ensure!(
        seconds.is_finite() && seconds.abs() <= i64::MAX as f64 / 1e9,
        "Relative timestamp outside supported range"
    );
    trigger
        .checked_add_signed(chrono::Duration::nanoseconds((seconds * 1e9).round() as i64))
        .context("Timestamp outside supported date range")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exchange_formats_keep_exact_fractional_sample_periods() {
        let directory = tempfile::tempdir().unwrap();
        // A single ULP change when parsing the JSON header also breaks the
        // exact match with the binary X coordinates in a Parquet recording.
        let channel = Channel {
            name: "U".into(),
            unit: "V".into(),
            comment: String::new(),
            values: vec![1.0 / 11.0, 1.0 / 70.0, -1.0 / 53.0],
            x: XAxis::Uniform { dx: 1.0 / 11.0, x0: 0.0 },
            x_is_time: true,
            x_unit: "s".into(),
            source_x_unit: "s".into(),
            metadata: Default::default(),
        };
        let original = Dataset {
            channels: vec![channel],
            ..Default::default()
        };
        for extension in ["json", "parquet", "h5"] {
            let path = directory.path().join(format!("sample.{extension}"));
            write_dataset(&original, &path, &ExportOptions::default()).unwrap();
            let crate::io::Loaded::Dataset(restored, _) = crate::io::load(&path).unwrap() else {
                panic!("expected dataset in {extension}");
            };
            assert_eq!(restored.channels[0].x, original.channels[0].x, "{extension}");
            assert_eq!(restored.channels[0].values, original.channels[0].values, "{extension}");
        }
    }
}
