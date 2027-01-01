//! Eigener Leser für IMC-RAW-Dateien (imc FAMOS-Format).
//!
//! Ablauf: [`keys`] zerlegt die Datei, [`parse`] baut die Kanalstruktur auf,
//! [`decode`] liest Binärwerte und skaliert sie physikalisch; hier wird daraus ein
//! [`Dataset`] mit **Zeitachse in Sekunden** (Einheit aus dem CD-Key umgerechnet).

pub mod decode;
pub mod fields;
pub mod keys;
pub mod model;
pub mod parse;
#[doc(hidden)]
pub mod writer;

use std::path::Path;

use anyhow::{Context, Result};

use crate::data::{Channel, Dataset, XAxis, units};
use model::*;

/// Detailinformation je Kanal (für Diagnose/Anzeige).
#[derive(Clone, Debug)]
pub struct ChannelReport {
    pub name: String,
    pub unit: String,
    pub samples: usize,
    pub number_format: String,
    pub factor: f64,
    pub offset: f64,
    pub scaled: bool,
    pub dx_file: f64,
    pub x_unit_file: String,
    pub sample_rate_hz: Option<f64>,
    pub x0_seconds: f64,
}

pub fn read_file(path: &Path) -> Result<(Dataset, Vec<ChannelReport>)> {
    let buf = std::fs::read(path).with_context(|| tr_fmt!("Datei '{}' kann nicht gelesen werden", "Could not read file '{}'", path.display()))?;
    let (mut ds, reports) = read_bytes(&buf)?;
    ds.source = path.to_path_buf();
    Ok((ds, reports))
}

pub fn read_bytes(buf: &[u8]) -> Result<(Dataset, Vec<ChannelReport>)> {
    let file = parse::parse_structure(buf)?;
    let mut warnings = file.warnings.clone();
    let mut ds = Dataset {
        format: "IMC RAW".into(),
        ..Default::default()
    };
    let mut reports = Vec::new();
    if file.processor == 2 {
        ds.notes.push(
            tr!(
                "Datei im Big-Endian-Format (Motorola) – Werte werden entsprechend gelesen",
                "The file uses big-endian (Motorola) byte order; samples are read accordingly"
            )
            .into(),
        );
    }

    if file.section > 0 {
        ds.notes.push(tr_fmt!(
            "{} aneinandergehängte IMC-Aufnahmen in einer Datei; Puffer und Gruppen werden je Aufnahme zugeordnet",
            "{} concatenated IMC recordings in one file; buffers and groups are resolved per recording",
            file.section + 1
        ));
    }
    if file
        .groups
        .iter()
        .flat_map(|g| g.components.iter().map(|c| c.trigger).chain([g.trigger]))
        .flatten()
        .any(|t| t.utc_offset_minutes.is_none())
    {
        // Deliberately no import warning: this applies to nearly every recording.
        ds.notes.push(
            tr!(
                "Triggerzeit ohne Zeitzone (NT Version 1): Uhrzeit wie aufgezeichnet übernommen und als UTC gekennzeichnet",
                "Trigger time has no time zone (NT version 1): clock time kept as recorded and labelled UTC"
            )
            .into(),
        );
    }

    ds.metadata = file.metadata.clone();
    for (gi, g) in file.groups.iter().enumerate() {
        let kind = g.cg.map(|v| v.field_type).unwrap_or(1);
        let primary: Vec<_> = g.components.iter().filter(|c| c.index == 1).collect();
        let secondary: Vec<_> = g.components.iter().filter(|c| c.index == 2).collect();
        let primary = if primary.is_empty() { g.components.iter().take(1).collect() } else { primary };
        let mut pairs = Vec::new();
        for (pi, ycomp) in primary.iter().enumerate() {
            let xcomp = if matches!(kind, 2 | 3) { secondary.first().copied() } else { None };
            let complex = if matches!(kind, 4..=6) { secondary.first().copied() } else { None };
            pairs.push((*ycomp, xcomp, complex, pi));
        }
        if kind == 3 && primary.len() == 1 {
            for (xi, xc) in secondary.iter().enumerate().skip(1) {
                pairs.push((primary[0], Some(*xc), None, xi));
            }
        }
        for (ycomp, xcomp, complex, component_number) in pairs {
            // Old Suite sample files put the sole CN after the X component.
            let bindings = if !ycomp.channels.is_empty() {
                ycomp.channels.clone()
            } else if let Some(other) = xcomp.or(complex).filter(|c| !c.channels.is_empty()) {
                other.channels.clone()
            } else {
                vec![ChannelBinding {
                    name: if g.name.is_empty() {
                        tr_fmt!("Kanal {}.{}", "Channel {}.{}", gi + 1, component_number + 1)
                    } else {
                        g.name.clone()
                    },
                    comment: g.comment.clone(),
                    ..Default::default()
                }]
            };
            for binding in bindings {
                let base_name = if binding.name.trim().is_empty() {
                    tr_fmt!("Kanal {}.{}", "Channel {}.{}", gi + 1, component_number + 1)
                } else {
                    binding.name.trim().to_owned()
                };
                let name = unique_name(&ds, base_name);
                match build_channel(buf, &file, g, ycomp, xcomp, complex, &binding, &name, &mut warnings) {
                    Ok((ch, rep)) => {
                        ds.notes.push(describe_channel(&rep));
                        ds.channels.push(ch);
                        reports.push(rep);
                    }
                    Err(e) => warnings.push(tr_fmt!("Kanal '{name}' übersprungen: {e:#}", "Channel '{name}' skipped: {e:#}")),
                }
            }
        }
    }
    anyhow::ensure!(
        !ds.channels.is_empty() || !ds.metadata.single_values.is_empty() || !ds.metadata.texts.is_empty(),
        "{}",
        tr_fmt!("Keine Kanäle lesbar:\n{}", "No readable channels:\n{}", warnings.join("\n"))
    );
    ds.trigger_time = ds.channels.iter().find_map(|ch| ch.metadata.trigger_time.clone());
    for warning in warnings {
        ds.warn_import(warning);
    }
    Ok((ds, reports))
}

