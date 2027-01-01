//! Batch conversion without starting the GUI.
use std::{
    collections::BTreeSet,
    fs,
    io::{self as std_io, Write},
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    process::ExitCode,
};

use anyhow::{Context, Result, bail, ensure};
use scientific_suite::{
    data::Dataset,
    io::{
        self, Loaded,
        export::{self, ExportOptions},
    },
    locale::Language,
    tr,
};
use serde::Serialize;

const HELP: &str = "imc_convert INPUT... [options]

Convert FAMOS/IMC3, WAV, tables, JSON, HDF5 and Parquet using the suite's importers.

  --output DIR          Output directory (default: converted)
  --format FORMAT       csv, tsv, json, raw, h5, parquet or xlsx (default: csv)
  --recursive           Search input directories recursively (no symlinks)
  --pattern GLOB        Filename filter, e.g. '*.raw' or 'measurement?.dat'
  --combine             Combine input datasets into one output dataset
  --per-channel         Write a separate file for each channel
  --delimiter CHAR      CSV/TXT delimiter; use tab or \\t for a tab
  --absolute-time       Export time columns as ISO 8601 UTC (requires triggers)
  --zero-x-offset       Subtract each channel's first X coordinate in text output
  --list                Print metadata JSON without sample arrays; do not export
  --channel NAME        Select an exact channel name (structured IMC3; repeatable)
  --time-window A B     Select inclusive seconds A to B (structured IMC3 time channels)
  --rate HZ             Sample rate for tables without a time column (default: 1000,
                        reported as an import warning)
  --check               Import and validate each input without writing outputs
  --status-json         Print a JSON report of checks, imports and exports to stdout
  --overwrite           Replace existing output files (never replace input files)
  -h, --help            Show help

Each text channel has its own X column. No resampling is performed. Missing
samples use empty text cells and JSON null. JSON/HDF5/Parquet retain the model.";

#[derive(Default)]
struct Args {
    inputs: Vec<PathBuf>,
    output: PathBuf,
    format: String,
    recursive: bool,
    pattern: Option<String>,
    combine: bool,
    per_channel: bool,
    list: bool,
    check: bool,
    status_json: bool,
    overwrite: bool,
    channels: Vec<String>,
    time_window_s: Option<(f64, f64)>,
    rate_hz: Option<f64>,
    options: ExportOptions,
}

