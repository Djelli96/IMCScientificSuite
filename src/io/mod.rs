//! Datei-Import.
//!
//! Die Erkennung erfolgt am **Inhalt**, nicht an der Endung: Eine `.raw`/`.dat`-Datei,
//! die mit `|CF,` beginnt, ist eine IMC-Datei und wird ausschließlich vom IMC-Parser
//! gelesen. Es gibt bewusst keinen „Binär-Fallback“, der Bytes blind als float32/int16
//! interpretiert – der hat in der alten Version scheinbar gültige, aber falsche
//! Signale erzeugt.

pub mod excel;
pub mod export;
pub mod hdf5;
pub mod imc;
pub mod imc3;
pub mod parquet;
pub mod raw_export;
pub mod tabular;
pub mod text;
mod wav;

use std::{
    fs::File,
    io::{BufRead, BufReader, Read},
    path::Path,
};

use anyhow::{Context, Result, bail};

use crate::data::{Dataset, RawTable};

/// Write beside the destination, then replace it only after the writer and sync succeed.
/// The temporary path keeps the extension for writers that dispatch by format.
/// A replaced file keeps its mode; a new one gets the usual 0666 minus umask.
pub fn write_atomic(path: &Path, f: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    let parent = path.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    let mut suffix = std::ffi::OsString::new();
    if let Some(ext) = path.extension() {
        suffix.push(".");
        suffix.push(ext);
    }
    let mut builder = tempfile::Builder::new();
    builder.prefix(".tmp-").suffix(&suffix);
    #[cfg(unix)]
    let existing_mode = {
        use std::{fs::Permissions, os::unix::fs::PermissionsExt};
        let mode = std::fs::metadata(path).ok().map(|metadata| metadata.permissions().mode() & 0o777);
        if mode.is_none() {
            // The operating system subtracts the umask when creating the file.
            // Replacements stay private until the mode is copied below.
            builder.permissions(Permissions::from_mode(0o666));
        }
        mode.map(Permissions::from_mode)
    };
    let temp = builder.tempfile_in(parent)?;
    f(temp.path())?;
    // Reopen the path because the callback may itself atomically replace it.
    std::fs::OpenOptions::new().write(true).open(temp.path())?.sync_all()?;
    #[cfg(unix)]
    if let Some(mode) = existing_mode {
        std::fs::set_permissions(temp.path(), mode)?;
    }
    temp.into_temp_path()
        .persist(path)
        .with_context(|| tr_fmt!("Datei '{}' konnte nicht ersetzt werden", "Could not replace file '{}'", path.display()))?;
    Ok(())
}

/// Ergebnis eines Imports.
pub enum Loaded {
    /// Datei mit vollständiger Metainformation (IMC)
    Dataset(Dataset, Vec<imc::ChannelReport>),
    /// Tabelle – Zeitachse muss noch konfiguriert werden
    Table(RawTable),
}

pub fn load(path: &Path) -> Result<Loaded> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    if matches!(ext.as_str(), "xlsx" | "xlsm" | "xls" | "xlsb" | "ods") {
        return Ok(Loaded::Table(excel::read_excel(path)?));
    }

    if matches!(ext.as_str(), "h5" | "hdf5" | "hdf") {
        return Ok(Loaded::Dataset(hdf5::read_file(path)?, Vec::new()));
    }
    if ext == "parquet" {
        return Ok(Loaded::Dataset(parquet::read_file(path)?, Vec::new()));
    }
    if ext == "json" {
        return Ok(Loaded::Dataset(export::read_json(path)?, Vec::new()));
    }
    let read_error = || tr_fmt!("Datei '{}' kann nicht gelesen werden", "Could not read file '{}'", path.display());
    let mut file = BufReader::new(File::open(path).with_context(read_error)?);
    if imc3::looks_like_structured(file.fill_buf().with_context(read_error)?) {
        let (dataset, reports) = imc3::read_selected_file(path, &[], None).context("IMC3 import failed")?;
        return loaded_imc3(path, dataset, reports);
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).with_context(read_error)?;
    if bytes.starts_with(b"PAR1") {
        return Ok(Loaded::Dataset(parquet::read_file(path)?, Vec::new()));
    }
    if bytes.starts_with(b"\x89HDF\r\n\x1a\n") {
        return Ok(Loaded::Dataset(hdf5::read_file(path)?, Vec::new()));
    }
    if imc3::looks_like_imc3(&bytes) {
        let (dataset, reports) = imc3::read_bytes(&bytes).context("IMC3 import failed")?;
        return loaded_imc3(path, dataset, reports);
    }
    if imc::keys::looks_like_imc(&bytes) {
        let (mut ds, reports) = imc::read_bytes(&bytes).context(tr!("IMC-RAW-Datei konnte nicht gelesen werden", "Could not read the IMC RAW file"))?;
        ds.source = path.to_path_buf();
        return Ok(Loaded::Dataset(ds, reports));
    }
    if ext == "wav" || wav::looks_like(&bytes) {
        let mut dataset = wav::read_bytes(&bytes).context("WAV import failed")?;
        dataset.source = path.to_path_buf();
        return Ok(Loaded::Dataset(dataset, Vec::new()));
    }
    if is_probably_binary(&bytes) {
        bail!(
            "{}",
            tr_fmt!(
                "'{}' ist eine Binärdatei, aber keine IMC-RAW-Datei (beginnt nicht mit '|CF,').\n\
                 Unbekannte Binärformate werden nicht geraten, um falsche Messwerte zu vermeiden.",
                "'{}' is a binary file but not an IMC RAW file (it does not start with '|CF,').\n\
                 The application does not guess unknown binary formats, to avoid producing incorrect measurement values.",
                path.display()
            )
        );
    }
    let mut table = text::read_text(&bytes)?;
    table.source = path.to_path_buf();
    table.format = format!("Text ({})", ext.to_uppercase());
    Ok(Loaded::Table(table))
}

fn loaded_imc3(path: &Path, mut ds: Dataset, mut reports: Vec<imc::ChannelReport>) -> Result<Loaded> {
    ds.source = path.into();
    if let [channel] = ds.channels.as_mut_slice()
        && (channel.name.is_empty() || channel.name == "channel")
    {
        channel.name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        if let [report] = reports.as_mut_slice() {
            report.name.clone_from(&channel.name);
        }
    }
    export::validate_dataset(&ds)?;
    Ok(Loaded::Dataset(ds, reports))
}

fn is_probably_binary(bytes: &[u8]) -> bool {
    if bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]) {
        return false;
    }
    let sample = &bytes[..bytes.len().min(8192)];
    if sample.is_empty() {
        return false;
    }
    let ctrl = sample.iter().filter(|&&b| b == 0 || (b < 0x09) || (0x0E..0x20).contains(&b)).count();
    ctrl * 100 / sample.len() > 2
}