#[allow(clippy::too_many_arguments)]
fn build_channel(
    buf: &[u8],
    file: &ImcFile,
    g: &ChannelGroup,
    ycomp: &Component,
    xcomp: Option<&Component>,
    complex: Option<&Component>,
    binding: &ChannelBinding,
    name: &str,
    warnings: &mut Vec<String>,
) -> Result<(Channel, ChannelReport)> {
    use crate::data::metadata::{ChannelMetadata, ComplexComponent};
    anyhow::ensure!(
        !g.has_events,
        tr!(
            "Ereigniskanal (Cv/CV) mit eigener Zeitbasis je Ereignis wird nicht unterstützt",
            "event channel (Cv/CV) with a separate time base per event is not supported"
        )
    );
    let decoded = decode::read_component(buf, file, g.section, ycomp, warnings, name)?;
    let fmt = decoded.format;
    let mut values = decoded.values;
    let mut metadata = ChannelMetadata {
        group: binding.group,
        segments: decoded.segments,
        exact_integers: decoded.exact,
        ..Default::default()
    };
    metadata.properties.extend(g.properties.clone());
    metadata.properties.extend(ycomp.properties.clone());
    metadata.properties.extend(binding.properties.clone());
    if let Some(cp) = ycomp.cp {
        metadata.properties.insert("number_format".into(), cp.number_format.to_string());
        metadata.properties.insert("significant_bits".into(), cp.significant_bits.to_string());
        metadata.properties.insert("mask".into(), cp.mask.to_string());
    }
    let digital = (1..=16).contains(&binding.bit_index) && (ycomp.digital || fmt == NumberFormat::Digital16);
    let (factor, offset, scaled) = if digital {
        let bit = 1u64 << (binding.bit_index - 1);
        for value in &mut values {
            *value = if (*value as u64) & bit != 0 { 1.0 } else { 0.0 };
        }
        metadata.properties.insert("bit_index".into(), binding.bit_index.to_string());
        (1.0, 0.0, false)
    } else {
        decode::apply_scaling(&mut values, ycomp.cr.as_ref(), fmt, warnings, name)
    };
    metadata.properties.insert("factor".into(), factor.to_string());
    metadata.properties.insert("offset".into(), offset.to_string());
    metadata.properties.insert("transform".into(), scaled.to_string());
    let unit = ycomp.cr.as_ref().map(|c| c.unit.trim().to_string()).unwrap_or_default();
    let kind = g.cg.map(|c| c.field_type).unwrap_or(1);
    if let Some(second) = complex {
        let decoded = decode::read_component(buf, file, g.section, second, warnings, name)?;
        let mut second_values = decoded.values;
        decode::apply_scaling(&mut second_values, second.cr.as_ref(), decoded.format, warnings, name);
        anyhow::ensure!(second_values.len() == values.len(), "complex components have different sample counts");
        metadata.complex = Some(ComplexComponent {
            field_type: kind,
            values: second_values,
            unit: second.cr.as_ref().map(|c| c.unit.clone()).unwrap_or_default(),
        });
    } else if matches!(kind, 4..=6) {
        anyhow::bail!("complex field is missing its second component");
    }
    let first_add_time = metadata.segments.first().map(|b| b.add_time).unwrap_or(0.0);
    metadata.trigger_time = ycomp.trigger.or(g.trigger).and_then(|t| trigger_utc(t, first_add_time));
    if let Some(t) = ycomp.trigger.or(g.trigger) {
        metadata.properties.insert("trigger_time_original".into(), t.to_string());
        if metadata.trigger_time.is_none() {
            warnings.push(tr_fmt!(
                "Kanal '{name}': ungültiges NT-Triggerdatum oder ungültiger AddTime-Wert",
                "Channel '{name}': invalid NT trigger date or AddTime"
            ));
        }
    }
    let (x, x_is_time, x_unit, source_x_unit, dx_file) = if let Some(xc) = xcomp {
        let decoded = decode::read_component(buf, file, g.section, xc, warnings, name)?;
        let mut xv = decoded.values;
        decode::apply_scaling(&mut xv, xc.cr.as_ref(), decoded.format, warnings, name);
        let xu = xc.cr.as_ref().map(|c| c.unit.trim().to_string()).unwrap_or_default();
        anyhow::ensure!(
            xv.len() == values.len(),
            "XY channel has different X/Y sample counts ({} and {})",
            xv.len(),
            values.len()
        );
        match units::time_unit_to_seconds(&xu) {
            Some(f) => {
                xv.iter_mut().for_each(|v| *v *= f);
                (XAxis::Explicit(xv), true, "s".into(), xu, f64::NAN)
            }
            None => (XAxis::Explicit(xv), false, xu.clone(), xu, f64::NAN),
        }
    } else {
        let cd = ycomp.cd.as_ref().or(g.cd.as_ref());
        let dx_file = cd.map(|v| v.dx).unwrap_or(0.0);
        let unit_file = cd.map(|v| v.unit.trim().to_string()).unwrap_or_default();
        let time_scale = units::time_unit_to_seconds(&unit_file).or_else(|| unit_file.is_empty().then_some(1.0));
        let dx = dx_file * time_scale.unwrap_or(1.0);
        let valid_dx = dx.is_finite() && dx > 0.0;
        if !valid_dx {
            warnings.push(tr_fmt!(
                "Kanal '{name}': Abtastintervall fehlt oder ist ungültig; X-Achse zeigt Stichprobenindizes.",
                "Channel '{name}': missing or invalid sampling interval; X axis shows sample indices."
            ));
            (XAxis::Uniform { dx: 1.0, x0: 0.0 }, false, String::new(), unit_file, dx_file)
        } else {
            if unit_file.is_empty() {
                warnings.push(tr_fmt!(
                    "Kanal '{name}': Zeiteinheit fehlt, Sekunden angenommen.",
                    "Channel '{name}': time unit is missing; seconds assumed."
                ));
            }
            let is_time = time_scale.is_some();
            let axis_unit = if is_time { "s".to_owned() } else { unit_file.clone() };
            for segment in &mut metadata.segments {
                segment.x0 *= time_scale.unwrap_or(1.0);
            }
            let x0 = metadata
                .segments
                .first()
                .map(|s| s.x0)
                .or(cd.and_then(|c| c.x0).map(|v| v * time_scale.unwrap_or(1.0)))
                .unwrap_or(0.0);
            let axis = if metadata.segments.len() <= 1 {
                XAxis::Uniform { dx, x0 }
            } else {
                let mut xvalues = Vec::with_capacity(values.len());
                for segment in &metadata.segments {
                    let start = segment.x0 + if is_time { segment.add_time - first_add_time } else { 0.0 };
                    xvalues.extend((0..segment.len).map(|i| start + i as f64 * dx));
                }
                let contiguous = xvalues.iter().enumerate().all(|(i, x)| (*x - (x0 + i as f64 * dx)).abs() <= dx.abs() * 1e-8);
                if contiguous { XAxis::Uniform { dx, x0 } } else { XAxis::Explicit(xvalues) }
            };
            (axis, is_time, axis_unit, unit_file, dx_file)
        }
    };
    let ch = Channel {
        name: name.into(),
        unit: unit.clone(),
        comment: binding.comment.clone(),
        values,
        x,
        x_is_time,
        x_unit,
        source_x_unit: source_x_unit.clone(),
        metadata,
    };
    let rep = ChannelReport {
        name: name.into(),
        unit,
        samples: ch.len(),
        number_format: NumberFormat::describe(ycomp.cp.map(|c| c.number_format).unwrap_or(0)).into(),
        factor,
        offset,
        scaled,
        dx_file,
        x_unit_file: source_x_unit,
        sample_rate_hz: ch.sample_rate(),
        x0_seconds: ch.x_at(0),
    };
    Ok((ch, rep))
}

