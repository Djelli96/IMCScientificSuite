//! IMC2/IMC3 inspection for humans and validation pipelines.

use std::{path::PathBuf, process::ExitCode};

use anyhow::{Context, Result, bail, ensure};
use scientific_suite::{
    analysis::acquisition::{self, AcquisitionReview},
    data::Channel,
    io::{export, imc, imc3},
    locale::Language,
    report::fmt_num,
    tr,
};
use serde::Serialize;

const USAGE: &str = "imc-info FILE [--keys] [--values N] [--quality] [--json] [--strict]
imc-info FILE --preview [--json]
  --preview   Read only the structured IMC3 index; do not decode sample values
  --keys      Include block identifiers and byte offsets
  --values N  Show at most N X/Y pairs per channel
  --quality   Include recorded triggers, missing values and segment boundaries
  --json      Output a versioned report (also on import failure)
  --strict    Exit with failure if the import reports warnings";

fn exit_codes() -> &'static str {
    tr!(
        "Exitcodes: 0 erfolgreich, 1 Import-/Ausgabefehler, 2 Aufruffehler, 3 Importwarnung mit --strict.",
        "Exit codes: 0 succeeded, 1 import/output error, 2 invalid invocation, 3 import warning with --strict."
    )
}

#[derive(Default)]
struct Options {
    keys: bool,
    values: usize,
    json: bool,
    strict: bool,
    preview: bool,
    quality: bool,
}

#[derive(Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Ok,
    Warning,
    Error,
}

#[derive(Serialize)]
struct Diagnostic {
    severity: Status,
    code: &'static str,
    message: String,
}

#[derive(Serialize)]
struct Block {
    id: String,
    version: Option<u32>,
    byte_offset: usize,
    payload_bytes: Option<usize>,
    block_bytes: Option<usize>,
}

#[derive(Serialize)]
struct ChannelSummary {
    name: String,
    unit: String,
    x_unit: String,
    source_x_unit: String,
    samples: usize,
    finite_samples: usize,
    sample_rate_hz: Option<f64>,
    number_format: String,
    factor: f64,
    offset: f64,
    scaled: bool,
    source_x_step: Option<f64>,
    first_x: Option<f64>,
    last_x: Option<f64>,
    min: Option<f64>,
    max: Option<f64>,
    mean: Option<f64>,
    preview: Vec<[f64; 2]>,
}

impl ChannelSummary {
    fn new(channel: &Channel, info: imc::ChannelReport, preview_count: usize) -> Self {
        let mut count = 0;
        let mut min = f64::INFINITY;
        let mut max = f64::NEG_INFINITY;
        let mut mean = 0.0;
        for value in channel.values.iter().copied().filter(|value| value.is_finite()) {
            min = min.min(value);
            max = max.max(value);
            count += 1;
            // Blend two weighted values without overflowing on opposite-sign extremes.
            let weight = 1.0 / count as f64;
            mean = mean * (1.0 - weight) + value * weight;
        }
        let preview = channel
            .values
            .iter()
            .take(preview_count)
            .enumerate()
            .map(|(index, &value)| [channel.x_at(index), value])
            .collect();
        Self {
            name: channel.name.clone(),
            unit: channel.unit.clone(),
            x_unit: channel.x_unit.clone(),
            source_x_unit: info.x_unit_file,
            samples: channel.len(),
            finite_samples: count,
            sample_rate_hz: info.sample_rate_hz,
            number_format: info.number_format,
            factor: info.factor,
            offset: info.offset,
            scaled: info.scaled,
            source_x_step: matches!(channel.x, scientific_suite::data::XAxis::Uniform { .. }).then_some(info.dx_file),
            first_x: (!channel.is_empty()).then(|| channel.x_at(0)),
            last_x: (!channel.is_empty()).then(|| channel.x_at(channel.len() - 1)),
            min: (count > 0).then_some(min),
            max: (count > 0).then_some(max),
            mean: (count > 0 && mean.is_finite()).then_some(mean),
            preview,
        }
    }
}

#[derive(Serialize)]
struct Inspection {
    schema_version: u32,
    source: PathBuf,
    file_bytes: Option<usize>,
    format: Option<&'static str>,
    status: Status,
    diagnostics: Vec<Diagnostic>,
    notes: Vec<String>,
    blocks: Vec<Block>,
    channels: Vec<ChannelSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    quality: Option<AcquisitionReview>,
}

