//! Interpretiert die Keys und baut die Kanalstruktur ([`ImcFile`]) auf.

use anyhow::{Context, Result};

use super::fields::{Fields, codepage_encoding, decode_text_codepage};
use super::keys::{RawKey, tokenize};
use super::model::*;
use crate::data::metadata::{GroupInfo, NamedText, SingleValue};

pub fn parse_structure(buf: &[u8]) -> Result<ImcFile> {
    let (keys, warnings) = tokenize(buf)?;
    let mut file = ImcFile {
        warnings,
        ..Default::default()
    };
    let mut current_group_name = String::new();
    let mut pending_cd: Option<CdInfo> = None;

    for key in &keys {
        if &key.name == b"CF" && !file.key_list.is_empty() {
            // A further CF key starts an independently numbered recording.
            file.section += 1;
            file.codepage = None;
            file.global_trigger = None;
            file.group_ids.clear();
            current_group_name.clear();
            pending_cd = None;
        }
        file.key_list.push((key.name_str(), key.version, key.offset, key.content.len()));
        if let Err(e) = handle_key(&mut file, key, &mut current_group_name, &mut pending_cd) {
            let msg = tr_fmt!("Key {} @ {}: {e}", "Key {} @ {}: {e}", key.name_str(), key.offset);
            if key.is_critical() && matches!(&key.name, b"CP" | b"Cb" | b"CS" | b"CD") {
                anyhow::bail!(msg);
            }
            file.warnings.push(msg);
        }
        if matches!(&key.name, b"NO" | b"CB" | b"CT" | b"CN" | b"CD" | b"NT" | b"Cb") {
            retain_key(&mut file, key);
        }
    }
    if file.groups.is_empty() && file.metadata.single_values.is_empty() && file.metadata.texts.is_empty() {
        anyhow::bail!(tr!("Die Datei enthält keine Kanäle (kein CG-Key)", "The file contains no channels (no CG key)"));
    }
    inflate_blocks(buf, &mut file)?;
    Ok(file)
}