fn trigger_utc(t: TriggerTime, add_time: f64) -> Option<String> {
    use chrono::{DateTime, NaiveDate, SecondsFormat, TimeDelta, Utc};
    if !t.second.is_finite() || !(0.0..60.0).contains(&t.second) || !add_time.is_finite() {
        return None;
    }
    let date = NaiveDate::from_ymd_opt(i32::try_from(t.year).ok()?, u32::try_from(t.month).ok()?, u32::try_from(t.day).ok()?)?;
    let dt = date.and_hms_nano_opt(
        u32::try_from(t.hour).ok()?,
        u32::try_from(t.minute).ok()?,
        t.second.floor() as u32,
        ((t.second.fract() * 1e9).round() as u32).min(999_999_999),
    )?;
    let nanos = add_time * 1e9;
    if nanos < i64::MIN as f64 || nanos > i64::MAX as f64 {
        return None;
    }
    // NT v2 stores local time plus its offset; v1 has no zone and stays as recorded.
    DateTime::<Utc>::from_naive_utc_and_offset(dt, Utc)
        .checked_sub_signed(TimeDelta::try_minutes(t.utc_offset_minutes.unwrap_or(0))?)?
        .checked_add_signed(TimeDelta::nanoseconds(nanos.round() as i64))
        .map(|dt| dt.to_rfc3339_opts(SecondsFormat::AutoSi, true))
}

