//! Dekodierung der Binärdaten und Umrechnung in physikalische Werte.

use anyhow::{Context, Result, ensure};

use super::model::*;

/// Decoded primary values plus lossless count and segment metadata.
pub struct DecodedComponent {
    pub values: Vec<f64>,
    pub format: NumberFormat,
    pub exact: Option<crate::data::metadata::ExactIntegers>,
    pub segments: Vec<crate::data::metadata::Segment>,
}

/// Compatibility wrapper for diagnostic callers.
pub fn read_component_raw(
    buf: &[u8],
    file: &ImcFile,
    section: usize,
    comp: &Component,
    warnings: &mut Vec<String>,
    channel: &str,
) -> Result<(Vec<f64>, NumberFormat)> {
    let decoded = read_component(buf, file, section, comp, warnings, channel)?;
    Ok((decoded.values, decoded.format))
}

/// A CP offset is relative to the oldest valid byte. Distance is a gap AFTER
/// each group, not an absolute stride (including when it exceeds group length).
pub fn read_component(buf: &[u8], file: &ImcFile, section: usize, comp: &Component, warnings: &mut Vec<String>, channel: &str) -> Result<DecodedComponent> {
    use crate::data::metadata::{ExactIntegers, Segment};
    let cp = comp.cp.context("missing CP key (numeric format)")?;
    let fmt = NumberFormat::from_code(cp.number_format)
        .with_context(|| format!("unsupported numeric format {} ({})", cp.number_format, NumberFormat::describe(cp.number_format)))?;
    let buffers = if comp.buffers.iter().any(|b| b.buffer_ref == cp.buffer_ref) {
        &comp.buffers
    } else {
        &file.buffers
    };
    let matching: Vec<_> = buffers.iter().filter(|b| b.section == section && b.buffer_ref == cp.buffer_ref).collect();
    ensure!(!matching.is_empty(), "channel '{channel}': no Cb buffer matches CP reference {}", cp.buffer_ref);
    ensure!(
        cp.offset >= 0 && cp.distance_bytes >= 0 && cp.subsequent_samples >= 1,
        "invalid CP offset/group/gap"
    );
    let width = fmt.size();
    let elem_bytes = if cp.bytes == 0 { width } else { cp.bytes };
    ensure!(elem_bytes >= width, "CP sample width {elem_bytes} is shorter than {fmt:?}");
    if elem_bytes != width {
        warnings.push(format!(
            "Channel '{channel}': {elem_bytes}-byte sample contains {width}-byte {fmt:?}; padding ignored"
        ));
    }
    let offset = usize::try_from(cp.offset)?;
    let group_bytes = usize::try_from(cp.subsequent_samples)?
        .checked_mul(elem_bytes)
        .context("CP group size overflow")?;
    let stride = group_bytes.checked_add(usize::try_from(cp.distance_bytes)?).context("CP stride overflow")?;
    let mut out = Vec::new();
    let mut unsigned = Vec::new();
    let mut signed = Vec::new();
    let mut segments = Vec::new();
    for b in matching {
        ensure!(b.x0.is_finite() && b.add_time.is_finite(), "non-finite Cb start position or AddTime");
        let block = find_sample_block(file, b).with_context(|| format!("missing CS block {}", b.sample_key_index))?;
        let little_endian = block.little_endian;
        let available = file
            .block_data(buf, &block)
            .and_then(|bytes| bytes.get(b.offset_in_cs..))
            .context("buffer offset outside CS block")?;
        let size = b.size.min(available.len());
        if size < b.size {
            warnings.push(format!("Channel '{channel}': truncated Cb buffer: {size}/{} bytes", b.size));
        }
        ensure!(b.filled_bytes <= b.size, "Cb filled bytes exceed buffer size");
        ensure!(size == 0 || b.offset_first_sample < b.size, "Cb ring offset outside buffer");
        // Historical writers use zero consumed bytes for a full buffer.
        let filled = if b.filled_bytes == 0 { size } else { b.filled_bytes.min(size) };
        let region = &available[..size];
        let bytes: std::borrow::Cow<[u8]> = if b.offset_first_sample == 0 || size == 0 {
            std::borrow::Cow::Borrowed(&region[..filled])
        } else {
            ensure!(size == b.size, "cannot reconstruct truncated ring buffer");
            let off = b.offset_first_sample;
            std::borrow::Cow::Owned(region[off..].iter().chain(region[..off].iter()).copied().take(filled).collect())
        };
        let start = out.len();
        let decoded = filled.saturating_sub(offset);
        file.charge_decoded(buf.len(), decoded)?;
        out.try_reserve((decoded / stride + 1).saturating_mul(group_bytes / elem_bytes).min(decoded / elem_bytes))
            .context(tr!("Nicht genug Speicher für die Messwerte", "Not enough memory for the samples"))?;
        if let Some(data) = bytes.get(offset..) {
            for group in data.chunks(stride) {
                let selected = &group[..group.len().min(group_bytes)];
                for sample in selected.chunks_exact(elem_bytes) {
                    let mut raw = [0u8; 8];
                    raw[..width].copy_from_slice(&sample[..width]);
                    // CP.Mask denotes invalid analog bits, not a digital bit selector.
                    if cp.mask != 0 && fmt.is_integer() && !comp.digital && fmt != NumberFormat::Digital16 {
                        let mask = cp.mask as u64;
                        for (k, byte) in raw[..width].iter_mut().enumerate() {
                            let shift = if little_endian { k } else { width - 1 - k };
                            *byte &= !((mask >> (8 * shift)) as u8);
                        }
                    }
                    if fmt == NumberFormat::U64 {
                        unsigned.push(if little_endian { u64::from_le_bytes(raw) } else { u64::from_be_bytes(raw) });
                    } else if fmt == NumberFormat::I64 {
                        signed.push(if little_endian { i64::from_le_bytes(raw) } else { i64::from_be_bytes(raw) });
                    }
                    out.push(decode_value(&raw[..width], fmt, little_endian));
                }
            }
        }
        segments.push(Segment {
            start,
            len: out.len() - start,
            x0: b.x0,
            add_time: b.add_time,
        });
    }
    let exact = match fmt {
        NumberFormat::U64 => Some(ExactIntegers::Unsigned(unsigned)),
        NumberFormat::I64 => Some(ExactIntegers::Signed(signed)),
        _ => None,
    };
    let loses_precision = match &exact {
        Some(ExactIntegers::Unsigned(values)) => values.iter().any(|v| *v > (1u64 << 53)),
        Some(ExactIntegers::Signed(values)) => values.iter().any(|v| v.unsigned_abs() > (1u64 << 53)),
        _ => false,
    };
    if loses_precision {
        warnings.push(format!(
            "Channel '{channel}': 64-bit counts exceed exact f64 precision; original integers retained in metadata"
        ));
    }
    Ok(DecodedComponent {
        values: out,
        format: fmt,
        exact,
        segments,
    })
}

