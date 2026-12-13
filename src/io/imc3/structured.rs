//! Length-checked parsing of contiguous RN1 and indexed RC5 measurements.
//! Field layouts were verified against jgoedeke/IMCtermite's IMC3 samples and
//! parser at a5f3ae32433352d05aace1b14b6456eefd42a478.

use super::{ChannelPreview, ChannelReport, HEADER};
use crate::{
    data::{Channel, Dataset, DatasetMetadata, ExactIntegers, GroupInfo, NamedText, XAxis, units},
    io::imc::{decode::decode_value, fields::decode_text_codepage, model::NumberFormat},
};
use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, SecondsFormat};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{BufReader, Read, Seek, SeekFrom},
    ops::Range,
    path::Path,
    time::Duration,
};

type BlockSpan = (String, usize, usize);
type Properties = BTreeMap<String, String>;
const EPOCH_1980: i64 = 315_532_800;
const FOOTER_LENGTH: usize = 32;

trait Source {
    fn read_at(&self, offset: usize, output: &mut [u8]) -> Result<()>;
}

struct Bytes<'a>(&'a [u8]);

impl Source for Bytes<'_> {
    fn read_at(&self, offset: usize, output: &mut [u8]) -> Result<()> {
        let input = self.0.get(offset..).and_then(|tail| tail.get(..output.len())).context("Truncated IMC3 read")?;
        output.copy_from_slice(input);
        Ok(())
    }
}

struct FileSource {
    reader: RefCell<(BufReader<File>, usize)>,
    len: usize,
}

impl FileSource {
    fn open(path: &Path) -> Result<Self> {
        let file = File::open(path).with_context(|| format!("Cannot open IMC3 file '{}'", path.display()))?;
        let len = file.metadata()?.len().try_into().context("IMC3 file is too large for this platform")?;
        Ok(Self {
            reader: RefCell::new((BufReader::new(file), 0)),
            len,
        })
    }
}

impl Source for FileSource {
    fn read_at(&self, offset: usize, output: &mut [u8]) -> Result<()> {
        let mut reader = self.reader.borrow_mut();
        let (reader, position) = &mut *reader;
        if offset != *position {
            if let Some(delta) = offset.checked_signed_diff(*position).and_then(|delta| i64::try_from(delta).ok()) {
                reader.seek_relative(delta)?;
            } else {
                reader.seek(SeekFrom::Start(offset.try_into()?))?;
            }
        }
        reader.read_exact(output).with_context(|| format!("Cannot read IMC3 data at byte {offset}"))?;
        *position = offset + output.len();
        Ok(())
    }
}

struct Cursor<'a> {
    source: &'a dyn Source,
    end: usize,
    pos: usize,
    collect_spans: bool,
    spans: Vec<BlockSpan>,
}

impl<'a> Cursor<'a> {
    fn new(source: &'a dyn Source, range: Range<usize>, collect_spans: bool) -> Self {
        Self {
            source,
            end: range.end,
            pos: range.start,
            collect_spans,
            spans: Vec::new(),
        }
    }

    fn skip(&mut self, len: usize) -> Result<Range<usize>> {
        let start = self.pos;
        self.pos = start
            .checked_add(len)
            .filter(|&end| end <= self.end)
            .with_context(|| format!("Truncated IMC3 at byte {}: expected {len} bytes", self.pos))?;
        Ok(start..self.pos)
    }

    fn fixed<const N: usize>(&mut self) -> Result<[u8; N]> {
        let mut value = [0; N];
        let span = self.skip(N)?;
        self.source.read_at(span.start, &mut value)?;
        Ok(value)
    }

    fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.fixed()?))
    }

    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.fixed()?))
    }

    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.fixed()?))
    }

    fn len64(&mut self) -> Result<usize> {
        self.u64()?.try_into().context("IMC3 size is too large for this platform")
    }

    fn f64(&mut self) -> Result<f64> {
        Ok(f64::from_le_bytes(self.fixed()?))
    }

    fn peek(&self) -> Result<Option<[u8; 4]>> {
        if self.end - self.pos < 4 {
            return Ok(None);
        }
        let mut value = [0; 4];
        self.source.read_at(self.pos, &mut value)?;
        Ok(Some(value))
    }

    fn expect(&mut self, key: &[u8; 4]) -> Result<usize> {
        let start = self.pos;
        ensure!(self.fixed::<4>()? == *key, "Expected IMC3 {} at byte {start}", String::from_utf8_lossy(key));
        Ok(start)
    }

    fn record(&mut self, start: usize) -> Result<()> {
        if !self.collect_spans {
            return Ok(());
        }
        let mut marker = [0; 3];
        self.source.read_at(start + 1, &mut marker)?;
        self.spans.push((String::from_utf8_lossy(&marker).into_owned(), start, self.pos - start));
        Ok(())
    }

    fn text16(&mut self, codepage: &str) -> Result<String> {
        let len = self.u16()? as usize;
        self.text(len, codepage)
    }

    fn text32(&mut self, codepage: &str) -> Result<String> {
        let len = self.u32()? as usize;
        self.text(len, codepage)
    }

    fn text(&mut self, len: usize, codepage: &str) -> Result<String> {
        let span = self.skip(len)?;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(len).context("Not enough memory to read IMC3 metadata")?;
        bytes.resize(len, 0);
        self.source.read_at(span.start, &mut bytes)?;
        let mut text = decode_text_codepage(&bytes, Some(codepage));
        text.truncate(text.trim_end_matches('\0').len());
        Ok(text)
    }
}