fn describe_channel(r: &ChannelReport) -> String {
    let fs = r
        .sample_rate_hz
        .map(|f| format!("{f:.6} Hz"))
        .unwrap_or_else(|| tr!("unbekannt", "unknown").into());
    tr_fmt!(
        "Kanal '{}': {} Werte ({}), Einheit '{}', dx = {} {} → Abtastrate {fs}{}",
        "Channel '{}': {} samples ({}), unit '{}', dx = {} {} → sample rate {fs}{}",
        r.name,
        r.samples,
        r.number_format,
        r.unit,
        r.dx_file,
        r.x_unit_file,
        if r.scaled {
            tr_fmt!(
                ", skaliert mit Faktor {} / Offset {}",
                ", scaled with factor {} / offset {}",
                r.factor,
                r.offset
            )
        } else {
            String::new()
        }
    )
}

pub(super) fn unique_name(ds: &Dataset, base: String) -> String {
    if ds.find(&base).is_none() {
        return base;
    }
    (2..).map(|i| format!("{base} ({i})")).find(|n| ds.find(n).is_none()).unwrap()
}

#[cfg(test)]
mod tests {
    use super::writer::*;
    use super::*;

    fn key(out: &mut Vec<u8>, name: &str, version: u32, payload: &[u8]) {
        out.extend_from_slice(format!("|{name},{version},{},", payload.len()).as_bytes());
        out.extend_from_slice(payload);
        out.extend_from_slice(b";\r\n");
    }