fn handle_key(file: &mut ImcFile, key: &RawKey<'_>, group_name: &mut String, pending_cd: &mut Option<CdInfo>) -> Result<()> {
    match &key.name {
        b"CF" => {
            file.format_version = key.version;
            let mut f = Fields::new(key.content, "CF");
            file.processor = f.int().unwrap_or(1);
        }
        b"CK" => {
            let mut f = Fields::new(key.content, "CK");
            let _ = f.int();
            if f.int().unwrap_or(1) != 1 {
                file.warnings.push(
                    tr!(
                        "CK: Datei wurde nicht korrekt abgeschlossen (Messung abgebrochen?)",
                        "CK: the file was not closed correctly (recording interrupted?)"
                    )
                    .into(),
                );
            }
        }
        b"NO" => {
            let mut f = Fields::encoded(key.content, "NO", file.codepage.as_deref());
            let origin = f.int()?;
            let generator = f.sized_text().unwrap_or_default();
            let kind = if origin == 1 {
                tr!("berechnet", "calculated")
            } else {
                tr!("Original", "original")
            };
            file.origin = Some(format!("{generator} ({kind})"));
            file.metadata.origin = file.origin.clone().unwrap_or_default();
            file.metadata.properties.insert("imc_origin_generator".into(), generator);
            file.metadata.properties.insert("imc_origin_flag".into(), origin.to_string());
        }
        b"NL" => {
            let mut f = Fields::new(key.content, "NL");
            file.codepage = Some(f.text_field()?);
            file.metadata.codepage = file.codepage.clone().unwrap_or_default();
            file.metadata.language = f.text_field().unwrap_or_default();
            if let Some(codepage) = file.codepage.as_deref().filter(|c| *c != "0")
                && codepage_encoding(codepage).is_none()
            {
                file.warnings.push(tr_fmt!(
                    "NL: unbekannte Codepage {codepage}; Windows-1252 als Ersatz verwendet",
                    "NL: unsupported codepage {codepage}; Windows-1252 fallback used"
                ));
            }
        }
        b"CB" => {
            let mut f = Fields::encoded(key.content, "CB", file.codepage.as_deref());
            let idx = f.int()?;
            *group_name = f.sized_text().unwrap_or_default();
            let comment = f.sized_text().unwrap_or_default();
            let idx = file.group_id(idx);
            file.metadata.groups.insert(
                idx,
                GroupInfo {
                    name: group_name.clone(),
                    comment,
                },
            );
        }
        b"CT" => {
            let mut f = Fields::encoded(key.content, "CT", file.codepage.as_deref());
            let idx = f.int()?;
            let name = f.sized_text().unwrap_or_default();
            let text = f.sized_text().unwrap_or_default();
            let comment = f.sized_text().unwrap_or_default();
            let idx = file.group_id(idx);
            if let Some(g) = last_group(file) {
                g.texts.push(format!("{name}: {text}"));
            }
            file.metadata.texts.push(NamedText {
                group: idx,
                name,
                text,
                comment,
            });
        }
        b"CG" => {
            let mut f = Fields::new(key.content, "CG");
            let cg = CgInfo {
                n_components: f.int()?,
                field_type: f.int()?,
                dimension: f.int().unwrap_or(1),
            };
            file.groups.push(ChannelGroup {
                section: file.section,
                cg: Some(cg),
                cd: pending_cd.clone(),
                trigger: file.global_trigger,
                group_name: group_name.clone(),
                ..Default::default()
            });
        }
        b"CD" => {
            let mut f = Fields::encoded(key.content, "CD", file.codepage.as_deref());
            let mut cd = CdInfo {
                version: key.version,
                dx: f.float()?,
                calibrated: f.int()? == 1,
                unit: f.sized_text()?,
                ..Default::default()
            };
            if key.version >= 2 {
                let _reduction = f.opt_int();
                let _multi_events = f.opt_int();
                let _sort_buffer = f.opt_int();
                cd.x0 = f.opt_float();
                cd.pretrigger_application = f.opt_int();
            }
            match last_group(file) {
                Some(g) if g.components.is_empty() => g.cd = Some(cd),
                Some(g) => g.components.last_mut().unwrap().cd = Some(cd),
                _ => *pending_cd = Some(cd),
            }
        }
        b"NT" => {
            let mut f = Fields::new(key.content, "NT");
            let t = TriggerTime {
                day: f.int()?,
                month: f.int()?,
                year: f.int()?,
                hour: f.int()?,
                minute: f.int()?,
                second: f.float()?,
                utc_offset_minutes: match key.version {
                    1 => None,
                    2 => Some(f.int()?),
                    version => anyhow::bail!(tr_fmt!("NT-Version {version} wird nicht unterstützt", "unsupported NT version {version}")),
                },
            };
            // Same bounds as a .NET DateTimeOffset in the reference reader.
            anyhow::ensure!(
                t.utc_offset_minutes.is_none_or(|offset| offset.abs() <= 14 * 60),
                tr!("NT: ungültige Zeitzone", "NT: invalid time zone")
            );
            match last_group(file) {
                Some(g) if g.components.is_empty() => g.trigger = Some(t),
                Some(g) => g.components.last_mut().unwrap().trigger = Some(t),
                None => file.global_trigger = Some(t),
            }
        }
        b"CC" => {
            let mut f = Fields::new(key.content, "CC");
            let index = f.int()?;
            let digital = f.int().unwrap_or(1) == 2;
            let g = current_group(file)?;
            let cd = g.components.last().and_then(|c| c.cd.clone()).or_else(|| g.cd.clone());
            let trigger = g.components.last().and_then(|c| c.trigger).or(g.trigger);
            g.components.push(Component {
                index,
                digital,
                cd,
                trigger,
                ..Default::default()
            });
        }
        b"CP" => {
            let mut f = Fields::new(key.content, "CP");
            let cp = CpInfo {
                buffer_ref: f.int()?,
                bytes: f.usize()?,
                number_format: f.int()?,
                significant_bits: f.int()?,
                mask: f.int().unwrap_or(0),
                offset: f.int().unwrap_or(0),
                subsequent_samples: f.int().unwrap_or(1),
                distance_bytes: f.int().unwrap_or(0),
            };
            current_component(file)?.cp = Some(cp);
        }
        b"Cb" => {
            let mut buffers = parse_cb(key.content)?;
            for buffer in &mut buffers {
                buffer.section = file.section;
                buffer.key_offset = key.offset;
            }
            file.buffers.extend_from_slice(&buffers);
            if let Some(comp) = last_group(file).and_then(|g| g.components.last_mut()) {
                comp.buffers.extend(buffers);
            }
        }
        b"CR" => {
            let mut f = Fields::encoded(key.content, "CR", file.codepage.as_deref());
            let cr = CrInfo {
                transform: f.int()? == 1,
                factor: f.float()?,
                offset: f.float()?,
                calibrated: f.int().unwrap_or(0) == 1,
                unit: f.sized_text().unwrap_or_default(),
            };
            current_component(file)?.cr = Some(cr);
        }
        b"CN" => {
            let mut f = Fields::encoded(key.content, "CN", file.codepage.as_deref());
            let group_index = f.int()?;
            let _reserved = f.int()?;
            let index_bit = f.int()?;
            let name = f.sized_text()?;
            let comment = f.sized_text().unwrap_or_default();
            let group_index = file.group_id(group_index);
            current_component(file)?.channels.push(ChannelBinding {
                group: group_index,
                bit_index: index_bit,
                name: name.clone(),
                comment: comment.clone(),
                ..Default::default()
            });
            let g = current_group(file)?;
            g.name = name;
            g.comment = comment;
            g.is_digital = index_bit != 0;
        }
        b"CS" => {
            let block = parse_cs(file, key)?;
            let id = (block.section, block.index);
            if file.sample_blocks.iter().any(|other| (other.section, other.index) == id) {
                file.warnings.push(tr_fmt!(
                    "CS-Index {} ist mehrfach vergeben; Kanäle erhalten den ersten Block nach ihrer Beschreibung",
                    "CS index {} occurs more than once; channels use the first block after their descriptors",
                    block.index
                ));
            }
            file.sample_blocks.push(block);
        }
        b"CI" => {
            retain_key(file, key);
            let mut f = Fields::encoded(key.content, "CI", file.codepage.as_deref());
            let group = f.int()?;
            let code = f.int()?;
            let fmt = NumberFormat::from_code(code).ok_or_else(|| anyhow::anyhow!("CI: unsupported numeric format {code}"))?;
            let name = f.sized_text()?;
            let value = super::decode::decode_value(f.binary(fmt.size())?, fmt, file.processor != 2);
            let unit = f.sized_text()?;
            let comment = f.sized_text().unwrap_or_default();
            let group = file.group_id(group);
            file.metadata.single_values.push(SingleValue {
                group,
                name,
                value,
                unit,
                comment,
            });
        }
        b"ND" | b"NU" | b"Np" | b"NE" | b"Ca" | b"CZ" | b"CV" | b"Cv" | b"Ce" => {
            retain_key(file, key);
            if &key.name == b"Cv"
                && let Some(group) = last_group(file)
            {
                // build_channel reports the affected channel by name.
                group.has_events = true;
            } else if matches!(&key.name, b"NE" | b"CV" | b"Cv" | b"Ce") {
                file.warnings.push(tr_fmt!(
                    "{}: BUS-/Event-Beschreibungen erhalten; Dekodierung wird nicht unterstützt",
                    "{}: BUS/event descriptors retained; decoding is not supported",
                    key.name_str()
                ));
            }
        }
        other => {
            retain_key(file, key);
            let name = String::from_utf8_lossy(other);
            if other[0] == b'C' {
                file.warnings.push(tr_fmt!(
                    "Unbekannter kritischer Key '{name}' ignoriert – bitte Ergebnis prüfen",
                    "Unknown critical key '{name}' ignored; check the results"
                ));
            }
        }
    }
    Ok(())
}