#[derive(Debug)]
struct Component {
    code: u8,
    bits: u8,
    scale: f64,
    offset: f64,
    unit: String,
}

impl Component {
    fn parse(cursor: &mut Cursor<'_>, codepage: &str) -> Result<Self> {
        let start = cursor.expect(b"|CM1")?;
        let [code, bits, _, _] = cursor.fixed()?;
        let scale = cursor.f64()?;
        let offset = cursor.f64()?;
        ensure!(scale.is_finite() && offset.is_finite(), "Invalid IMC3 CM1 calibration at byte {start}");
        let unit = cursor.text16(codepage)?;
        cursor.record(start)?;
        Ok(Self {
            code,
            bits,
            scale,
            offset,
            unit,
        })
    }

    fn format(&self) -> Result<NumberFormat> {
        NumberFormat::from_code(self.code.into()).with_context(|| format!("Unsupported IMC3 CM1 value type {}", self.code))
    }
}

struct Descriptor {
    id: u32,
    group: u32,
    dx: f64,
    x0: f64,
    unit: String,
    name: String,
    comment: String,
    y: Component,
    x: Option<Component>,
    expected_bytes: Option<usize>,
    payloads: Vec<Range<usize>>,
    trigger: Trigger,
    properties: Properties,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Trigger {
    Missing,
    Elapsed(Duration),
    Invalid,
}

impl From<Duration> for Trigger {
    fn from(duration: Duration) -> Self {
        if duration.is_zero() { Self::Missing } else { Self::Elapsed(duration) }
    }
}

struct Layout {
    channels: Vec<Descriptor>,
    metadata: DatasetMetadata,
    spans: Vec<BlockSpan>,
}

#[derive(Clone, Copy)]
enum Storage {
    Contiguous,
    Streamed,
}

fn properties(cursor: &mut Cursor<'_>, codepage: &str, values: &mut Properties) -> Result<()> {
    let start = cursor.expect(b"|CP1")?;
    cursor.skip(6)?;
    let count = cursor.u16()?;
    for _ in 0..count {
        let flags_and_kind = cursor.u16()?;
        let name = cursor.text16(codepage)?;
        let value = cursor.text32(codepage)?;
        values.insert(format!("imc3_property:{name}"), value);
        if flags_and_kind != 0 {
            values.insert(format!("imc3_property_type:{name}"), flags_and_kind.to_string());
        }
    }
    cursor.record(start)?;
    Ok(())
}

fn descriptor(cursor: &mut Cursor<'_>, storage: Storage, codepage: &str) -> Result<Descriptor> {
    let start = cursor.expect(b"|CC1")?;
    let id = cursor.u32()?;
    let dx = cursor.f64()?;
    let x0 = cursor.f64()?;
    ensure!(dx.is_finite() && x0.is_finite(), "Invalid IMC3 channel {id} X-axis at byte {start}");
    let group = cursor.u32()?;
    cursor.skip(4)?; // Default chunk length, not an actual payload length.
    let [flags, _, combination, _] = cursor.fixed()?;
    ensure!(flags & !0x02 == 0, "Unsupported IMC3 channel {id} flags {flags:#04x} (event or color data)");
    let unit = cursor.text16(codepage)?;
    cursor.record(start)?;

    let y = Component::parse(cursor, codepage)?;
    let x = match combination {
        1 => None,
        2 | 3 if matches!(storage, Storage::Contiguous) => Some(Component::parse(cursor, codepage)?),
        _ => bail!("Unsupported IMC3 channel {id} component combination {combination} for this storage layout"),
    };

    let (expected_bytes, trigger) = if matches!(storage, Storage::Contiguous) {
        let nanoseconds = cursor.peek()? == Some(*b"|CH2");
        let start = cursor.expect(if nanoseconds { b"|CH2" } else { b"|CH1" })?;
        let envelope_reduction = cursor.u32()?;
        let trigger = cursor.f64()?;
        let effective = cursor.len64()?;
        let length = cursor.len64()?;
        let envelope_length = cursor.u64()?;
        ensure!(
            envelope_reduction == 0 && envelope_length == 0 && effective == length,
            "Unsupported IMC3 envelope or multi-event data for channel {id}"
        );
        let seconds = if nanoseconds { trigger / 1e9 } else { trigger };
        let relative = Duration::try_from_secs_f64(seconds).map_or(Trigger::Invalid, Trigger::from);
        cursor.record(start)?;
        (Some(length), relative)
    } else {
        (None, Trigger::Missing)
    };

    let mut extra = Properties::new();
    if cursor.peek()? == Some(*b"|CZ1") {
        let start = cursor.expect(b"|CZ1")?;
        cursor.skip(4)?;
        extra.insert("Zdelta".into(), cursor.f64()?.to_string());
        extra.insert("Zoffset".into(), cursor.f64()?.to_string());
        extra.insert("Z_segment_length".into(), cursor.u64()?.to_string());
        extra.insert("Zunit".into(), cursor.text16(codepage)?);
        cursor.record(start)?;
    }
    while cursor.peek()? == Some(*b"|CD1") {
        let start = cursor.expect(b"|CD1")?;
        cursor.skip(20)?; // Display color and bounds only.
        cursor.record(start)?;
    }
    let start = cursor.expect(b"|CN1")?;
    ensure!(cursor.fixed::<1>()?[0] == 0, "Unsupported IMC3 bit channel {id}");
    let name = cursor.text16(codepage)?;
    let comment = cursor.text16(codepage)?;
    cursor.record(start)?;
    while cursor.peek()? == Some(*b"|CP1") {
        properties(cursor, codepage, &mut extra)?;
    }

    Ok(Descriptor {
        id,
        group,
        dx,
        x0,
        unit,
        name,
        comment,
        y,
        x,
        expected_bytes,
        payloads: Vec::new(),
        trigger,
        properties: extra,
    })
}

fn descriptors(cursor: &mut Cursor<'_>, metadata: &mut DatasetMetadata, storage: Storage) -> Result<(Vec<Descriptor>, BTreeMap<u32, usize>)> {
    let start = cursor.expect(b"|CA1")?;
    cursor.skip(8)?;
    let index_count = cursor.u32()? as usize;
    cursor.skip(8)?;
    cursor.record(start)?;
    let mut channels = Vec::new();
    let mut by_id = BTreeMap::new();
    loop {
        match cursor.peek()?.as_ref() {
            Some(b"|CC1") => {
                let channel = descriptor(cursor, storage, &metadata.codepage)?;
                ensure!(
                    by_id.insert(channel.id, channels.len()).is_none(),
                    "Duplicate IMC3 channel index {}",
                    channel.id
                );
                channels.push(channel);
            }
            Some(b"|CG1") => {
                let start = cursor.expect(b"|CG1")?;
                let id = i64::from(cursor.u32()?);
                let name = cursor.text16(&metadata.codepage)?;
                let comment = cursor.text16(&metadata.codepage)?;
                ensure!(metadata.groups.insert(id, GroupInfo { name, comment }).is_none(), "Duplicate IMC3 group {id}");
                cursor.record(start)?;
            }
            Some(b"|Ct1") => {
                let start = cursor.expect(b"|Ct1")?;
                let group = i64::from(cursor.u32()?);
                let name = cursor.text16(&metadata.codepage)?;
                let comment = cursor.text16(&metadata.codepage)?;
                let text = cursor.text32(&metadata.codepage)?;
                metadata.texts.push(NamedText { group, name, comment, text });
                cursor.record(start)?;
            }
            Some(b"|CP1") => properties(cursor, &metadata.codepage, &mut metadata.properties)?,
            Some(b"|RR1") if matches!(storage, Storage::Streamed) => break,
            None if cursor.pos == cursor.end && matches!(storage, Storage::Contiguous) => break,
            _ => bail!("Unsupported IMC3 metadata at byte {}", cursor.pos),
        }
    }
    ensure!(
        index_count == channels.len() && !channels.is_empty(),
        "IMC3 descriptor count does not match CA1"
    );
    Ok((channels, by_id))
}

fn streamed_payloads(cursor: &mut Cursor<'_>, channels: &mut [Descriptor], by_id: &BTreeMap<u32, usize>) -> Result<()> {
    while cursor.pos < cursor.end {
        match cursor.peek()?.as_ref() {
            Some(b"|RC5") => {
                let start = cursor.expect(b"|RC5")?;
                let count = cursor.u32()? as usize;
                let entries = cursor.skip(count.checked_mul(8).context("IMC3 RC5 index size overflow")?)?;
                let mut entries = Cursor::new(cursor.source, entries, false);
                for _ in 0..count {
                    let id = entries.u32()?;
                    let length = entries.u32()? as usize;
                    let payload = cursor.skip(length).with_context(|| format!("Truncated IMC3 RC5 payload for channel {id}"))?;
                    let channel = by_id.get(&id).with_context(|| format!("IMC3 RC5 references unknown channel {id}"))?;
                    channels[*channel].payloads.push(payload);
                }
                cursor.record(start)?;
            }
            Some(b"|RT1") => {
                let start = cursor.expect(b"|RT1")?;
                let count = cursor.u32()?;
                let nanos = cursor.u64()?;
                let trigger = Trigger::from(Duration::from_nanos(nanos));
                for _ in 0..count {
                    let pretrigger = cursor.f64()?;
                    let id = cursor.u32()?;
                    ensure!(cursor.u32()? == 0 && pretrigger.is_finite(), "Unsupported IMC3 RT1 metadata for channel {id}");
                    let channel = by_id.get(&id).with_context(|| format!("IMC3 RT1 references unknown channel {id}"))?;
                    let channel = &mut channels[*channel];
                    ensure!(
                        channel.trigger == Trigger::Missing || channel.trigger == trigger,
                        "Multiple IMC3 trigger times for channel {id} are not supported"
                    );
                    channel.trigger = trigger;
                    channel.properties.insert("imc3_pretrigger".into(), pretrigger.to_string());
                }
                cursor.record(start)?;
            }
            Some(b"|Ri1") => {
                let start = cursor.expect(b"|Ri1")?;
                cursor.skip(4)?;
                let count = cursor.u32()?;
                for _ in 0..count {
                    let key = cursor.fixed::<4>()?;
                    let entries = cursor.u32()? as usize;
                    let width = match &key {
                        b"|RC5" => 8,
                        b"|RT1" => {
                            cursor.skip(8)?;
                            16
                        }
                        _ => bail!("Unknown IMC3 Ri1 entry at byte {}", cursor.pos - 8),
                    };
                    cursor.skip(entries.checked_mul(width).context("IMC3 Ri1 size overflow")?)?;
                }
                cursor.record(start)?;
            }
            _ => bail!("Unsupported IMC3 streamed block at byte {}", cursor.pos),
        }
    }
    Ok(())
}

fn total_length(channel: &Descriptor) -> usize {
    // Payload slices come from non-overlapping reads of the same input file.
    channel.payloads.iter().map(|payload| payload.len()).sum()
}

fn stream_summary(cursor: &mut Cursor<'_>, channels: &[Descriptor], metadata: &mut DatasetMetadata) -> Result<()> {
    let start = cursor.expect(b"|CS1")?;
    cursor.skip(12)?;
    for channel in channels {
        let bytes = cursor.len64()?;
        cursor.skip(8)?;
        let envelope_bytes = cursor.u64()?;
        let envelope_count = cursor.u64()?;
        let events = cursor.u32()?;
        cursor.skip(4)?;
        // A continuous acquisition may report its ordinary trigger as one event.
        ensure!(
            envelope_bytes == 0 && envelope_count == 0 && events <= 1,
            "Unsupported IMC3 envelope or multi-event summary"
        );
        ensure!(
            total_length(channel) == bytes,
            "IMC3 summary does not match channel {} payload length",
            channel.id
        );
    }
    cursor.record(start)?;
    while cursor.peek()? == Some(*b"|CP1") {
        properties(cursor, &metadata.codepage, &mut metadata.properties)?;
    }
    ensure!(cursor.pos == cursor.end, "Unexpected IMC3 summary data at byte {}", cursor.pos);
    Ok(())
}

fn parse(source: &dyn Source, len: usize, collect_spans: bool) -> Result<Layout> {
    let mut header = Cursor::new(source, 0..len, false);
    ensure!(header.fixed::<8>()?.as_slice() == HEADER, "Invalid IMC3 header");
    ensure!(header.fixed::<4>()? == *b"|CB1", "Selective reading requires structured IMC3 (CB1)");
    let footer_offset = len.checked_sub(FOOTER_LENGTH).context("Missing IMC3 CJ1 footer")?;
    let mut footer = Cursor::new(source, footer_offset..len, collect_spans);
    let footer_start = footer.expect(b"|CJ1")?;
    let magic_a = footer.u32()?;
    let raw_end = footer.len64()?;
    let magic_b = footer.u32()?;
    let footer_length = footer.u32()? as usize;
    footer.skip(4)?;
    footer.expect(b"|CE1")?;
    footer.record(footer_start)?;
    ensure!(
        footer_length == FOOTER_LENGTH && (HEADER.len()..footer_offset).contains(&raw_end),
        "Invalid IMC3 CJ1 footer length or RE1 offset"
    );

    let mut before_end = Cursor::new(source, HEADER.len()..raw_end, collect_spans);
    let start = before_end.expect(b"|CB1")?;
    ensure!(
        before_end.u32()? == magic_a && before_end.u32()? == magic_b,
        "IMC3 CB1 and CJ1 identifiers do not match"
    );
    let [variant, checksum, _, compression] = before_end.fixed()?;
    ensure!(compression == 0, "Compressed IMC3 is not supported");
    ensure!(matches!(variant, 0 | 2) && checksum == 0, "Unsupported IMC3 variant or checksum mode");
    before_end.skip(4)?;
    let major = before_end.u16()?;
    let minor = before_end.u16()?;
    ensure!(major == 1 && minor <= 2, "Unsupported IMC3 CB1 version {major}.{minor}");
    before_end.record(start)?;

    let start = before_end.expect(b"|CL1")?;
    let codepage = before_end.u16()?.to_string();
    let language = before_end.u16()?.to_string();
    before_end.record(start)?;
    let start = before_end.expect(b"|CO1")?;
    let origin = before_end.text16(&codepage)?;
    let comment = before_end.text16(&codepage)?;
    before_end.record(start)?;
    if before_end.peek()? == Some(*b"|Cd1") {
        let start = before_end.expect(b"|Cd1")?;
        before_end.skip(32)?;
        before_end.record(start)?;
    }
    let mut metadata = DatasetMetadata {
        codepage,
        language,
        origin,
        ..Default::default()
    };
    if !comment.is_empty() {
        metadata.properties.insert("origin_comment".into(), comment);
    }
    metadata.properties.insert("imc3_version".into(), format!("{major}.{minor}"));

    let mut after_end = Cursor::new(source, raw_end..footer_offset, collect_spans);
    let start = after_end.expect(b"|RE1")?;
    after_end.record(start)?;

    let channels = match before_end.peek()?.as_ref() {
        Some(b"|RR1") => {
            let start = before_end.expect(b"|RR1")?;
            before_end.record(start)?;
            let start = before_end.expect(b"|RN1")?;
            let (mut channels, _) = descriptors(&mut after_end, &mut metadata, Storage::Contiguous)?;
            for channel in &mut channels {
                let length = channel.expected_bytes.expect("contiguous descriptors have lengths");
                channel.payloads.push(
                    before_end
                        .skip(length)
                        .with_context(|| format!("Truncated IMC3 RN1 payload for channel {}", channel.id))?,
                );
            }
            ensure!(before_end.pos == raw_end, "IMC3 RN1 descriptor sizes do not consume the full raw section");
            before_end.record(start)?;
            channels
        }
        Some(b"|CA1") => {
            let (mut channels, by_id) = descriptors(&mut before_end, &mut metadata, Storage::Streamed)?;
            let start = before_end.expect(b"|RR1")?;
            before_end.record(start)?;
            streamed_payloads(&mut before_end, &mut channels, &by_id)?;
            stream_summary(&mut after_end, &channels, &mut metadata)?;
            channels
        }
        _ => bail!("Unsupported IMC3 storage layout at byte {}", before_end.pos),
    };

    let mut spans = before_end.spans;
    spans.extend(after_end.spans);
    spans.extend(footer.spans);
    Ok(Layout { channels, metadata, spans })
}

pub(super) fn inspect(bytes: &[u8]) -> Result<Vec<BlockSpan>> {
    Ok(parse(&Bytes(bytes), bytes.len(), true)?.spans)
}

fn trigger_timestamp(trigger: Trigger) -> Result<Option<String>> {
    let duration = match trigger {
        Trigger::Missing => return Ok(None),
        Trigger::Elapsed(duration) => duration,
        Trigger::Invalid => bail!("negative, non-finite or out-of-range timestamp"),
    };
    let seconds = i64::try_from(duration.as_secs())?.checked_add(EPOCH_1980).context("trigger time overflow")?;
    let time = DateTime::from_timestamp(seconds, duration.subsec_nanos()).context("trigger is outside the supported calendar")?;
    Ok(Some(time.to_rfc3339_opts(SecondsFormat::AutoSi, true)))
}

struct Encoding {
    y: NumberFormat,
    x: Option<NumberFormat>,
    samples: usize,
}

impl Descriptor {
    fn encoding(&self) -> Result<Encoding> {
        let y = self.y.format()?;
        let x = self.x.as_ref().map(Component::format).transpose()?;
        let width = y.size() + x.map_or(0, NumberFormat::size);
        let len = total_length(self);
        ensure!(
            len.is_multiple_of(width),
            "IMC3 payload size does not match component widths for channel {}",
            self.id
        );
        Ok(Encoding { y, x, samples: len / width })
    }