    fn start(kind: i64, components: usize) -> Vec<u8> {
        let mut out = Vec::new();
        key(&mut out, "CF", 2, b"1");
        key(&mut out, "CG", 1, format!("{components},{kind},1").as_bytes());
        key(&mut out, "CD", 1, b"1,1,1,s");
        key(&mut out, "NT", 1, b"31,12,2025,23,59,59.5");
        out
    }

    struct SampleStorage {
        width: usize,
        offset: usize,
        size: usize,
    }

    fn component(out: &mut Vec<u8>, index: i64, reference: i64, code: i64, storage: SampleStorage, name: &str) {
        let SampleStorage { width, offset, size } = storage;
        key(out, "CC", 1, format!("{index},1").as_bytes());
        key(out, "CP", 1, format!("{reference},{width},{code},{},0,0,1,0", width * 8).as_bytes());
        key(out, "Cb", 1, format!("1,0,{reference},1,{offset},{size},0,{size},1,0,0,").as_bytes());
        key(out, "CR", 1, b"0,1,0,1,1,A");
        if !name.is_empty() {
            key(out, "CN", 1, format!("0,0,0,{},{}", name.len(), name).as_bytes());
        }
    }

    fn samples(out: &mut Vec<u8>, payload: &[u8]) {
        key(out, "CS", 1, &[b"1,".as_slice(), payload].concat());
    }

    #[test]
    fn multi_y_and_multiple_cn_bindings_are_retained_with_component_timing() {
        let mut out = start(1, 3);
        component(&mut out, 1, 1, 4, SampleStorage { width: 2, offset: 0, size: 4 }, "first");
        key(&mut out, "CN", 1, b"0,0,0,5,alias");
        component(&mut out, 1, 2, 4, SampleStorage { width: 2, offset: 4, size: 4 }, "second");
        key(&mut out, "CD", 1, b"2,1,2,ms");
        key(&mut out, "NT", 1, b"1,1,2026,1,2,3");
        component(&mut out, 1, 3, 4, SampleStorage { width: 2, offset: 8, size: 4 }, "third");
        samples(&mut out, &[1, 0, 2, 0, 3, 0, 4, 0, 5, 0, 6, 0]);
        let (ds, _) = read_bytes(&out).unwrap();
        assert_eq!(ds.channels.len(), 4);
        assert_eq!(ds.channels[1].values, vec![1.0, 2.0]);
        assert_eq!(ds.channels[2].x_at(1), 0.002);
        assert_eq!(ds.channels[3].x_at(1), 0.002);
        assert_eq!(ds.channels[3].metadata.trigger_time.as_deref(), Some("2026-01-01T01:02:03Z"));
    }

    #[test]
    fn complex_components_are_preserved_and_never_used_as_abscissa() {
        for kind in 4..=6 {
            let mut out = start(kind, 2);
            component(&mut out, 1, 1, 4, SampleStorage { width: 2, offset: 0, size: 4 }, "complex");
            component(&mut out, 2, 2, 4, SampleStorage { width: 2, offset: 4, size: 4 }, "");
            samples(&mut out, &[1, 0, 2, 0, 30, 0, 40, 0]);
            let (ds, _) = read_bytes(&out).unwrap();
            let ch = &ds.channels[0];
            assert_eq!(ch.x_values(), vec![0.0, 1.0]);
            assert_eq!(ch.metadata.complex.as_ref().unwrap().values, vec![30.0, 40.0]);
            assert_eq!(ch.metadata.complex.as_ref().unwrap().field_type, kind);
        }
    }

    #[test]
    fn exact_uint64_and_int64_counts_survive_f64_conversion_and_endianness() {
        for (code, raw) in [(12, (u64::MAX - 1).to_be_bytes()), (14, (i64::MIN + 1).to_be_bytes())] {
            let mut out = Vec::new();
            key(&mut out, "CF", 2, b"2");
            key(&mut out, "CG", 1, b"1,1,1");
            key(&mut out, "CD", 1, b"1,1,1,s");
            component(&mut out, 1, 1, code, SampleStorage { width: 8, offset: 0, size: 8 }, "exact");
            samples(&mut out, &raw);
            let (ds, _) = read_bytes(&out).unwrap();
            let expected = if code == 12 {
                crate::data::ExactIntegers::Unsigned(vec![u64::MAX - 1])
            } else {
                crate::data::ExactIntegers::Signed(vec![i64::MIN + 1])
            };
            assert_eq!(ds.channels[0].metadata.exact_integers.as_ref(), Some(&expected));
            assert!(ds.notes.iter().any(|n| n.contains("f64 precision")));
        }
    }