fn main() -> ExitCode {
    Language::from_env().set();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{HELP}");
        return ExitCode::SUCCESS;
    }
    match parse_args(&args).and_then(run) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("imc_convert: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn parse_args(args: &[String]) -> Result<Args> {
    let mut result = Args {
        output: "converted".into(),
        format: "csv".into(),
        ..Default::default()
    };
    let mut i = 0;
    let mut positional = false;
    while i < args.len() {
        let value = &args[i];
        let mut next = || -> Result<&str> {
            i += 1;
            args.get(i).map(String::as_str).with_context(|| format!("{value} requires a value"))
        };
        if positional {
            result.inputs.push(value.into());
        } else {
            match value.as_str() {
                "--" => positional = true,
                "--output" | "-o" => result.output = next()?.into(),
                "--format" | "-f" => result.format = next()?.to_ascii_lowercase(),
                "--pattern" => result.pattern = Some(next()?.into()),
                "--recursive" | "-r" => result.recursive = true,
                "--combine" => result.combine = true,
                "--per-channel" => result.per_channel = true,
                "--list" => result.list = true,
                "--check" => result.check = true,
                "--status-json" => result.status_json = true,
                "--overwrite" => result.overwrite = true,
                "--channel" => result.channels.push(next()?.into()),
                "--time-window" => {
                    let start: f64 = next()?.parse().context("Invalid time-window start")?;
                    let end: f64 = next()?.parse().context("Invalid time-window end")?;
                    ensure!(start.is_finite() && end.is_finite() && start <= end, "Invalid time window");
                    result.time_window_s = Some((start, end));
                }
                "--rate" => {
                    let rate: f64 = next()?.parse().context("Invalid sample rate")?;
                    ensure!(
                        rate.is_finite() && rate > 0.0 && rate.recip().is_finite(),
                        "Sample rate must be finite and positive"
                    );
                    result.rate_hz = Some(rate);
                }
                "--absolute-time" => result.options.absolute_time = true,
                "--zero-x-offset" => result.options.zero_x_offset = true,
                "--delimiter" => {
                    let delimiter = next()?;
                    result.options.delimiter = match delimiter {
                        "tab" | "\\t" => '\t',
                        _ => {
                            ensure!(delimiter.chars().count() == 1, "Delimiter must be one character");
                            delimiter.chars().next().unwrap()
                        }
                    };
                    export::validate_delimiter(result.options.delimiter)?;
                }
                _ if value.starts_with('-') => bail!("Unknown option {value}; use --help"),
                _ => result.inputs.push(value.into()),
            }
        }
        i += 1;
    }
    ensure!(!result.inputs.is_empty(), "No inputs supplied; use --help");
    ensure!(
        !(result.list && (result.check || result.status_json)),
        "--list cannot be combined with --check or --status-json"
    );
    ensure!(
        !(result.check && (result.combine || result.per_channel)),
        "--check validates inputs independently; omit --combine and --per-channel"
    );
    ensure!(
        result.list || !(result.options.absolute_time && result.options.zero_x_offset),
        "--absolute-time cannot be combined with --zero-x-offset"
    );
    ensure!(
        matches!(
            result.format.as_str(),
            "csv" | "tsv" | "txt" | "json" | "raw" | "dat" | "h5" | "hdf5" | "parquet" | "xlsx"
        ),
        "Unsupported format '{}'",
        result.format
    );
    ensure!(
        !result.options.absolute_time || matches!(result.format.as_str(), "csv" | "tsv" | "txt") || result.list,
        "--absolute-time applies to CSV/TSV/TXT output"
    );
    ensure!(
        !result.options.zero_x_offset || matches!(result.format.as_str(), "csv" | "tsv" | "txt") || result.list,
        "--zero-x-offset applies to CSV/TSV/TXT output"
    );
    Ok(result)
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum SourceStatus {
    Ok {
        path: PathBuf,
        format: String,
        channels: usize,
        notes: Vec<String>,
        import_warnings: Vec<String>,
    },
    Failed {
        path: PathBuf,
        error: String,
    },
}

#[derive(Serialize)]
struct OutputStatus {
    // A combined output is associated with all successfully imported sources.
    source: Option<PathBuf>,
    path: PathBuf,
    channels: usize,
    status: &'static str,
    error: Option<String>,
}

#[derive(Serialize)]
struct BatchReport {
    schema_version: u32,
    mode: &'static str,
    sources: Vec<SourceStatus>,
    outputs: Vec<OutputStatus>,
    error: Option<String>,
}

fn run(args: Args) -> Result<()> {
    let mut report = args.status_json.then(|| BatchReport {
        schema_version: 1,
        mode: if args.check {
            "check"
        } else if args.combine {
            "combine"
        } else {
            "convert"
        },
        sources: Vec::new(),
        outputs: Vec::new(),
        error: None,
    });
    let result = run_batch(&args, report.as_mut());
    if let Some(mut report) = report {
        report.error = result.as_ref().err().map(|error| format!("{error:#}"));
        let mut stdout = std_io::stdout().lock();
        serde_json::to_writer_pretty(&mut stdout, &report)?;
        writeln!(stdout)?;
        stdout.flush()?;
    }
    result
}

fn run_batch(args: &Args, report: Option<&mut BatchReport>) -> Result<()> {
    let mut paths = BTreeSet::new();
    for path in &args.inputs {
        collect_inputs(path, args, &mut paths, true)?;
    }
    ensure!(!paths.is_empty(), "No matching input files found");

    let mut batch = Batch {
        args,
        paths: &paths,
        destinations: BTreeSet::new(),
        output_ready: false,
        failures: 0,
        report,
    };
    let mut datasets = Vec::new();
    let mut listings = Vec::new();
    for path in &paths {
        // One damaged file must not end the batch, even if a decoder panics.
        let loaded = guarded(|| {
            let dataset = load_dataset(path, args)?;
            if args.check {
                export::validate_dataset(&dataset)?;
            }
            Ok(dataset)
        });
        let dataset = match loaded {
            Ok(dataset) => dataset,
            Err(error) => {
                let error = format!("{error:#}");
                eprintln!("{}: {error}", path.display());
                batch.failures += 1;
                if let Some(report) = &mut batch.report {
                    report.sources.push(SourceStatus::Failed { path: path.clone(), error });
                }
                continue;
            }
        };
        for warning in &dataset.metadata.import_warnings {
            eprintln!("{}: {}: {warning}", path.display(), tr!("Warnung", "Warning"));
        }
        if let Some(report) = &mut batch.report {
            report.sources.push(SourceStatus::Ok {
                path: path.clone(),
                format: dataset.format.clone(),
                channels: dataset.channels.len(),
                notes: dataset.notes.clone(),
                import_warnings: dataset.metadata.import_warnings.clone(),
            });
        }
        if args.list {
            listings.push(export::metadata_json(&dataset));
        } else if args.check {
            eprintln!("{}: {} channels checked", path.display(), dataset.channels.len());
        } else if args.combine {
            datasets.push(dataset);
        } else {
            let stem = safe_name(&path.file_stem().unwrap_or_default().to_string_lossy());
            batch.write_outputs(dataset, &stem, Some(path))?;
        }
    }

    if args.list {
        println!("{}", serde_json::to_string_pretty(&listings)?);
    } else if args.combine {
        ensure!(batch.failures == 0, "{} input file(s) failed; no combined output was written", batch.failures);
        let combined = export::combine_datasets(&datasets)?;
        drop(datasets);
        batch.write_outputs(combined, "combined", None)?;
    }
    ensure!(batch.failures == 0, "{} file(s) failed", batch.failures);
    Ok(())
}

struct Batch<'a> {
    args: &'a Args,
    paths: &'a BTreeSet<PathBuf>,
    destinations: BTreeSet<String>,
    output_ready: bool,
    failures: usize,
    report: Option<&'a mut BatchReport>,
}