impl Inspection {
    fn inspect(source: PathBuf, options: &Options) -> Self {
        let mut report = Self {
            schema_version: 1,
            source,
            file_bytes: None,
            format: None,
            status: Status::Ok,
            diagnostics: Vec::new(),
            notes: Vec::new(),
            blocks: Vec::new(),
            channels: Vec::new(),
            quality: None,
        };
        let bytes = match std::fs::read(&report.source) {
            Ok(bytes) => bytes,
            Err(error) => {
                report.error("file_read", format!("{error}"));
                return report;
            }
        };
        report.file_bytes = Some(bytes.len());
        let decoded = if imc3::looks_like_imc3(&bytes) {
            report.format = Some("imc3");
            if options.keys {
                match imc3::inspect_blocks(&bytes) {
                    Ok(blocks) => {
                        report.blocks = blocks
                            .into_iter()
                            .map(|(id, byte_offset, block_bytes)| Block {
                                id,
                                version: None,
                                byte_offset,
                                payload_bytes: None,
                                block_bytes: Some(block_bytes),
                            })
                            .collect()
                    }
                    Err(error) => {
                        report.error("invalid_structure", format!("{error:#}"));
                        return report;
                    }
                }
            }
            imc3::read_bytes(&bytes)
        } else if imc::keys::looks_like_imc(&bytes) {
            report.format = Some("imc2");
            if options.keys {
                match imc::keys::tokenize(&bytes) {
                    Ok((keys, _)) => {
                        report.blocks = keys
                            .into_iter()
                            .map(|key| Block {
                                id: key.name_str(),
                                version: Some(key.version),
                                byte_offset: key.offset,
                                payload_bytes: Some(key.content.len()),
                                block_bytes: None,
                            })
                            .collect()
                    }
                    Err(error) => {
                        report.error("invalid_structure", format!("{error:#}"));
                        return report;
                    }
                }
            }
            imc::read_bytes(&bytes)
        } else {
            report.error("unsupported_header", "Neither an IMC2 nor a supported IMC3 header was found.".into());
            return report;
        };
        match decoded.and_then(|(dataset, channels)| {
            export::validate_dataset(&dataset)?;
            Ok((dataset, channels))
        }) {
            Ok((mut dataset, channels)) => {
                if options.quality {
                    dataset.source.clone_from(&report.source);
                    report.quality = Some(acquisition::inspect(&dataset));
                }
                report.channels = dataset
                    .channels
                    .iter()
                    .zip(channels)
                    .map(|(channel, info)| ChannelSummary::new(channel, info, options.values))
                    .collect();
                report.notes = dataset.notes;
                report
                    .diagnostics
                    .extend(dataset.metadata.import_warnings.into_iter().map(|message| Diagnostic {
                        severity: Status::Warning,
                        code: "import_warning",
                        message,
                    }));
                if !report.diagnostics.is_empty() {
                    report.status = Status::Warning;
                }
            }
            Err(error) => report.error("decode_failed", format!("{error:#}")),
        }
        report
    }

    fn error(&mut self, code: &'static str, message: String) {
        self.status = Status::Error;
        self.diagnostics.push(Diagnostic {
            severity: Status::Error,
            code,
            message,
        });
    }

    fn exit_code(&self, strict: bool) -> ExitCode {
        match self.status {
            Status::Error => ExitCode::FAILURE,
            Status::Warning if strict => ExitCode::from(3),
            _ => ExitCode::SUCCESS,
        }
    }

