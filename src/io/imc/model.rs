//! Strukturierte Darstellung einer IMC-RAW-Datei (nach dem Lesen der Keys, vor dem
//! Dekodieren der Messwerte).
//!
//! Feldbelegung (F0 = Version, F1 = Länge, ab F2 = Inhalt), verifiziert gegen den
//! Quellcode von IMCtermite:
//!
//! | Key | Felder ab F2 |
//! |-----|--------------|
//! | CF  | Prozessortyp (1 = Intel/Little-Endian); F0 ist die Formatversion |
//! | CB  | Gruppenindex, Name (Länge+Text), Kommentar (Länge+Text) |
//! | CG  | Anzahl Komponenten, Feldtyp (1 real, 2 x-monoton, 3 XY, 4..6 komplex), Dimension |
//! | CD  | dx, kalibriert, Einheit (Länge+Text) \[v2: Reduktion, MultiEvents, SortBuffer, x0, Pretrigger\] |
//! | NT  | Tag, Monat, Jahr, Stunde, Minute, Sekunde (Gleitkomma) \[v2: Zeitzone in Minuten, Zeitmodus\] |
//! | CC  | Komponentenindex (1 = Y, 2 = X bei XY), analog(1)/digital(2) |
//! | CP  | Puffer-Ref, Bytes, Zahlenformat, signifikante Bits, Maske, Offset, Folgewerte, Abstand-Bytes |
//! | Cb  | Anzahl Puffer, Bytes Userinfo, je Puffer: Ref, CS-Index, Offset im CS, Größe, Offset 1. Wert, gefüllte Bytes, (res.), x0, AddTime, Userinfo |
//! | CR  | Transformation, Faktor, Offset, kalibriert, Einheit (Länge+Text) |
//! | CN  | Gruppenindex, (res.), IndexBit, Name (Länge+Text), Kommentar (Länge+Text) |
//! | CS  | Index, danach Binärdaten \[v2: Index, Kompression (0 = keine, 1 = ZLIB), Länge, Binärdaten\] |

#[derive(Clone, Debug, Default)]
pub struct ImcFile {
    pub format_version: u32,
    /// 1 = Intel (Little-Endian)
    pub processor: i64,
    pub codepage: Option<String>,
    pub origin: Option<String>,
    pub global_trigger: Option<TriggerTime>,
    pub metadata: crate::data::metadata::DatasetMetadata,
    /// Buffer definitions may occur at file, field or component level.
    pub buffers: Vec<BufferInfo>,
    pub groups: Vec<ChannelGroup>,
    pub sample_blocks: Vec<SampleBlock>,
    pub warnings: Vec<String>,
    /// Zero-based position of the current CF section. Concatenated recordings
    /// reuse buffer references, CS indices and group numbers independently.
    pub section: usize,
    /// Group numbers of a later section, remapped where an earlier one used them.
    pub group_ids: std::collections::BTreeMap<i64, i64>,
    /// Decompressed CS payloads, see [`SampleBlock::inflated`].
    pub inflated: Vec<Vec<u8>>,
    /// Sample bytes decoded so far, bounded by [`ImcFile::charge_decoded`].
    pub decoded_bytes: std::cell::Cell<usize>,
    /// Übersicht aller Keys: (Name, Version, Offset, Länge)
    pub key_list: Vec<(String, u32, usize, usize)>,
}

impl ImcFile {
    /// Sample bytes of a CS block, decompressed if necessary.
    pub fn block_data<'a>(&'a self, buf: &'a [u8], block: &SampleBlock) -> Option<&'a [u8]> {
        match block.inflated {
            Some(index) => self.inflated.get(index).map(Vec::as_slice),
            None => buf.get(block.data_offset..)?.get(..block.data_len),
        }
    }

    /// Reject descriptors that multiply a small file into huge arrays. Shared X
    /// components and the up to 16 channels of a digital word stay well below.
    pub fn charge_decoded(&self, buf_len: usize, bytes: usize) -> anyhow::Result<()> {
        const REUSE: usize = 32;
        const ALLOWANCE: usize = 16 << 20;
        let stored = self.inflated.iter().fold(buf_len, |sum, block| sum.saturating_add(block.len()));
        let total = self.decoded_bytes.get().saturating_add(bytes);
        anyhow::ensure!(
            total <= stored.saturating_mul(REUSE).saturating_add(ALLOWANCE),
            tr!(
                "Pufferbeschreibungen verweisen zu oft auf dieselben Messdaten",
                "Buffer descriptors refer to the same sample bytes too often"
            )
        );
        self.decoded_bytes.set(total);
        Ok(())
    }
}