fn retain_key(file: &mut ImcFile, key: &RawKey<'_>) {
    // Include position so repeated properties remain recoverable. Binary values
    // are hexadecimal; text values use the declared encoding.
    let value = if key.content.iter().any(|b| *b < 0x20 && !b.is_ascii_whitespace()) {
        format!("hex:{}", key.content.iter().map(|b| format!("{b:02x}")).collect::<String>())
    } else {
        decode_text_codepage(key.content, file.codepage.as_deref())
    };
    let name = format!("{}@{}:v{}", key.name_str(), key.offset, key.version);
    file.metadata.properties.insert(name.clone(), value.clone());
    if let Some(g) = last_group(file) {
        if let Some(c) = g.components.last_mut() {
            c.properties.insert(name, value);
        } else {
            g.properties.insert(name, value);
        }
    }
}

/// Cb: Anzahl Puffer, Bytes Userinfo, danach je Puffer
/// Ref, CS-Index, Offset, Größe, Offset 1. Wert, gefüllte Bytes, (res.), x0, AddTime, Userinfo[, NewEvent]
fn parse_cb(content: &[u8]) -> Result<Vec<BufferInfo>> {
    let mut f = Fields::new(content, "Cb");
    let n = f.usize()?;
    let user_bytes = f.usize()?;
    anyhow::ensure!(n >= 1, tr!("Cb ohne Puffer", "Cb contains no buffers"));
    let remaining = f.rest();
    let remaining_fields = remaining.iter().filter(|&&b| b == b',').count() + 1;
    anyhow::ensure!(
        n <= remaining_fields / 9,
        tr_fmt!("Cb enthält weniger Felder als für {n} Puffer benötigt", "Cb has too few fields for {n} buffers")
    );
    // UserInfo may contain arbitrary commas, so only complete descriptor
    // layouts distinguish the documented event field from legacy writers
    // that omitted it.
    parse_cb_buffers(remaining, n, user_bytes, true).or_else(|_| parse_cb_buffers(remaining, n, user_bytes, false))
}