    fn print(&self) {
        println!("Datei      : {}", self.source.display());
        if let Some(size) = self.file_bytes {
            println!("Größe      : {size} Bytes");
        }
        if let Some(format) = self.format {
            println!("Format     : {}", format.to_ascii_uppercase());
            println!("Kanäle     : {}", self.channels.len());
        }
        for block in &self.blocks {
            let version = block.version.map(|version| format!(",{version}")).unwrap_or_default();
            if let Some(length) = block.payload_bytes {
                println!("  |{}{version} @ {:>10}  {length:>10} Bytes Nutzdaten", block.id, block.byte_offset);
            } else if let Some(length) = block.block_bytes {
                println!("  |{} @ {:>10}  {length:>10} Bytes", block.id, block.byte_offset);
            }
        }
        let number = |value: Option<f64>| value.map(fmt_num).unwrap_or_else(|| "–".into());
        for channel in &self.channels {
            println!("\n■ {}", channel.name);
            println!("    Einheit        : {}", channel.unit);
            println!("    Werte          : {} ({} endlich)", channel.samples, channel.finite_samples);
            println!("    Zahlenformat   : {}", channel.number_format);
            println!(
                "    Skalierung     : {} (roh × {} + {})",
                if channel.scaled { "angewendet" } else { "nicht angewendet" },
                fmt_num(channel.factor),
                fmt_num(channel.offset)
            );
            println!("    dx in Datei    : {} {}", number(channel.source_x_step), channel.source_x_unit);
            println!("    Abtastrate     : {} Hz", number(channel.sample_rate_hz));
            println!(
                "    X-Bereich      : {} bis {} {}",
                number(channel.first_x),
                number(channel.last_x),
                channel.x_unit
            );
            println!(
                "    Min/Max/Mittel : {} / {} / {} {}",
                number(channel.min),
                number(channel.max),
                number(channel.mean),
                channel.unit
            );
            for &[x, y] in &channel.preview {
                println!("    X = {} {}: {} {}", fmt_num(x), channel.x_unit, fmt_num(y), channel.unit);
            }
        }
        if let Some(quality) = &self.quality {
            println!("\nAufnahmequalität (Zeitstempel sind kein Synchronisationsnachweis):");
            for channel in &quality.channels {
                println!(
                    "    {}: {} fehlende und {} unendliche Werte, {} auffällige Segmentgrenzen",
                    channel.name,
                    channel.missing_samples,
                    channel.infinite_samples,
                    channel.boundaries.len()
                );
            }
        }
        for note in &self.diagnostics {
            eprintln!(
                "{} [{}]: {}",
                if note.severity == Status::Error { "Fehler" } else { "Hinweis" },
                note.code,
                note.message
            );
        }
    }
}

fn parse_args(args: impl IntoIterator<Item = String>) -> Result<(PathBuf, Options)> {
    let mut args = args.into_iter();
    let mut path = None;
    let mut options = Options::default();
    while let Some(value) = args.next() {
        match value.as_str() {
            "--keys" => options.keys = true,
            "--json" => options.json = true,
            "--strict" => options.strict = true,
            "--preview" => options.preview = true,
            "--quality" => options.quality = true,
            "--values" => {
                options.values = args
                    .next()
                    .context("--values requires a sample count")?
                    .parse()
                    .context("Invalid sample count for --values")?;
            }
            _ if !value.starts_with('-') && path.is_none() => path = Some(PathBuf::from(value)),
            _ => bail!("Unexpected argument: {value}"),
        }
    }
    ensure!(
        !options.preview || (!options.keys && options.values == 0 && !options.strict && !options.quality),
        "--preview cannot be combined with --keys, --values, --quality or --strict"
    );
    Ok((path.context("No measurement file provided")?, options))
}

fn preview(path: &std::path::Path, json: bool) -> Result<()> {
    let rows = imc3::preview_file(path);
    if json {
        let report = match &rows {
            Ok(rows) => serde_json::json!({"schema_version": 1, "source": path, "format": "imc3", "mode": "preview", "status": "ok", "channels": rows}),
            Err(error) => serde_json::json!({"schema_version": 1, "source": path, "mode": "preview", "status": "error", "error": format!("{error:#}")}),
        };
        serde_json::to_writer_pretty(std::io::stdout().lock(), &report)?;
    } else if let Ok(rows) = &rows {
        println!("{}: IMC3-Kanalindex, ohne Messwertprüfung", path.display());
        for row in rows {
            println!("{} · {} · {} Werte", row.name, row.unit, row.samples);
        }
    }
    rows.map(|_| ())
}

fn main() -> ExitCode {
    Language::from_env().set();
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| matches!(arg.as_str(), "-h" | "--help")) {
        println!("{USAGE}\n\n{}", exit_codes());
        return ExitCode::SUCCESS;
    }
    let (path, options) = match parse_args(args) {
        Ok(parsed) => parsed,
        Err(error) => {
            eprintln!("imc-info: {error:#}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    if options.preview {
        return match preview(&path, options.json) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("imc-info: {error:#}");
                ExitCode::FAILURE
            }
        };
    }
    let report = Inspection::inspect(path, &options);
    if options.json {
        let mut output = std::io::stdout().lock();
        if let Err(error) = serde_json::to_writer_pretty(&mut output, &report) {
            eprintln!("imc-info: {error}");
            return ExitCode::FAILURE;
        }
    } else {
        report.print();
    }
    report.exit_code(options.strict)
}