/// Ein Kanal (ab `CG` bis zum nächsten `CG`).
#[derive(Clone, Debug, Default)]
pub struct ChannelGroup {
    /// CF section this field belongs to.
    pub section: usize,
    /// Numeric events (`Cv`): samples of separate events with their own time bases.
    pub has_events: bool,
    pub cg: Option<CgInfo>,
    pub cd: Option<CdInfo>,
    pub trigger: Option<TriggerTime>,
    pub components: Vec<Component>,
    pub name: String,
    pub comment: String,
    pub is_digital: bool,
    /// Name aus übergeordnetem CB-Key (Gruppe)
    pub group_name: String,
    pub texts: Vec<String>,
    pub properties: std::collections::BTreeMap<String, String>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct CgInfo {
    pub n_components: i64,
    pub field_type: i64,
    pub dimension: i64,
}

#[derive(Clone, Debug, Default)]
pub struct CdInfo {
    pub version: u32,
    /// Abtastintervall in der Einheit `unit`
    pub dx: f64,
    pub calibrated: bool,
    /// Einheit der Abszisse wie in der Datei, z. B. `s` oder `ms`
    pub unit: String,
    pub x0: Option<f64>,
    pub pretrigger_application: Option<i64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TriggerTime {
    pub day: i64,
    pub month: i64,
    pub year: i64,
    pub hour: i64,
    pub minute: i64,
    pub second: f64,
    /// Minutes ahead of UTC (NT version 2); version 1 does not record a zone.
    pub utc_offset_minutes: Option<i64>,
}

impl std::fmt::Display for TriggerTime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{:04}-{:02}-{:02} {:02}:{:02}:{:06.3}",
            self.year, self.month, self.day, self.hour, self.minute, self.second
        )?;
        if let Some(offset) = self.utc_offset_minutes {
            let sign = if offset < 0 { '-' } else { '+' };
            write!(f, " {sign}{:02}:{:02}", offset.abs() / 60, offset.abs() % 60)?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default)]
pub struct Component {
    /// 1 = Y-Komponente, 2 = X-Komponente (bei XY-Daten)
    pub index: i64,
    pub digital: bool,
    pub cp: Option<CpInfo>,
    pub buffers: Vec<BufferInfo>,
    pub cr: Option<CrInfo>,
    pub cd: Option<CdInfo>,
    pub trigger: Option<TriggerTime>,
    pub channels: Vec<ChannelBinding>,
    pub properties: std::collections::BTreeMap<String, String>,
}

#[derive(Clone, Debug, Default)]
pub struct ChannelBinding {
    pub group: i64,
    /// Digital channel bit position: 1..16; zero denotes analog values.
    pub bit_index: i64,
    pub name: String,
    pub comment: String,
    pub properties: std::collections::BTreeMap<String, String>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct CpInfo {
    pub buffer_ref: i64,
    pub bytes: usize,
    pub number_format: i64,
    pub significant_bits: i64,
    pub mask: i64,
    pub offset: i64,
    pub subsequent_samples: i64,
    pub distance_bytes: i64,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct BufferInfo {
    /// CF section whose references and CS indices apply.
    pub section: usize,
    /// File position of the Cb key; samples of a recording follow its descriptors.
    pub key_offset: usize,
    pub buffer_ref: i64,
    /// Index des CS-Keys, in dem die Daten liegen
    pub sample_key_index: i64,
    /// Offset relativ zum ersten Datenbyte des CS-Keys
    pub offset_in_cs: usize,
    pub size: usize,
    /// Startposition im Ringpuffer
    pub offset_first_sample: usize,
    pub filled_bytes: usize,
    pub x0: f64,
    pub add_time: f64,
    pub new_event: bool,
}

#[derive(Clone, Debug, Default)]
pub struct CrInfo {
    pub transform: bool,
    pub factor: f64,
    pub offset: f64,
    pub calibrated: bool,
    pub unit: String,
}

/// Ein CS-Key: Index und Lage der Binärdaten in der Datei.
#[derive(Clone, Copy, Debug)]
pub struct SampleBlock {
    pub section: usize,
    pub index: i64,
    /// Absoluter Offset des ersten Datenbytes
    pub data_offset: usize,
    pub data_len: usize,
    /// Byte order declared by the CF key of the same section.
    pub little_endian: bool,
    pub compressed: bool,
    /// Index into [`ImcFile::inflated`] for a compressed block.
    pub inflated: Option<usize>,
}

/// Zahlenformate aus dem CP-Key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NumberFormat {
    U8,
    I8,
    U16,
    I16,
    U32,
    I32,
    F32,
    F64,
    Digital16,
    U48,
    U64,
    I64,
}

impl NumberFormat {
    pub fn from_code(code: i64) -> Option<Self> {
        Some(match code {
            1 => Self::U8,
            2 => Self::I8,
            3 => Self::U16,
            4 => Self::I16,
            5 => Self::U32,
            6 => Self::I32,
            7 => Self::F32,
            8 => Self::F64,
            11 => Self::Digital16,
            13 => Self::U48,
            12 => Self::U64,
            14 => Self::I64,
            _ => return None,
        })
    }

    pub fn size(self) -> usize {
        match self {
            Self::U8 | Self::I8 => 1,
            Self::U16 | Self::I16 | Self::Digital16 => 2,
            Self::U32 | Self::I32 | Self::F32 => 4,
            Self::U48 => 6,
            Self::F64 | Self::U64 | Self::I64 => 8,
        }
    }

    pub fn is_integer(self) -> bool {
        !matches!(self, Self::F32 | Self::F64)
    }

    pub fn describe(code: i64) -> &'static str {
        match code {
            1 => "uint8",
            2 => "int8",
            3 => "uint16",
            4 => "int16",
            5 => "uint32",
            6 => "int32",
            7 => "float32",
            8 => "float64",
            9 => tr!("imc transitional (nicht unterstützt)", "imc transitional (unsupported)"),
            10 => tr!("Zeitstempel ASCII (nicht unterstützt)", "ASCII timestamp (unsupported)"),
            11 => tr!("Digitalwort (2 Byte)", "Digital word (2 bytes)"),
            12 => "uint64",
            13 => "uint48",
            14 => "int64",
            _ => tr!("unbekannt", "unknown"),
        }
    }
}
