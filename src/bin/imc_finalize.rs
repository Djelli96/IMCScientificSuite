//! Finalize an explicitly completed recording without connecting to STUDIO.

use std::{
    env,
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{BufReader, Read, Write},
    path::{Component, Path, PathBuf},
    process::ExitCode,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail, ensure};
use scientific_suite::{
    acceptance::{TestProfile, Verdict, evaluate, verdict_priority_note},
    acceptance_report::{RunIdentity, write_run_json, write_run_pdf},
    locale::Language,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const JSON: &str = "report.json";
const PDF: &str = "report.pdf";
const MANIFEST: &str = "handoff.json";
const VERSION: u32 = 1;
const HELP: &str = "imc_finalize --recording FILE --profile FILE --run-id ID --output DIR
imc_finalize --folder DIR --measurement FILE_NAME --profile FILE --run-id ID --output DIR

Finalize one completed recording. The input must already have been closed by
its producer. For a folder, supply the exact file name; no scanning is done.
Use one unique run ID per recording in the configured output root. A retry
with the same recording and profile reuses verified reports without rewriting.
Reports are written to DIR/ID/{report.json, report.pdf, handoff.json}.

Exit codes: 0 passed, 1 failed, 2 inconclusive, 3 handoff/usage/output error.";

struct Args {
    recording: PathBuf,
    profile: PathBuf,
    run_id: String,
    output: PathBuf,
}

fn main() -> ExitCode {
    Language::from_env().set();
    let args: Vec<OsString> = env::args_os().skip(1).collect();
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!("{HELP}\n{}", verdict_priority_note());
        return ExitCode::SUCCESS;
    }
    match parse_args(args).and_then(run) {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("imc_finalize: {error:#}");
            ExitCode::from(3)
        }
    }
}

fn parse_args(args: Vec<OsString>) -> Result<Args> {
    let mut args = args.into_iter();
    let (mut recording, mut folder, mut measurement, mut profile, mut run_id, mut output) = (None, None, None, None, None, None);
    while let Some(flag) = args.next() {
        let target = match flag.to_str() {
            Some("--recording") => &mut recording,
            Some("--folder") => &mut folder,
            Some("--measurement") => &mut measurement,
            Some("--profile") => &mut profile,
            Some("--run-id") => &mut run_id,
            Some("--output") => &mut output,
            _ => bail!("Unknown option {:?}; use --help", flag),
        };
        ensure!(target.is_none(), "Repeated option {:?}", flag);
        *target = Some(
            args.next()
                .filter(|value| !value.is_empty())
                .with_context(|| format!("{flag:?} requires a value"))?,
        );
    }

    let recording = match (recording, folder, measurement) {
        (Some(recording), None, None) => checked_file(Path::new(&recording))?,
        (None, Some(folder), Some(measurement)) => select_from_folder(Path::new(&folder), Path::new(&measurement))?,
        _ => bail!("Supply --recording FILE or --folder DIR with --measurement FILE_NAME"),
    };
    let profile = checked_file(Path::new(&profile.context("--profile is required")?))?;
    let run_id = run_id
        .context("--run-id is required")?
        .into_string()
        .map_err(|_| anyhow::anyhow!("Run ID must be ASCII"))?;
    validate_run_id(&run_id)?;
    let output = PathBuf::from(output.context("--output is required")?);
    Ok(Args {
        recording,
        profile,
        run_id,
        output,
    })
}

fn checked_file(path: &Path) -> Result<PathBuf> {
    let path = path.canonicalize().with_context(|| format!("Cannot resolve {}", path.display()))?;
    ensure!(path.is_file(), "Not a regular file: {}", path.display());
    Ok(path)
}