/// Damaged concatenated files may reuse a CS index without a new CF key. Then
/// only the order tells which samples belong to a descriptor.
fn find_sample_block(file: &ImcFile, buffer: &BufferInfo) -> Option<SampleBlock> {
    let id = (buffer.section, buffer.sample_key_index);
    let mut matching = file.sample_blocks.iter().filter(|s| (s.section, s.index) == id);
    let first = matching.next()?;
    if matching.next().is_none() {
        return Some(*first);
    }
    file.sample_blocks
        .iter()
        .find(|s| (s.section, s.index) == id && s.data_offset > buffer.key_offset)
        .copied()
}

pub(in crate::io) fn decode_value(b: &[u8], fmt: NumberFormat, le: bool) -> f64 {
    macro_rules! rd {
        ($t:ty, $n:expr) => {{
            let mut a = [0u8; $n];
            a.copy_from_slice(&b[..$n]);
            if le { <$t>::from_le_bytes(a) as f64 } else { <$t>::from_be_bytes(a) as f64 }
        }};
    }
    match fmt {
        NumberFormat::U8 => b[0] as f64,
        NumberFormat::I8 => b[0] as i8 as f64,
        NumberFormat::U16 | NumberFormat::Digital16 => rd!(u16, 2),
        NumberFormat::I16 => rd!(i16, 2),
        NumberFormat::U32 => rd!(u32, 4),
        NumberFormat::I32 => rd!(i32, 4),
        NumberFormat::F32 => rd!(f32, 4),
        NumberFormat::F64 => rd!(f64, 8),
        NumberFormat::U64 => rd!(u64, 8),
        NumberFormat::I64 => rd!(i64, 8),
        NumberFormat::U48 => {
            let mut v: u64 = 0;
            for i in 0..6 {
                let byte = if le { b[i] } else { b[5 - i] };
                v |= (byte as u64) << (8 * i);
            }
            v as f64
        }
    }
}