    #[test]
    fn segments_use_absolute_add_time_and_keep_discontinuities() {
        let mut out = start(1, 1);
        key(&mut out, "CC", 1, b"1,1");
        key(&mut out, "CP", 1, b"1,2,4,16,0,0,1,0");
        key(&mut out, "Cb", 1, b"2,0,1,1,0,4,0,4,1,-1,1,,1,1,4,4,0,4,1,-1,11,");
        key(&mut out, "CN", 1, b"0,0,0,5,steps");
        samples(&mut out, &[1, 0, 2, 0, 3, 0, 4, 0]);
        let (ds, _) = read_bytes(&out).unwrap();
        assert_eq!(ds.channels[0].x_values(), vec![-1.0, 0.0, 9.0, 10.0]);
        assert_eq!(ds.channels[0].metadata.trigger_time.as_deref(), Some("2026-01-01T00:00:00.500Z"));
        assert_eq!(ds.channels[0].metadata.segments[1].start, 2);
    }

    #[test]
    fn invalid_interval_uses_unscaled_sample_indices_and_absent_unit_warns() {
        let mut out = start(1, 1);
        key(&mut out, "CD", 1, b"0,1,2,ms");
        key(&mut out, "CC", 1, b"1,1");
        key(&mut out, "CP", 1, b"1,2,4,16,0,0,1,0");
        key(&mut out, "Cb", 1, b"2,0,1,1,0,4,0,4,0,-1,1,,1,1,4,4,0,4,0,-2,11,");
        samples(&mut out, &[1, 0, 2, 0, 3, 0, 4, 0]);
        let (invalid, _) = read_bytes(&out).unwrap();
        let channel = &invalid.channels[0];
        assert_eq!(channel.x_values(), [0.0, 1.0, 2.0, 3.0]);
        assert!(!channel.x_is_time);
        assert!(channel.x_unit.is_empty());
        assert_eq!(channel.metadata.segments[0].x0, -1.0);
        assert_eq!(channel.metadata.segments[1].x0, -2.0);
        assert!(!invalid.metadata.import_warnings.is_empty());

        let missing_unit = ImcBuilder::new()
            .channel(TestChannel {
                x_unit: String::new(),
                data: TestData::I16(vec![1, 2]),
                ..Default::default()
            })
            .build();
        let (missing, _) = read_bytes(&missing_unit).unwrap();
        assert_eq!(missing.channels[0].x_values(), [0.0, 0.001]);
        assert!(missing.channels[0].x_is_time);
        assert!(
            missing
                .metadata
                .import_warnings
                .iter()
                .any(|message| message.contains("Sekunden angenommen") || message.contains("seconds assumed"))
        );
    }

    #[test]
    fn raw_origin_and_segmented_file_warnings_are_stable_across_reimports() {
        use crate::data::Segment;
        use crate::io::raw_export::encode_dataset;
        let source = ImcBuilder::new()
            .channel(TestChannel {
                data: TestData::I16(vec![1, 2, 3, 4]),
                ..Default::default()
            })
            .build();
        let (mut original, _) = read_bytes(&source).unwrap();
        original.channels[0].metadata.segments = vec![
            Segment {
                start: 0,
                len: 2,
                x0: 0.0,
                add_time: 0.0,
            },
            Segment {
                start: 2,
                len: 2,
                x0: 0.002,
                add_time: 0.0,
            },
        ];
        let (first, _) = read_bytes(&encode_dataset(&original).unwrap()).unwrap();
        let (second, _) = read_bytes(&encode_dataset(&first).unwrap()).unwrap();
        for result in [&first, &second] {
            assert_eq!(result.metadata.properties["imc_origin_generator"], "ScientificSuite");
            assert_eq!(result.metadata.properties["imc_origin_flag"], "0");
            assert_eq!(result.metadata.origin, original.metadata.origin);
            assert_eq!(result.channels[0].metadata.segments.len(), 2);
            assert!(result.metadata.import_warnings.is_empty(), "{:?}", result.metadata.import_warnings);
        }
    }