fn select_from_folder(folder: &Path, measurement: &Path) -> Result<PathBuf> {
    let mut components = measurement.components();
    ensure!(
        matches!(components.next(), Some(Component::Normal(name)) if name == measurement.as_os_str()) && components.next().is_none(),
        "--measurement must be a file name, not a path"
    );
    let folder = folder.canonicalize().with_context(|| format!("Cannot resolve folder {}", folder.display()))?;
    ensure!(folder.is_dir(), "Not a folder: {}", folder.display());
    let recording = checked_file(&folder.join(measurement))?;
    ensure!(
        recording.parent() == Some(folder.as_path()),
        "Measurement file must be inside the completed folder"
    );
    Ok(recording)
}

fn validate_run_id(id: &str) -> Result<()> {
    let valid_alphanum = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit();
    ensure!(
        id.len() <= 64 && id.bytes().next().is_some_and(valid_alphanum) && id.bytes().all(|c| valid_alphanum(c) || matches!(c, b'_' | b'-')),
        "Run ID must be 1–64 lowercase letters, digits, underscores or hyphens, beginning with a letter or digit"
    );
    ensure!(
        !matches!(id, "con" | "prn" | "aux" | "nul")
            && !id
                .strip_prefix("com")
                .or_else(|| id.strip_prefix("lpt"))
                .is_some_and(|suffix| suffix.len() == 1 && suffix.as_bytes()[0].is_ascii_digit()),
        "Run ID is a reserved device name"
    );
    Ok(())
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Inputs {
    run_id: String,
    recording: PathBuf,
    recording_sha256: String,
    profile_sha256: String,
}

#[derive(Serialize, Deserialize)]
struct Manifest {
    schema_version: u32,
    inputs: Inputs,
    report_json_sha256: String,
    report_pdf_sha256: String,
    exit_code: u8,
}

struct Outcome {
    exit_code: u8,
    reused: bool,
}

#[derive(Serialize)]
struct Receipt {
    schema_version: u32,
    run_id: String,
    state: &'static str,
    verdict: &'static str,
    report_json: PathBuf,
    report_pdf: PathBuf,
}

fn run(args: Args) -> Result<u8> {
    let output = args.output.join(&args.run_id);
    let outcome = finalize(&args.output, &args.run_id, &args.recording, &args.profile, |inputs, staging| {
        let profile = TestProfile::read(&args.profile)?;
        let report = evaluate(&profile, &inputs.recording)?;
        ensure!(
            inputs.recording_sha256 == hash_file(&inputs.recording)? && inputs.profile_sha256 == hash_file(&args.profile)?,
            "The recording or profile changed during finalization; no reports were published"
        );
        let identity = RunIdentity {
            id: inputs.run_id.clone(),
            recording_sha256: inputs.recording_sha256.clone(),
        };
        write_run_json(&report, &identity, &staging.join(JSON))?;
        write_run_pdf(&report, &identity, &staging.join(PDF))?;
        Ok(match report.verdict {
            Verdict::Pass => 0,
            Verdict::Fail => 1,
            Verdict::Inconclusive => 2,
        })
    })?;
    let result = Receipt {
        schema_version: VERSION,
        run_id: args.run_id,
        state: if outcome.reused { "already_finalized" } else { "finalized" },
        verdict: match outcome.exit_code {
            0 => "pass",
            1 => "fail",
            _ => "inconclusive",
        },
        report_json: output.join(JSON),
        report_pdf: output.join(PDF),
    };
    let mut stdout = std::io::stdout().lock();
    serde_json::to_writer(&mut stdout, &result)?;
    writeln!(stdout)?;
    stdout.flush()?;
    Ok(outcome.exit_code)
}

fn finalize(output: &Path, run_id: &str, recording: &Path, profile: &Path, generate: impl FnOnce(&Inputs, &Path) -> Result<u8>) -> Result<Outcome> {
    fs::create_dir_all(output).with_context(|| format!("Cannot create output root {}", output.display()))?;
    let target = output.join(run_id);
    let lock_path = output.join(format!(".{run_id}.lock"));
    // Keep the lock file in place: deleting it would let concurrent waiters
    // lock different files for the same run. The OS releases the lock on exit.
    let lock = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&lock_path)?;
    lock.lock().with_context(|| format!("Cannot lock run '{run_id}'"))?;
    let inputs = Inputs {
        run_id: run_id.into(),
        recording: recording.into(),
        recording_sha256: hash_file(recording)?,
        profile_sha256: hash_file(profile)?,
    };
    match fs::symlink_metadata(&target) {
        Ok(meta) => {
            ensure!(
                meta.is_dir() && !meta.file_type().is_symlink(),
                "Run target already exists: {}",
                target.display()
            );
            return reuse(&target, &inputs);
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }

    let staging = Staging::new(output, run_id)?;
    let exit_code = generate(&inputs, &staging.path)?;
    let manifest = Manifest {
        schema_version: VERSION,
        inputs,
        report_json_sha256: hash_file(&staging.path.join(JSON))?,
        report_pdf_sha256: hash_file(&staging.path.join(PDF))?,
        exit_code,
    };
    let mut file = File::create_new(staging.path.join(MANIFEST))?;
    serde_json::to_writer_pretty(&mut file, &manifest)?;
    writeln!(file)?;
    file.sync_all()?;
    drop(file);
    staging.publish(&target)?;
    Ok(Outcome { exit_code, reused: false })
}

fn reuse(directory: &Path, inputs: &Inputs) -> Result<Outcome> {
    let file = File::open(directory.join(MANIFEST)).context("Existing run does not have a handoff manifest; no files were replaced")?;
    let previous: Manifest = serde_json::from_reader(BufReader::new(file)).context("Existing run has an unreadable handoff manifest")?;
    ensure!(
        previous.schema_version == VERSION && previous.exit_code <= 2,
        "Existing run has unsupported metadata"
    );
    ensure!(
        previous.inputs == *inputs,
        "Run ID '{}' is already assigned to another recording or profile",
        inputs.run_id
    );
    ensure!(
        hash_file(&directory.join(JSON))? == previous.report_json_sha256 && hash_file(&directory.join(PDF))? == previous.report_pdf_sha256,
        "Existing reports do not match the handoff manifest; no files were replaced"
    );
    Ok(Outcome {
        exit_code: previous.exit_code,
        reused: true,
    })
}

fn hash_file(path: &Path) -> Result<String> {
    File::open(path)
        .and_then(hash_reader)
        .with_context(|| format!("Cannot hash {}", path.display()))
}

fn hash_reader(mut source: impl Read) -> std::io::Result<String> {
    use std::fmt::Write as _;

    let mut hash = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        let count = source.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
    }
    let mut hex = String::with_capacity(64);
    for byte in hash.finalize().iter() {
        write!(&mut hex, "{byte:02x}").expect("writing to a String cannot fail");
    }
    Ok(hex)
}