impl Batch<'_> {
    fn write_outputs(&mut self, mut dataset: Dataset, stem: &str, source: Option<&Path>) -> Result<()> {
        if !self.output_ready {
            fs::create_dir_all(&self.args.output)?;
            self.output_ready = true;
        }
        if self.args.per_channel {
            // Move each channel into the export view, without cloning samples or
            // changing dataset metadata required by the existing writers.
            let channels = std::mem::take(&mut dataset.channels);
            for channel in channels {
                let name = format!("{stem}_{}", safe_name(&channel.name));
                dataset.channels.push(channel);
                self.write_one(&dataset, &name, source);
                dataset.channels.clear();
            }
        } else {
            self.write_one(&dataset, stem, source);
        }
        Ok(())
    }

    fn write_one(&mut self, dataset: &Dataset, name: &str, source: Option<&Path>) {
        let mut sequence = 1;
        let output = loop {
            let suffix = if sequence == 1 { String::new() } else { format!("_{sequence}") };
            let filename = format!("{name}{suffix}.{}", self.args.format);
            // Windows normally resolves case variants to the same file.
            // --overwrite must never replace an earlier output from this batch.
            let key = if cfg!(windows) { filename.to_uppercase() } else { filename.clone() };
            if self.destinations.insert(key) {
                break self.args.output.join(filename);
            }
            sequence += 1;
        };
        let source_name = source.unwrap_or(&dataset.source).display();
        let error = match save(dataset, &output, self.args, self.paths) {
            Ok(()) => {
                eprintln!("{source_name}: {} channels → {}", dataset.channels.len(), output.display());
                None
            }
            Err(error) => {
                let error = format!("{error:#}");
                eprintln!("{}: {error}", output.display());
                self.failures += 1;
                Some(error)
            }
        };
        if let Some(report) = &mut self.report {
            report.outputs.push(OutputStatus {
                source: source.map(Path::to_path_buf),
                path: output,
                channels: dataset.channels.len(),
                status: if error.is_some() { "failed" } else { "ok" },
                error,
            });
        }
    }
}

fn load_dataset(path: &Path, args: &Args) -> Result<Dataset> {
    if !args.channels.is_empty() || args.time_window_s.is_some() {
        return io::imc3::read_selected_file(path, &args.channels, args.time_window_s).map(|(dataset, _)| dataset);
    }
    match io::load(path)? {
        Loaded::Dataset(ds, _) => Ok(ds),
        Loaded::Table(table) => {
            let mut config = table.suggest_config();
            if config.time_column.is_none()
                && let Some(rate) = args.rate_hz
            {
                config.fallback_rate = rate;
            }
            let dataset = table.to_dataset(&config)?;
            let assumed = config.time_column.is_none() && args.rate_hz.is_none();
            if assumed && dataset.channels.iter().any(|channel| channel.x_is_time) {
                eprintln!(
                    "{}: {} ({} Hz)",
                    path.display(),
                    tr!(
                        "ACHTUNG: keine Zeitspalte gefunden, Abtastrate nur angenommen; mit --rate HZ festlegen",
                        "CAUTION: no time column found, the sample rate is only an assumption; set it with --rate HZ"
                    ),
                    config.fallback_rate
                );
            }
            Ok(dataset)
        }
    }
}

/// Report a panic inside a third-party decoder like any other import error.
fn guarded<T>(job: impl FnOnce() -> Result<T>) -> Result<T> {
    catch_unwind(AssertUnwindSafe(job)).unwrap_or_else(|panic| {
        let reason = panic
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| panic.downcast_ref::<&str>().copied())
            .unwrap_or("unknown cause");
        bail!(
            "{}: {reason}",
            tr!("interner Fehler, Datei vermutlich beschädigt", "internal error, the file is probably damaged")
        )
    })
}

