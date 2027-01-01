//! Rust-only imc STUDIO launch and measurement replay prototype.

use std::{
    ffi::{OsStr, OsString},
    io::{BufWriter, Write, stdout},
    net::{Ipv4Addr, SocketAddrV4, TcpStream},
    path::PathBuf,
    process::ExitCode,
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use scientific_suite::{
    analysis::pulse::{PeakMode, measured_peak},
    data::{Channel, Dataset, Segment, XAxis, metadata::samples},
    io::{self, Loaded, export::validate_dataset},
    locale::Language,
    studio::{StudioAction, StudioLaunch},
};
use serde::Serialize;

const HELP: &str = "imc_studio — imc STUDIO integration prototype

  launch --studio FILE.exe --experiment FILE.imcstudio|IMCDB_REFERENCE
         [--action open|measure|sequence] [--dry-run]
  replay MEASUREMENT [--channel NAME] [--chunk-size COUNT] [--pause-ms MS] [--connect PORT]
  demo [--chunk-size COUNT] [--pause-ms MS] [--connect PORT]

launch starts a new STUDIO instance on Windows; it cannot attach to or stop
a live measurement. The default action only opens the experiment. --dry-run
prints the executable and arguments without starting anything.
Database example: imcDB://DB\\StandardProject\\MyExperiment
replay and demo emit newline-delimited JSON for offline integration tests.
--connect sends the same read-only stream to the Suite on localhost.
Blocks are emitted in channel order, not real-time acquisition order.";

fn main() -> ExitCode {
    Language::from_env().set();
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.is_empty() || args.iter().any(|argument| argument == "--help" || argument == "-h") {
        println!("{HELP}");
        return ExitCode::SUCCESS;
    }
    let mut args = args.into_iter();
    let command = args.next();

    let mut output = BufWriter::new(stdout().lock());
    match run(command.as_deref(), args, &mut output) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("imc_studio: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(command: Option<&OsStr>, mut args: impl Iterator<Item = OsString>, output: &mut impl Write) -> Result<()> {
    match command.and_then(OsStr::to_str) {
        Some("launch") => Launch::parse(args)?.run(output),
        Some("replay") => {
            let path = PathBuf::from(required_value(&mut args, "replay")?);
            let options = ReplayOptions::parse(args, true)?;
            let dataset = match io::load(&path)? {
                Loaded::Dataset(dataset, _) => dataset,
                Loaded::Table(table) => table.to_dataset(&table.suggest_config())?,
            };
            send_preview(&dataset, "file", &options, output)
        }
        Some("demo") => send_preview(&demo_dataset(), "simulation", &ReplayOptions::parse(args, false)?, output),
        _ => bail!("Unknown command; use --help"),
    }
}

fn required_value(args: &mut impl Iterator<Item = OsString>, option: &str) -> Result<OsString> {
    args.next().with_context(|| format!("{option} requires a value"))
}

struct Launch {
    command: StudioLaunch,
    dry_run: bool,
}

impl Launch {
    fn parse(mut args: impl Iterator<Item = OsString>) -> Result<Self> {
        let mut studio = None;
        let mut experiment = None;
        let mut action = StudioAction::default();
        let mut dry_run = false;
        while let Some(option) = args.next() {
            match option.to_str() {
                Some("--studio") => studio = Some(required_value(&mut args, "--studio")?),
                Some("--experiment") => experiment = Some(required_value(&mut args, "--experiment")?),
                Some("--dry-run") => dry_run = true,
                Some("--action") => {
                    action = match required_value(&mut args, "--action")?.to_str() {
                        Some("open") => StudioAction::Open,
                        Some("measure") => StudioAction::Measure,
                        Some("sequence") => StudioAction::Sequence,
                        _ => bail!("--action must be open, measure or sequence"),
                    };
                }
                _ => bail!("Unknown launch option: {}", option.to_string_lossy()),
            }
        }
        let studio = PathBuf::from(studio.context("--studio is required")?);
        let experiment = experiment.context("--experiment is required")?;
        Ok(Self {
            command: StudioLaunch::from_argument(&studio, &experiment, action)?,
            dry_run,
        })
    }

    fn run(&self, output: &mut impl Write) -> Result<()> {
        let arguments: Vec<_> = self.command.arguments().map(OsStr::to_string_lossy).collect();
        let pid = if self.dry_run { None } else { Some(self.command.spawn()?) };
        write_message(
            output,
            &serde_json::json!({
                "status": if self.dry_run { "dry_run" } else { "process_started" },
                "program": self.command.executable().to_string_lossy(),
                "arguments": arguments,
                "pid": pid,
            }),
        )
    }
}

struct ReplayOptions {
    channel: Option<OsString>,
    chunk_size: usize,
    pause: Duration,
    connect: Option<u16>,
}

impl ReplayOptions {
    fn parse(mut args: impl Iterator<Item = OsString>, allow_channel: bool) -> Result<Self> {
        let mut options = Self {
            channel: None,
            chunk_size: 1024,
            pause: Duration::ZERO,
            connect: None,
        };
        while let Some(option) = args.next() {
            match option.to_str() {
                Some("--channel") if allow_channel => options.channel = Some(required_value(&mut args, "--channel")?),
                Some("--chunk-size") => {
                    let value = required_value(&mut args, "--chunk-size")?;
                    options.chunk_size = value.to_str().context("Invalid chunk size")?.parse().context("Invalid chunk size")?;
                    ensure!((1..=65_536).contains(&options.chunk_size), "--chunk-size must be between 1 and 65536");
                }
                Some("--pause-ms") => {
                    let value = required_value(&mut args, "--pause-ms")?;
                    let millis = value.to_str().context("Invalid pause")?.parse().context("Invalid pause")?;
                    options.pause = Duration::from_millis(millis);
                }
                Some("--connect") => {
                    let value = required_value(&mut args, "--connect")?;
                    let port = value.to_str().context("Invalid localhost port")?.parse().context("Invalid localhost port")?;
                    ensure!(port != 0, "A nonzero localhost port is required");
                    options.connect = Some(port);
                }
                _ => bail!("Unknown replay option: {}", option.to_string_lossy()),
            }
        }
        Ok(options)
    }
}

fn send_preview(dataset: &Dataset, mode: &str, options: &ReplayOptions, output: &mut impl Write) -> Result<()> {
    if let Some(port) = options.connect {
        let address = SocketAddrV4::new(Ipv4Addr::LOCALHOST, port);
        let socket =
            TcpStream::connect_timeout(&address.into(), Duration::from_secs(3)).with_context(|| format!("Cannot connect to Suite preview at {address}"))?;
        socket.set_write_timeout(Some(Duration::from_secs(3)))?;
        replay(dataset, mode, options, &mut BufWriter::new(socket))
    } else {
        replay(dataset, mode, options, output)
    }
}

#[derive(Serialize)]
struct Peak {
    index: usize,
    x: f64,
    y: f64,
}

#[derive(Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum ReplayEvent<'a> {
    Started {
        protocol: u32,
        mode: &'a str,
        source: &'a str,
        format: &'a str,
        channels: usize,
        trigger_time: Option<&'a str>,
        notes: &'a [String],
    },
    Channel {
        id: usize,
        name: &'a str,
        unit: &'a str,
        x_unit: &'a str,
        x_is_time: bool,
        trigger_time: Option<&'a str>,
        samples: usize,
        segments: &'a [Segment],
    },
    Samples {
        channel: usize,
        start: usize,
        x: &'a [f64],
        #[serde(serialize_with = "samples::serialize")]
        y: &'a [f64],
    },
    ChannelFinished {
        channel: usize,
        peak: Option<Peak>,
    },
    Finished {
        channels: usize,
    },
}

fn replay(dataset: &Dataset, mode: &str, options: &ReplayOptions, output: &mut impl Write) -> Result<()> {
    validate_dataset(dataset)?;
    let channels: Vec<_> = dataset
        .channels
        .iter()
        .enumerate()
        .filter(|(_, channel)| options.channel.as_deref().is_none_or(|name| name == OsStr::new(&channel.name)))
        .collect();
    ensure!(!channels.is_empty(), "No matching measurement channels");
    ensure!(options.channel.is_none() || channels.len() == 1, "The selected channel name is ambiguous");
    let channel_count = channels.len();
    write_message(
        output,
        &ReplayEvent::Started {
            protocol: 1,
            mode,
            source: &dataset.source.to_string_lossy(),
            format: &dataset.format,
            channels: channel_count,
            trigger_time: dataset.trigger_time.as_deref(),
            notes: &dataset.notes,
        },
    )?;
    for (id, channel) in channels {
        write_message(
            output,
            &ReplayEvent::Channel {
                id,
                name: &channel.name,
                unit: &channel.unit,
                x_unit: &channel.x_unit,
                x_is_time: channel.x_is_time,
                trigger_time: channel.metadata.trigger_time.as_deref().or(dataset.trigger_time.as_deref()),
                samples: channel.len(),
                segments: &channel.metadata.segments,
            },
        )?;
        for (block, y) in channel.values.chunks(options.chunk_size).enumerate() {
            if block > 0 && !options.pause.is_zero() {
                std::thread::sleep(options.pause);
            }
            let start = block * options.chunk_size;
            let x: Vec<_> = (start..start + y.len()).map(|index| channel.x_at(index)).collect();
            ensure!(
                x.iter().all(|coordinate| coordinate.is_finite()),
                "Channel '{}': X coordinate overflow",
                channel.name
            );
            write_message(output, &ReplayEvent::Samples { channel: id, start, x: &x, y })?;
        }
        let peak = measured_peak(channel, None, PeakMode::Absolute).map(|p| Peak {
            index: p.index,
            x: p.time,
            y: p.value,
        });
        write_message(output, &ReplayEvent::ChannelFinished { channel: id, peak })?;
    }
    write_message(output, &ReplayEvent::Finished { channels: channel_count })
}

fn write_message(output: &mut impl Write, value: &impl Serialize) -> Result<()> {
    serde_json::to_writer(&mut *output, value)?;
    output.write_all(b"\n")?;
    output.flush()?;
    Ok(())
}

fn demo_dataset() -> Dataset {
    Dataset {
        format: "Simulated current pulse".into(),
        channels: vec![Channel {
            name: "Current".into(),
            unit: "A".into(),
            comment: String::new(),
            values: vec![0.0, 0.1, 0.2, 2.0, 8.0, 12.0, 7.5, 1.0, 0.2, 0.0],
            x: XAxis::Uniform { dx: 0.001, x0: 0.0 },
            x_is_time: true,
            x_unit: "s".into(),
            source_x_unit: "s".into(),
            metadata: Default::default(),
        }],
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn args(values: &[&str]) -> impl Iterator<Item = OsString> {
        values.iter().map(OsString::from)
    }

    #[test]
    fn launch_maps_documented_actions_without_shell_arguments() {
        for (action, expected) in [
            ("open", None),
            ("measure", Some("/do[StartMeasurement]")),
            ("sequence", Some("/do[StartSequencer]")),
        ] {
            let launch = Launch::parse(args(&[
                "--studio",
                "imc Studio.exe",
                "--experiment",
                "Prüfung (1).imcStudio",
                "--action",
                action,
                "--dry-run",
            ]))
            .unwrap();
            let mut output = Vec::new();
            launch.run(&mut output).unwrap();
            let plan: Value = serde_json::from_slice(&output).unwrap();
            assert_eq!(plan["status"], "dry_run");
            assert!(plan["arguments"][0].as_str().unwrap().ends_with("Prüfung (1).imcStudio"));
            assert_eq!(plan["arguments"].as_array().unwrap().len(), if expected.is_some() { 2 } else { 1 });
            assert_eq!(plan["arguments"][1].as_str(), expected);
        }
    }

    #[test]
    fn launch_keeps_database_reference_as_one_argument() {
        let target = r"imcDB://{DB}\Prüfstand & Labor\Messung (1)";
        for action in [None, Some("measure"), Some("sequence")] {
            let mut values = vec!["--studio", "imc Studio.exe", "--experiment", target, "--dry-run"];
            if let Some(action) = action {
                values.extend(["--action", action]);
            }
            let mut output = Vec::new();
            Launch::parse(args(&values)).unwrap().run(&mut output).unwrap();
            let plan: Value = serde_json::from_slice(&output).unwrap();
            assert_eq!(plan["status"], "dry_run");
            let expected = match action {
                Some("measure") => serde_json::json!([target, "/do[StartMeasurement]"]),
                Some("sequence") => serde_json::json!([target, "/do[StartSequencer]"]),
                _ => serde_json::json!([target]),
            };
            assert_eq!(plan["arguments"], expected);
        }
    }

    #[test]
    fn launch_rejects_malformed_database_references() {
        for target in [
            "imcDB://",
            r"imcDB://DB\Project",
            r"imcDB://DB\\Run",
            r"imcDB://DB\..\Run",
            r"imcDB://DB\Project\Run\",
            "imcDB://DB/Project/Run",
            "imcDB://DB\\Project\\Run\nOther",
        ] {
            assert!(
                Launch::parse(args(&["--studio", "imc Studio.exe", "--experiment", target, "--dry-run"])).is_err(),
                "{target:?}"
            );
        }
    }

    #[test]
    fn replay_keeps_gaps_and_special_values_and_reports_original_peak() {
        let mut dataset = demo_dataset();
        let channel = &mut dataset.channels[0];
        channel.values = vec![1.0, f64::NAN, -7.0, f64::INFINITY, 3.0];
        channel.x = XAxis::Explicit(vec![0.0, 0.1, 0.9, 0.95, 1.0]);
        let options = ReplayOptions::parse(args(&["--chunk-size", "2"]), true).unwrap();
        let mut output = Vec::new();
        replay(&dataset, "file", &options, &mut output).unwrap();
        let events: Vec<Value> = String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(events[0]["protocol"], 1);
        assert_eq!(events[1]["unit"], "A");
        assert!(events[2]["y"][1].is_null());
        assert_eq!(events[3]["start"], 2);
        assert_eq!(events[3]["x"][0], 0.9);
        assert_eq!(events[3]["y"][1], "Infinity");
        assert_eq!(events[4]["start"], 4);
        assert_eq!(events[5]["peak"], serde_json::json!({ "index": 2, "x": 0.9, "y": -7.0 }));
        assert_eq!(events[6]["event"], "finished");
    }

    #[test]
    fn replay_rejects_bad_options_and_missing_channels() {
        assert!(ReplayOptions::parse(args(&["--chunk-size", "0"]), true).is_err());
        let options = ReplayOptions::parse(args(&["--channel", "unknown"]), true).unwrap();
        let mut output = Vec::new();
        assert!(replay(&demo_dataset(), "simulation", &options, &mut output).is_err());
        assert!(output.is_empty());
    }

    #[test]
    fn demo_stream_reaches_local_preview_without_stdout_frames() {
        use scientific_suite::studio_preview::{PreviewListener, StreamState};
        use std::time::Instant;

        let listener = PreviewListener::bind(0).unwrap();
        let port = listener.port().to_string();
        let mut output = Vec::new();
        run(Some(OsStr::new("demo")), args(&["--chunk-size", "3", "--connect", &port]), &mut output).unwrap();
        assert!(output.is_empty());
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let preview = listener.snapshot();
            if matches!(preview.state, StreamState::Finished) {
                assert_eq!(preview.mode, "simulation");
                assert_eq!(preview.channels[&0].received, 10);
                assert_eq!(preview.channels[&0].missing, 0);
                assert_eq!(preview.channels[&0].points[5], [0.005, 12.0]);
                return;
            }
            assert!(Instant::now() < deadline, "{preview:?}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