fn parse_cb_buffers(bytes: &[u8], n: usize, user_bytes: usize, has_event_field: bool) -> Result<Vec<BufferInfo>> {
    let mut f = Fields::new(bytes, "Cb");
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let buffer_ref = f.int()?;
        let sample_key_index = f.int()?;
        let offset_in_cs = f.usize()?;
        let size = f.usize()?;
        let offset_first_sample = f.usize()?;
        let filled_bytes = f.usize()?;
        let _reserved = f.raw()?;
        let x0 = f.float()?;
        let add_time = f.float()?;
        if user_bytes > 0 {
            f.binary(user_bytes)
                .context(tr!("Cb: Userinfo überschreitet den Key-Inhalt", "Cb: user information exceeds the key length"))?;
        } else if !f.at_end() {
            // Some legacy writers still have a delimiter-terminated string
            // in the zero-length UserInfo field.
            f.raw()?;
        }
        let new_event = if has_event_field {
            anyhow::ensure!(!f.at_end(), tr!("Cb: Eventfeld fehlt", "Cb: missing event field"));
            let event = f.int()?;
            anyhow::ensure!(matches!(event, 0 | 1), tr!("Cb: ungültiges Eventfeld", "Cb: invalid event field"));
            event == 1
        } else {
            false
        };
        out.push(BufferInfo {
            section: 0,
            key_offset: 0,
            buffer_ref,
            sample_key_index,
            offset_in_cs,
            size,
            offset_first_sample,
            filled_bytes,
            new_event,
            x0,
            add_time,
        });
    }
    anyhow::ensure!(
        f.at_end(),
        tr!("Cb: nicht zugeordnete Felder nach Puffern", "Cb: unexpected fields after buffers")
    );
    Ok(out)
}

/// The most recent field of the current CF section.
fn last_group(file: &mut ImcFile) -> Option<&mut ChannelGroup> {
    let section = file.section;
    file.groups.last_mut().filter(|group| group.section == section)
}

impl ImcFile {
    /// Keep group numbers of concatenated recordings apart; zero means "no group".
    fn group_id(&mut self, id: i64) -> i64 {
        if self.section == 0 || id == 0 {
            return id;
        }
        if let Some(&mapped) = self.group_ids.get(&id) {
            return mapped;
        }
        let channels = self.groups.iter().flat_map(|g| &g.components).flat_map(|c| &c.channels).map(|c| c.group);
        let metadata = &self.metadata;
        let used: std::collections::BTreeSet<i64> = metadata
            .groups
            .keys()
            .copied()
            .chain(metadata.texts.iter().map(|t| t.group))
            .chain(metadata.single_values.iter().map(|v| v.group))
            .chain(channels)
            .collect();
        let mapped = if used.contains(&id) {
            (1..).find(|candidate| !used.contains(candidate)).unwrap()
        } else {
            id
        };
        self.group_ids.insert(id, mapped);
        mapped
    }
}

/// CS v1: `<index>,<data>`; CS v2: `<index>,<compression>,<length>,<data>`.
fn parse_cs(file: &ImcFile, key: &RawKey<'_>) -> Result<SampleBlock> {
    let mut f = Fields::new(key.content, "CS");
    let index = f.int()?;
    let mut declared = None;
    let compressed = match key.version {
        1 => false,
        2 => {
            let compression = f.int()?;
            declared = Some(f.usize()?);
            match compression {
                0 => false,
                1 => true,
                code => anyhow::bail!(tr_fmt!("unbekannte Kompression {code}", "unknown compression {code}")),
            }
        }
        version => anyhow::bail!(tr_fmt!("CS-Version {version} wird nicht unterstützt", "unsupported CS version {version}")),
    };
    anyhow::ensure!(f.position() <= key.content.len(), tr!("CS ohne Messdaten", "CS without sample data"));
    let available = key.content.len() - f.position();
    Ok(SampleBlock {
        section: file.section,
        index,
        data_offset: key.content_offset + f.position(),
        data_len: declared.map_or(available, |length| length.min(available)),
        little_endian: file.processor != 2,
        compressed,
        inflated: None,
    })
}