fn collect_inputs(path: &Path, args: &Args, output: &mut BTreeSet<PathBuf>, explicit: bool) -> Result<()> {
    let meta = fs::symlink_metadata(path).with_context(|| format!("Input does not exist: {}", path.display()))?;
    ensure!(
        !explicit || !meta.file_type().is_symlink(),
        "Symlink inputs are not followed: {}",
        path.display()
    );
    if meta.file_type().is_symlink() {
        return Ok(());
    }
    if meta.is_dir() {
        if !explicit
            && fs::canonicalize(&args.output)
                .ok()
                .is_some_and(|output_dir| fs::canonicalize(path).ok().is_some_and(|input_dir| input_dir == output_dir))
        {
            return Ok(());
        }
        let mut entries = fs::read_dir(path)?.map(|e| e.map(|e| e.path())).collect::<std::io::Result<Vec<_>>>()?;
        entries.sort();
        for entry in entries {
            if entry.is_dir() && !args.recursive {
                continue;
            }
            collect_inputs(&entry, args, output, false)?;
        }
    } else if meta.is_file() {
        let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        let matches = args
            .pattern
            .as_deref()
            .map(|pattern| wildcard(pattern, name))
            .unwrap_or_else(|| explicit || known_extension(path));
        if matches {
            output.insert(fs::canonicalize(path)?);
        }
    }
    Ok(())
}

fn known_extension(path: &Path) -> bool {
    path.extension().and_then(|s| s.to_str()).is_some_and(|s| {
        matches!(
            s.to_ascii_lowercase().as_str(),
            "raw"
                | "dat"
                | "imc"
                | "imc3"
                | "csv"
                | "tsv"
                | "txt"
                | "asc"
                | "json"
                | "h5"
                | "hdf"
                | "hdf5"
                | "parquet"
                | "xlsx"
                | "xlsm"
                | "xls"
                | "xlsb"
                | "ods"
                | "wav"
        )
    })
}

fn wildcard(pattern: &str, name: &str) -> bool {
    let pattern: Vec<_> = pattern.chars().collect();
    let name: Vec<_> = name.chars().collect();
    let (mut p, mut n, mut star, mut backtrack) = (0, 0, None, 0);
    while n < name.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == name[n]) {
            p += 1;
            n += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some(p);
            p += 1;
            backtrack = n;
        } else if let Some(position) = star {
            backtrack += 1;
            n = backtrack;
            p = position + 1;
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == '*' {
        p += 1;
    }
    p == pattern.len()
}

fn safe_name(name: &str) -> String {
    let name: String = name
        .chars()
        .take(100)
        .map(|c| if c.is_alphanumeric() || matches!(c, '_' | '-' | '.') { c } else { '_' })
        .collect();
    let name = name.trim_matches('.');
    if name.is_empty() { "measurement".into() } else { name.into() }
}

fn save(ds: &Dataset, path: &Path, args: &Args, inputs: &BTreeSet<PathBuf>) -> Result<()> {
    // Canonicalize the parent even for new files, so `..` and symlink directories
    // cannot make an output filename alias an input path.
    let absolute = fs::canonicalize(path.parent().unwrap_or(Path::new(".")))?.join(path.file_name().context("Output has no filename")?);
    let existing = path.exists().then(|| fs::canonicalize(path)).transpose()?;
    ensure!(
        !inputs.contains(&absolute) && existing.as_ref().is_none_or(|p| !inputs.contains(p)),
        "Refusing to overwrite an input file"
    );
    if !args.overwrite {
        // Reserve the filename atomically before any writer opens it.
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .with_context(|| format!("Output already exists or cannot be created (use --overwrite to replace): {}", path.display()))?;
    }
    let result = guarded(|| export::write_dataset(ds, path, &args.options));
    if result.is_err() && !args.overwrite {
        let _ = fs::remove_file(path);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wildcard_matches_unicode_and_backtracking() {
        assert!(wildcard("*.raw", "Messung.raw"));
        assert!(wildcard("ü?*.dat", "über.dat"));
        assert!(!wildcard("a?.raw", "abc.raw"));
        assert!(!wildcard("*.raw", "measure.dat"));
    }
    #[test]
    fn options_are_strict() {
        assert!(parse_args(&["file.raw".into(), "--delimter".into()]).is_err());
        assert!(parse_args(&["file.raw".into(), "--format".into(), "exe".into()]).is_err());
        assert!(parse_args(&["file.raw".into(), "--delimiter".into(), "::".into()]).is_err());
    }

    #[test]
    fn decoder_panics_become_import_errors() {
        let error = guarded(|| -> Result<()> { panic!("broken dictionary") }).unwrap_err();
        assert!(error.to_string().contains("broken dictionary"));
        assert_eq!(guarded(|| Ok(1)).unwrap(), 1);
    }
}