    #[test]
    fn cp_gap_is_added_to_group_length_and_contiguous_offset_is_applied() {
        for (cp, payload, expected) in [
            (
                b"1,2,4,16,0,2,1,4".as_slice(),
                vec![99, 0, 1, 0, 99, 0, 99, 0, 2, 0, 99, 0, 99, 0],
                vec![1.0, 2.0],
            ),
            (b"1,2,4,16,0,2,1,0".as_slice(), vec![99, 0, 1, 0, 2, 0], vec![1.0, 2.0]),
        ] {
            let mut out = start(1, 1);
            key(&mut out, "CC", 1, b"1,1");
            key(&mut out, "CP", 1, cp);
            // Deliberately define another reference first: only CP's reference counts.
            key(
                &mut out,
                "Cb",
                1,
                format!("2,0,9,1,0,2,0,2,1,0,0,,1,1,0,{n},0,{n},1,0,0,", n = payload.len()).as_bytes(),
            );
            key(&mut out, "CN", 1, b"0,0,0,5,inter");
            samples(&mut out, &payload);
            assert_eq!(read_bytes(&out).unwrap().0.channels[0].values, expected);
        }
    }

    #[test]
    fn named_digital_channels_extract_individual_bits() {
        let mut out = start(1, 1);
        key(&mut out, "CC", 1, b"1,2");
        key(&mut out, "CP", 1, b"1,2,11,16,0,0,1,0");
        key(&mut out, "Cb", 1, b"1,0,1,1,0,6,0,6,1,0,0,");
        key(&mut out, "CN", 1, b"0,0,1,3,lsb");
        key(&mut out, "CN", 1, b"0,0,2,3,bit");
        samples(&mut out, &[1, 0, 2, 0, 3, 0]);
        assert!(parse::parse_structure(&out).unwrap().groups[0].is_digital);
        let (ds, _) = read_bytes(&out).unwrap();
        assert_eq!(ds.channels[0].values, vec![1.0, 0.0, 1.0]);
        assert_eq!(ds.channels[1].values, vec![0.0, 1.0, 1.0]);
    }

    #[test]
    fn metadata_binary_ci_groups_text_and_codepage_are_retained() {
        let mut out = Vec::new();
        key(&mut out, "CF", 2, b"1");
        key(&mut out, "NL", 1, b"1251,0x0419");
        key(&mut out, "CB", 1, b"7,4,Test,7,comment");
        key(&mut out, "CT", 1, b"7,4,Note,4,text,4,desc");
        key(
            &mut out,
            "CI",
            1,
            &[b"7,8,4,Peak,".as_slice(), &42.5f64.to_le_bytes(), b",1,A,4,desc,"].concat(),
        );
        key(&mut out, "CG", 1, b"1,1,1");
        key(&mut out, "CD", 1, b"1,1,1,s");
        component(&mut out, 1, 1, 4, SampleStorage { width: 2, offset: 0, size: 2 }, "");
        key(&mut out, "CN", 1, b"7,0,0,4,\xd2\xe5\xf1\xf2,0,");
        key(&mut out, "NE", 1, b"rule");
        samples(&mut out, &[1, 0]);
        let (ds, _) = read_bytes(&out).unwrap();
        assert_eq!(ds.channels[0].name, "Тест");
        assert_eq!(ds.channels[0].metadata.group, 7);
        assert_eq!(ds.metadata.single_values[0].value, 42.5);
        assert_eq!(ds.metadata.texts[0].comment, "desc");
        assert_eq!(ds.metadata.groups[&7].comment, "comment");
        assert_eq!(ds.metadata.language, "0x0419");
        assert!(ds.metadata.properties.keys().any(|key| key.starts_with("NE@")));
        assert!(ds.notes.iter().any(|note| note.contains("BUS-/Event") || note.contains("BUS/event")));
    }

    #[test]
    fn invalid_trigger_and_out_of_bounds_buffer_fail_safely() {
        assert!(
            trigger_utc(
                TriggerTime {
                    year: 2026,
                    month: 99,
                    ..Default::default()
                },
                0.0
            )
            .is_none()
        );
        let mut out = start(1, 1);
        component(
            &mut out,
            1,
            1,
            4,
            SampleStorage {
                width: 2,
                offset: usize::MAX,
                size: 2,
            },
            "invalid",
        );
        samples(&mut out, &[0, 0]);
        assert!(read_bytes(&out).is_err());
    }