/// Wendet Faktor und Offset aus dem CR-Key an: `physikalisch = roh * Faktor + Offset`.
///
/// Nach Spezifikation gilt die Skalierung, wenn das Transformations-Flag gesetzt ist.
/// Ganzzahlige Rohwerte (ADC-Counts) werden zusätzlich immer skaliert, da sie ohne
/// Faktor keine physikalische Bedeutung haben. Genau diese Skalierung fehlte im alten
/// Binär-Fallback – dort standen Rohwerte statt Volt im Ergebnis.
pub fn apply_scaling(values: &mut [f64], cr: Option<&CrInfo>, fmt: NumberFormat, warnings: &mut Vec<String>, channel: &str) -> (f64, f64, bool) {
    let Some(cr) = cr else {
        if fmt.is_integer() {
            warnings.push(tr_fmt!(
                "Kanal '{channel}': ganzzahlige Rohwerte ohne CR-Key (Skalierung) – Werte sind ADC-Counts",
                "Channel '{channel}': raw integers without a CR key (scaling); values are ADC counts"
            ));
        }
        return (1.0, 0.0, false);
    };
    let factor = if cr.factor == 0.0 {
        warnings.push(tr_fmt!(
            "Kanal '{channel}': CR-Faktor ist null; stattdessen wird Faktor 1 verwendet.",
            "Channel '{channel}': CR factor is zero; using 1 instead."
        ));
        1.0
    } else {
        cr.factor
    };
    let trivial = factor == 1.0 && cr.offset == 0.0;
    let apply = !trivial && (cr.transform || fmt.is_integer());
    if apply {
        for v in values.iter_mut() {
            *v = *v * factor + cr.offset;
        }
    } else if !trivial {
        warnings.push(tr_fmt!(
            "Kanal '{channel}': CR enthält Faktor {factor} / Offset {} bei Gleitkommadaten ohne Transformations-Flag – nicht angewendet",
            "Channel '{channel}': CR provides scale factor {factor} / offset {} for floating-point data without the transformation flag; scaling not applied",
            cr.offset
        ));
    }
    (factor, cr.offset, apply)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_cr_factor_replacement_records_a_warning() {
        let mut values = [20.0];
        let mut warnings = Vec::new();
        let calibration = CrInfo {
            transform: true,
            factor: 0.0,
            offset: 2.0,
            calibrated: true,
            unit: "V".into(),
        };
        assert_eq!(
            apply_scaling(&mut values, Some(&calibration), NumberFormat::I16, &mut warnings, "Test"),
            (1.0, 2.0, true)
        );
        assert_eq!(values, [22.0]);
        assert_eq!(warnings.len(), 1);
    }

    #[test]
    fn decode_formats() {
        assert_eq!(decode_value(&(-2i16).to_le_bytes(), NumberFormat::I16, true), -2.0);
        assert_eq!(decode_value(&1.5f32.to_le_bytes(), NumberFormat::F32, true), 1.5);
        assert_eq!(decode_value(&[1, 0, 0, 0, 0, 1], NumberFormat::U48, true), (1u64 + (1u64 << 40)) as f64);
        assert_eq!(decode_value(&300u16.to_be_bytes(), NumberFormat::U16, false), 300.0);
    }
}