/// Decompress after all descriptors are known: no block needs to yield more
/// bytes than its buffers address, which also bounds decompression bombs.
fn inflate_blocks(buf: &[u8], file: &mut ImcFile) -> Result<()> {
    use std::io::Read;
    for i in 0..file.sample_blocks.len() {
        let block = file.sample_blocks[i];
        if !block.compressed {
            continue;
        }
        let needed = file
            .buffers
            .iter()
            .filter(|b| (b.section, b.sample_key_index) == (block.section, block.index))
            .map(|b| b.offset_in_cs.saturating_add(b.size))
            .max()
            .unwrap_or(0);
        let input = buf.get(block.data_offset..).and_then(|tail| tail.get(..block.data_len)).unwrap_or_default();
        let mut output = Vec::new();
        // One extra byte makes the decoder verify the checksum of a full block.
        flate2::read::ZlibDecoder::new(input)
            .take(u64::try_from(needed)?.saturating_add(1))
            .read_to_end(&mut output)
            .with_context(|| {
                tr_fmt!(
                    "CS-Block {} kann nicht entpackt werden (ZLIB)",
                    "Cannot decompress CS block {} (ZLIB)",
                    block.index
                )
            })?;
        file.sample_blocks[i].inflated = Some(file.inflated.len());
        file.inflated.push(output);
    }
    Ok(())
}

fn current_group(file: &mut ImcFile) -> Result<&mut ChannelGroup> {
    if last_group(file).is_none() {
        file.warnings.push(
            tr!(
                "Komponente vor dem ersten CG-Key – implizite Gruppe angelegt",
                "Component before the first CG key; created an implicit group"
            )
            .into(),
        );
        file.groups.push(ChannelGroup {
            section: file.section,
            trigger: file.global_trigger,
            ..Default::default()
        });
    }
    Ok(file.groups.last_mut().unwrap())
}

fn current_component(file: &mut ImcFile) -> Result<&mut Component> {
    let needs_implicit = last_group(file).map(|g| g.components.is_empty()).unwrap_or(true);
    if needs_implicit {
        file.warnings.push(
            tr!(
                "CP/Cb/CR ohne vorangehenden CC-Key – implizite Komponente 1 angelegt",
                "CP/Cb/CR without a preceding CC key; created implicit component 1"
            )
            .into(),
        );
        current_group(file)?.components.push(Component {
            index: 1,
            ..Default::default()
        });
    }
    Ok(file.groups.last_mut().unwrap().components.last_mut().unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multiple_buffers_with_empty_user_info() {
        let buffers = parse_cb(b"2,0,1,1,0,4,0,4,1,0,0,,2,1,4,4,0,4,1,2,0,").unwrap();
        assert_eq!(buffers.len(), 2);
        assert_eq!(buffers[1].buffer_ref, 2);
        assert_eq!(buffers[1].offset_in_cs, 4);
        assert_eq!(buffers[1].x0, 2.0);
    }

    #[test]
    fn buffer_count_cannot_exceed_available_fields() {
        assert!(parse_cb(b"100,0,1,1,0,4,0,4,1,0,0,").is_err());
    }

    #[test]
    fn buffer_user_information_does_not_shift_the_next_descriptor() {
        let buffers = parse_cb(b"2,0,1,1,0,4,0,4,1,0,0,source,2,1,4,4,0,4,1,2,0,other").unwrap();
        assert_eq!(buffers[1].buffer_ref, 2);
        let buffers = parse_cb(b"2,3,1,1,0,4,0,4,1,0,0,a,b,2,1,4,4,0,4,1,2,0,c,d").unwrap();
        assert_eq!(buffers[1].offset_in_cs, 4);
    }

    #[test]
    fn buffer_event_follows_fixed_binary_user_information_not_reserved_field() {
        let buffers = parse_cb(b"2,3,1,1,0,4,0,4,1,0,0,a,b,0,2,1,4,4,0,4,0,2,0,c,d,1").unwrap();
        assert_eq!(buffers[1].buffer_ref, 2);
        assert_eq!(buffers[1].offset_in_cs, 4);
        assert_eq!(buffers[1].x0, 2.0);
        assert!(!buffers[0].new_event);
        assert!(buffers[1].new_event);
    }
}