    #[test]
    fn int16_ms_channel_is_scaled_and_timed_correctly() {
        // 4 Werte int16, Faktor 0.001 V/Count, Offset 0.5 V, dx = 0.1 ms → 10 kHz
        let raw: Vec<i16> = vec![0, 1000, -1000, 2000];
        let file = ImcBuilder::new()
            .channel(TestChannel {
                name: "xl".into(),
                unit: "V".into(),
                dx: 0.1,
                x_unit: "ms".into(),
                data: TestData::I16(raw),
                factor: 0.001,
                offset: 0.5,
                transform: true,
                ..Default::default()
            })
            .build();
        let (ds, rep) = read_bytes(&file).unwrap();
        let ch = &ds.channels[0];
        assert_eq!(ch.name, "xl");
        assert_eq!(ch.unit, "V");
        assert_eq!(ch.values, vec![0.5, 1.5, -0.5, 2.5]);
        let fs = ch.sample_rate().unwrap();
        assert!((fs - 10_000.0).abs() < 1e-6, "fs = {fs}");
        assert!(rep[0].scaled);
    }

    #[test]
    fn two_float_channels_share_one_cs_and_names_with_comma_and_umlaut() {
        let file = ImcBuilder::new()
            .channel(TestChannel {
                name: "Druck, vorne (ü)".into(),
                unit: "mbar".into(),
                dx: 0.005,
                x_unit: "s".into(),
                data: TestData::F32(vec![1.0, 2.0, 3.0]),
                ..Default::default()
            })
            .channel(TestChannel {
                name: "yr".into(),
                unit: "V".into(),
                dx: 0.005,
                x_unit: "s".into(),
                data: TestData::F64(vec![-1.0, -2.0]),
                ..Default::default()
            })
            .build();
        let (ds, _) = read_bytes(&file).unwrap();
        assert_eq!(ds.channels.len(), 2);
        assert_eq!(ds.channels[0].name, "Druck, vorne (ü)");
        assert_eq!(ds.channels[0].values, vec![1.0, 2.0, 3.0]);
        assert_eq!(ds.channels[1].values, vec![-1.0, -2.0]);
        assert!((ds.channels[1].sample_rate().unwrap() - 200.0).abs() < 1e-9);
    }

    #[test]
    fn ring_buffer_start_offset() {
        let file = ImcBuilder::new()
            .channel(TestChannel {
                name: "r".into(),
                dx: 1.0,
                x_unit: "s".into(),
                data: TestData::I16(vec![30, 40, 10, 20]),
                ring_offset_bytes: 4, // ältester Wert steht an Position 2
                ..Default::default()
            })
            .build();
        let (ds, _) = read_bytes(&file).unwrap();
        assert_eq!(ds.channels[0].values, vec![10.0, 20.0, 30.0, 40.0]);
    }

    #[test]
    fn binary_payload_with_separators_is_not_misparsed() {
        // Werte, deren Bytes '|' (0x7C) und ';' (0x3B) enthalten
        let v = vec![i16::from_le_bytes([0x7C, 0x3B]), i16::from_le_bytes([0x2C, 0x7C])];
        let file = ImcBuilder::new()
            .channel(TestChannel {
                name: "b".into(),
                dx: 1.0,
                x_unit: "s".into(),
                data: TestData::I16(v.clone()),
                ..Default::default()
            })
            .build();
        let (ds, _) = read_bytes(&file).unwrap();
        assert_eq!(ds.channels[0].values, v.iter().map(|&x| x as f64).collect::<Vec<_>>());
    }

    #[test]
    fn xy_channel_uses_component_two_as_time() {
        let file = ImcBuilder::new()
            .channel(TestChannel {
                name: "xy".into(),
                data: TestData::F32(vec![5.0, 6.0, 7.0]),
                x_data: Some((vec![0.0, 2.0, 4.0], "ms".into())),
                ..Default::default()
            })
            .build();
        let (ds, _) = read_bytes(&file).unwrap();
        let ch = &ds.channels[0];
        assert_eq!(ch.x_values(), vec![0.0, 0.002, 0.004]);
        assert!((ch.sample_rate().unwrap() - 500.0).abs() < 1e-9);
    }
}