struct Staging {
    path: PathBuf,
    published: bool,
}

impl Staging {
    fn new(output: &Path, id: &str) -> Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let next = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = output.join(format!(".{id}.partial-{}-{now}-{next}", std::process::id()));
        fs::create_dir(&path)?;
        Ok(Self { path, published: false })
    }

    fn publish(mut self, target: &Path) -> Result<()> {
        ensure!(
            matches!(fs::symlink_metadata(target), Err(error) if error.kind() == std::io::ErrorKind::NotFound),
            "Run target appeared during evaluation; no reports were replaced"
        );
        fs::rename(&self.path, target).with_context(|| format!("Cannot publish completed run at {}", target.display()))?;
        self.published = true;
        Ok(())
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        if self.published {
            return;
        }
        for name in [JSON, PDF, MANIFEST] {
            let _ = fs::remove_file(self.path.join(name));
        }
        let _ = fs::remove_dir(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture(Staging);

    impl Fixture {
        fn new() -> Self {
            let fixture = Self(Staging::new(&env::temp_dir(), "imc-finalize-test").unwrap());
            fs::write(fixture.recording(), b"recording").unwrap();
            fs::write(fixture.profile(), b"profile").unwrap();
            fixture
        }

        fn recording(&self) -> PathBuf {
            self.0.path.join("measurement.raw")
        }

        fn profile(&self) -> PathBuf {
            self.0.path.join("profile.json")
        }

        fn output(&self) -> PathBuf {
            self.0.path.join("results")
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0.path);
        }
    }

    fn reports(_: &Inputs, directory: &Path) -> Result<u8> {
        fs::write(directory.join(JSON), b"test json")?;
        fs::write(directory.join(PDF), b"test pdf")?;
        Ok(2)
    }

    #[test]
    fn accepts_only_portable_run_ids_and_one_file_name_in_completed_folders() {
        let fixture = Fixture::new();
        assert!(validate_run_id("site-a_001").is_ok());
        for id in ["", "../001", "C:1", "Run-001", "con", "com1", "lpt9"] {
            assert!(validate_run_id(id).is_err(), "unexpected valid ID {id:?}");
        }
        assert_eq!(
            select_from_folder(&fixture.0.path, Path::new("measurement.raw")).unwrap(),
            fixture.recording().canonicalize().unwrap()
        );
        assert!(select_from_folder(&fixture.0.path, Path::new("../measurement.raw")).is_err());
        assert!(select_from_folder(&fixture.0.path, Path::new("measurement.raw/")).is_err());
    }

    #[test]
    fn completed_results_are_reused_but_never_replaced_on_conflict() {
        let fixture = Fixture::new();
        let (output, recording, profile) = (fixture.output(), fixture.recording(), fixture.profile());
        let result = finalize(&output, "run-1", &recording, &profile, reports).unwrap();
        assert!(!result.reused);
        assert_eq!(result.exit_code, 2);
        let retry = finalize(&output, "run-1", &recording, &profile, |_, _| unreachable!()).unwrap();
        assert!(retry.reused);
        assert_eq!(retry.exit_code, 2);
        let report_path = output.join("run-1").join(JSON);
        fs::write(&profile, b"revision").unwrap();
        assert!(finalize(&output, "run-1", &recording, &profile, |_, _| unreachable!()).is_err());
        assert_eq!(fs::read(&report_path).unwrap(), b"test json");

        fs::write(&profile, b"profile").unwrap();
        fs::write(&recording, b"replacement recording").unwrap();
        assert!(finalize(&output, "run-1", &recording, &profile, |_, _| unreachable!()).is_err());
        assert_eq!(fs::read(&report_path).unwrap(), b"test json");
        fs::write(&recording, b"recording").unwrap();
        fs::write(&report_path, b"unrelated edit").unwrap();
        assert!(finalize(&output, "run-1", &recording, &profile, |_, _| unreachable!()).is_err());
        assert_eq!(fs::read(&report_path).unwrap(), b"unrelated edit");
    }

    #[test]
    fn incomplete_generation_is_not_published_or_confused_with_existing_output() {
        let fixture = Fixture::new();
        let (output, recording, profile) = (fixture.output(), fixture.recording(), fixture.profile());
        let result = finalize(&output, "run-2", &recording, &profile, |_, staging| {
            fs::write(staging.join(JSON), b"partial")?;
            bail!("PDF writing failed");
        });
        assert!(result.is_err());
        let destination = output.join("run-2");
        assert!(!destination.exists());
        fs::create_dir(&destination).unwrap();
        fs::write(destination.join(JSON), b"user file").unwrap();
        assert!(finalize(&output, "run-2", &recording, &profile, |_, _| unreachable!()).is_err());
        assert_eq!(fs::read(destination.join(JSON)).unwrap(), b"user file");
    }

    #[test]
    fn sha256_has_documented_encoding() {
        assert_eq!(
            hash_reader(&b"abc"[..]).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