    fn source_x_unit(&self) -> &str {
        match &self.x {
            Some(x) if self.unit.is_empty() => &x.unit,
            _ => &self.unit,
        }
    }

    fn uniform_axis(&self, time_scale: Option<f64>, samples: usize) -> Result<(f64, f64)> {
        let conversion = time_scale.unwrap_or(1.0);
        let (dx, x0) = (self.dx * conversion, self.x0 * conversion);
        ensure!(
            dx.is_finite() && x0.is_finite() && dx != 0.0 && uniform_x(dx, x0, samples.saturating_sub(1)).is_finite(),
            "Invalid IMC3 uniform X axis for channel {}",
            self.id
        );
        ensure!(time_scale.is_none() || dx > 0.0, "IMC3 time-axis interval must be positive");
        Ok((dx, x0))
    }
}

fn assign_names(layout: &mut Layout) {
    let mut names = BTreeSet::new();
    for channel in &mut layout.channels {
        let base = if channel.name.is_empty() {
            layout
                .metadata
                .groups
                .get(&i64::from(channel.group))
                .filter(|group| !group.name.is_empty())
                .map_or_else(|| format!("Channel {}", channel.id), |group| group.name.clone())
        } else {
            std::mem::take(&mut channel.name)
        };
        channel.name = if names.insert(base.clone()) {
            base
        } else {
            (2..).map(|i| format!("{base} ({i})")).find(|name| names.insert(name.clone())).unwrap()
        };
    }
}

fn sample_buffer<T>(count: usize) -> Result<Vec<T>> {
    let mut buffer = Vec::new();
    buffer.try_reserve_exact(count).context("Not enough memory to load IMC3 samples")?;
    Ok(buffer)
}

fn uniform_x(dx: f64, x0: f64, i: usize) -> f64 {
    x0 + i as f64 * dx
}

fn partition_point(mut end: usize, mut before: impl FnMut(usize) -> bool) -> usize {
    let mut start = 0;
    while start < end {
        let mid = start + (end - start) / 2;
        if before(mid) {
            start = mid + 1;
        } else {
            end = mid;
        }
    }
    start
}

/// Read a logical sample range across physically separate RC5 blocks. The
/// staging buffer also handles a single sample split across block boundaries.
fn read_samples(
    source: &dyn Source,
    spans: &[Range<usize>],
    start: usize,
    count: usize,
    width: usize,
    mut visit: impl FnMut(&[u8]) -> Result<()>,
) -> Result<()> {
    if count == 0 {
        return Ok(());
    }

    let mut offset = start;
    let mut spans = spans.iter();
    let mut span = loop {
        let span = spans.next().context("IMC3 sample offset outside payload")?;
        if offset < span.len() {
            break span.start + offset..span.end;
        }
        offset -= span.len();
    };
    let samples_per_chunk = (64 * 1024 / width).min(count);
    let mut buffer = vec![0; samples_per_chunk * width];
    let mut remaining = count;
    while remaining > 0 {
        let samples = remaining.min(samples_per_chunk);
        let mut output = &mut buffer[..samples * width];
        while !output.is_empty() {
            if span.is_empty() {
                span = spans.next().context("Truncated IMC3 sample payload")?.clone();
                continue;
            }
            let len = output.len().min(span.len());
            source.read_at(span.start, &mut output[..len])?;
            span.start += len;
            output = &mut output[len..];
        }
        for raw in buffer[..samples * width].chunks_exact(width) {
            visit(raw)?;
        }
        remaining -= samples;
    }
    Ok(())
}

fn read_axis(
    source: &dyn Source,
    desc: &Descriptor,
    encoding: &Encoding,
    time_scale: Option<f64>,
    window: Option<(f64, f64)>,
) -> Result<(XAxis, Range<usize>)> {
    ensure!(window.is_none() || time_scale.is_some(), "Channel '{}' does not have a time axis", desc.name);
    let count = encoding.samples;
    if let Some((component, format)) = desc.x.as_ref().zip(encoding.x) {
        let conversion = time_scale.unwrap_or(1.0);
        let mut coordinates = sample_buffer(if window.is_none() { count } else { 0 })?;
        let mut first = None;
        let mut previous = None;
        let mut index = 0;
        read_samples(source, &desc.payloads, count * encoding.y.size(), count, format.size(), |raw| {
            let value = (decode_value(raw, format, true) * component.scale + component.offset) * conversion;
            ensure!(value.is_finite(), "IMC3 contains non-finite explicit X coordinates");
            ensure!(
                time_scale.is_none() || previous.is_none_or(|last| last < value),
                "IMC3 channel {} explicit time coordinates must be strictly increasing",
                desc.id
            );
            if window.is_none_or(|(start, end)| start <= value && value <= end) {
                first.get_or_insert(index);
                coordinates.push(value);
            }
            previous = Some(value);
            index += 1;
            Ok(())
        })?;
        let start = first.unwrap_or(0);
        let interval = start..start + coordinates.len();
        return Ok((XAxis::Explicit(coordinates), interval));
    }

    let (dx, x0) = desc.uniform_axis(time_scale, count)?;
    let interval = if let Some((start, end)) = window.map(|range| XAxis::Uniform { dx, x0 }.snap_window(range)) {
        partition_point(count, |i| uniform_x(dx, x0, i) < start)..partition_point(count, |i| uniform_x(dx, x0, i) <= end)
    } else {
        0..count
    };
    Ok((
        XAxis::Uniform {
            dx,
            x0: uniform_x(dx, x0, interval.start),
        },
        interval,
    ))
}

fn decode_channel(source: &dyn Source, desc: Descriptor, ds: &mut Dataset, window: Option<(f64, f64)>) -> Result<ChannelReport> {
    let encoding = desc.encoding()?;
    let source_x_unit = desc.source_x_unit().to_owned();
    let time_scale = units::time_unit_to_seconds(&source_x_unit);
    let (x, interval) = read_axis(source, &desc, &encoding, time_scale, window)?;
    ensure!(
        window.is_none() || !interval.is_empty(),
        "Channel '{}' has no samples in the selected time window",
        desc.name
    );
    let samples = interval.len();
    let mut values = sample_buffer(samples)?;
    let mut exact = match encoding.y {
        NumberFormat::U64 => Some(ExactIntegers::Unsigned(sample_buffer(samples)?)),
        NumberFormat::I64 => Some(ExactIntegers::Signed(sample_buffer(samples)?)),
        _ => None,
    };
    let y_width = encoding.y.size();
    let mut loses_precision = false;
    read_samples(source, &desc.payloads, interval.start * y_width, samples, y_width, |raw| {
        values.push(decode_value(raw, encoding.y, true) * desc.y.scale + desc.y.offset);
        match &mut exact {
            Some(ExactIntegers::Unsigned(values)) => {
                let value = u64::from_le_bytes(raw.try_into().expect("eight-byte sample"));
                loses_precision |= value > 1_u64 << 53;
                values.push(value);
            }
            Some(ExactIntegers::Signed(values)) => {
                let value = i64::from_le_bytes(raw.try_into().expect("eight-byte sample"));
                loses_precision |= value.unsigned_abs() > 1_u64 << 53;
                values.push(value);
            }
            None => (),
        }
        Ok(())
    })?;

    let mut properties = desc.properties;
    properties.insert("imc3_channel_id".into(), desc.id.to_string());
    properties.insert("imc3_value_type".into(), desc.y.code.to_string());
    properties.insert("raw_scale".into(), desc.y.scale.to_string());
    properties.insert("raw_offset".into(), desc.y.offset.to_string());
    if desc.y.bits != 0 {
        properties.insert("imc3_significant_bits".into(), desc.y.bits.to_string());
    }
    if let Some(component) = desc.x {
        properties.insert("Xraw_scale".into(), component.scale.to_string());
        properties.insert("Xraw_offset".into(), component.offset.to_string());
    }
    if window.is_some() {
        properties.insert("imc3_source_first_sample".into(), interval.start.to_string());
        properties.insert("imc3_source_sample_count".into(), encoding.samples.to_string());
    }
    let name = desc.name;
    if loses_precision {
        ds.warn_import(tr_fmt!(
            "Kanal '{name}': 64-Bit-Werte überschreiten die exakte f64-Genauigkeit; Originalwerte bleiben erhalten",
            "Channel '{name}': 64-bit counts exceed exact f64 precision; original values retained"
        ));
    }
    let trigger_time = match trigger_timestamp(desc.trigger) {
        Ok(time) => time,
        Err(error) => {
            ds.warn_import(tr_fmt!(
                "IMC3-Kanal '{name}': ungültiger Trigger ignoriert ({error})",
                "IMC3 channel '{name}': invalid trigger ignored ({error})"
            ));
            None
        }
    };
    let channel = Channel {
        name,
        unit: desc.y.unit,
        comment: desc.comment,
        values,
        x,
        x_is_time: time_scale.is_some(),
        x_unit: if time_scale.is_some() { "s".into() } else { source_x_unit.clone() },
        source_x_unit,
        metadata: crate::data::ChannelMetadata {
            group: i64::from(desc.group),
            properties,
            exact_integers: exact,
            trigger_time,
            ..Default::default()
        },
    };
    let report = ChannelReport {
        name: channel.name.clone(),
        unit: channel.unit.clone(),
        samples,
        number_format: format!("IMC3 {} little endian (CM1 type {})", NumberFormat::describe(desc.y.code.into()), desc.y.code),
        factor: desc.y.scale,
        offset: desc.y.offset,
        scaled: desc.y.scale != 1.0 || desc.y.offset != 0.0,
        dx_file: if matches!(channel.x, XAxis::Explicit(_)) { 0.0 } else { desc.dx },
        x_unit_file: channel.source_x_unit.clone(),
        sample_rate_hz: channel.sample_rate(),
        x0_seconds: channel.x_at(0),
    };
    ds.channels.push(channel);
    Ok(report)
}

fn read_selection(source: &dyn Source, len: usize, names: &[String], window: Option<(f64, f64)>) -> Result<(Dataset, Vec<ChannelReport>)> {
    ensure!(
        window.is_none_or(|(start, end)| start.is_finite() && end.is_finite() && start <= end),
        "Time window needs finite ordered endpoints"
    );
    let mut layout = parse(source, len, false)?;
    assign_names(&mut layout);
    let wanted: BTreeSet<&str> = names.iter().map(String::as_str).collect();
    if !wanted.is_empty() {
        let available: BTreeSet<_> = layout.channels.iter().map(|channel| channel.name.as_str()).collect();
        if let Some(name) = wanted.difference(&available).next() {
            bail!("IMC3 channel '{name}' not found");
        }
    }
    let mut ds = Dataset {
        format: "IMC3".into(),
        metadata: layout.metadata,
        ..Default::default()
    };
    if !wanted.is_empty() {
        ds.metadata
            .properties
            .insert("imc3_source_channel_count".into(), layout.channels.len().to_string());
        ds.metadata.properties.insert("imc3_selected_channels".into(), serde_json::to_string(&wanted)?);
    }
    if let Some((start, end)) = window {
        ds.metadata.properties.insert("imc3_selected_time_start_s".into(), start.to_string());
        ds.metadata.properties.insert("imc3_selected_time_end_s".into(), end.to_string());
        ds.metadata.properties.insert("imc3_selected_time_basis".into(), "per_channel_relative".into());
        ds.warn_import(tr_fmt!(
            "IMC3-Zeitauswahl {start}..{end} s (relativ je Kanal): Teilmenge, keine vollständige Aufzeichnung",
            "IMC3 time selection {start}..{end} s (relative to each channel): subset, not the complete recording"
        ));
    }
    let mut reports = Vec::new();
    for descriptor in layout.channels {
        if wanted.is_empty() || wanted.contains(descriptor.name.as_str()) {
            reports.push(decode_channel(source, descriptor, &mut ds, window)?);
        }
    }
    let first_trigger = &ds.channels[0].metadata.trigger_time;
    if ds.channels.iter().all(|channel| channel.metadata.trigger_time == *first_trigger) {
        ds.trigger_time = first_trigger.clone();
    } else {
        let mut triggers = ds.channels.iter().filter_map(|channel| channel.metadata.trigger_time.as_deref());
        if let Some(first) = triggers.next()
            && triggers.any(|trigger| trigger != first)
        {
            ds.warn_import(
                tr!(
                    "IMC3-Kanäle haben unterschiedliche Trigger; Kanalzeitstempel bleiben ohne gemeinsamen Dateitrigger erhalten",
                    "IMC3 channels have different triggers; per-channel timestamps are retained without a common file trigger"
                )
                .into(),
            );
        }
    }
    Ok((ds, reports))
}

pub(super) fn read(bytes: &[u8]) -> Result<(Dataset, Vec<ChannelReport>)> {
    read_selection(&Bytes(bytes), bytes.len(), &[], None)
}

pub(super) fn read_file(path: &Path, names: &[String], window: Option<(f64, f64)>) -> Result<(Dataset, Vec<ChannelReport>)> {
    let source = FileSource::open(path)?;
    let (mut dataset, reports) = read_selection(&source, source.len, names, window)?;
    dataset.source = path.into();
    Ok((dataset, reports))
}

fn preview(source: &dyn Source, len: usize) -> Result<Vec<ChannelPreview>> {
    let mut layout = parse(source, len, false)?;
    assign_names(&mut layout);
    layout
        .channels
        .into_iter()
        .map(|descriptor| {
            let encoding = descriptor.encoding()?;
            let unit = descriptor.source_x_unit();
            let time_scale = units::time_unit_to_seconds(unit);
            let x_unit = if time_scale.is_some() { "s".into() } else { unit.into() };
            let uniform = encoding
                .x
                .is_none()
                .then(|| descriptor.uniform_axis(time_scale, encoding.samples))
                .transpose()?;
            Ok(ChannelPreview {
                id: descriptor.id,
                name: descriptor.name.clone(),
                unit: descriptor.y.unit,
                samples: encoding.samples,
                x_is_time: time_scale.is_some(),
                x_unit,
                x_start: uniform.filter(|_| encoding.samples > 0).map(|(_, x0)| x0),
                x_end: uniform.filter(|_| encoding.samples > 0).map(|(dx, x0)| uniform_x(dx, x0, encoding.samples - 1)),
                sample_rate_hz: uniform.filter(|_| time_scale.is_some()).map(|(dx, _)| 1.0 / dx).filter(|v| v.is_finite()),
                trigger_time: trigger_timestamp(descriptor.trigger).ok().flatten(),
            })
        })
        .collect()
}

pub(super) fn preview_file(path: &Path) -> Result<Vec<ChannelPreview>> {
    let source = FileSource::open(path)?;
    preview(&source, source.len)
}
