use std::fmt::{self, Display, Formatter};

const WIRE_VERSION: u8 = 4;
const HEADER_LEN: usize = 48;
const ROW_RECORD_LEN: usize = 8;
const CELL_LEN: usize = 20;
const METADATA_RECORD_HEADER_LEN: usize = 8;

// Preserve the metadata tags emitted by version-four pane mirrors.
const RECORD_KIND_GEOMETRY: u8 = 6;
const RECORD_KIND_LINKS: u8 = 7;
const RECORD_KIND_CLUSTERS: u8 = 9;

const GEOMETRY_HEADER_LEN: usize = 8;
const GEOMETRY_ENTRY_LEN: usize = 16;

const LINKS_HEADER_LEN: usize = 8;
const LINK_ENTRY_HEADER_LEN: usize = 4;

const CLUSTERS_HEADER_LEN: usize = 8;
const CLUSTER_ENTRY_HEADER_LEN: usize = 6;
pub const MAX_CLUSTER_ENTRY_LEN: usize = 4 * 1024;
pub const MAX_CLUSTER_RECORD_LEN: usize = 1024 * 1024;
pub const CLUSTER_CH_BASE: u32 = 0x110000;

pub const LINK_NONE: u8 = 0;
pub const MAX_LINK_ID: u8 = u8::MAX;
pub const MAX_LINK_URI_LEN: usize = 2048;

pub const PANE_WANTS_MOUSE: u8 = 1 << 2;

const FLAG_FULL_REPAINT: u8 = 1 << 0;
const FLAG_CLEAR: u8 = 1 << 1;

const COLOR_DEFAULT: u32 = 0;
const COLOR_TAG_DEFAULT: u8 = 0;
const COLOR_TAG_NAMED: u8 = 1;
const COLOR_TAG_INDEXED: u8 = 2;
const COLOR_TAG_RGB: u8 = 3;

pub const ATTR_BOLD: u16 = 1 << 0;
pub const ATTR_DIM: u16 = 1 << 1;
pub const ATTR_ITALIC: u16 = 1 << 2;
pub const ATTR_REVERSE: u16 = 1 << 3;
pub const ATTR_HIDDEN: u16 = 1 << 4;
pub const ATTR_STRIKE: u16 = 1 << 5;
pub const ATTR_SLOW_BLINK: u16 = 1 << 6;
pub const ATTR_FAST_BLINK: u16 = 1 << 7;
pub const ATTR_GROUP_CONTINUE: u16 = 1 << 11;
pub const UNDERLINE_SHIFT: u32 = 8;
const UNDERLINE_MASK: u16 = 0b111 << UNDERLINE_SHIFT;

pub const UNDERLINE_NONE: u16 = 0;
pub const UNDERLINE_STRAIGHT: u16 = 1;
pub const UNDERLINE_DOUBLE: u16 = 2;
pub const UNDERLINE_CURLY: u16 = 3;
pub const UNDERLINE_DOTTED: u16 = 4;
pub const UNDERLINE_DASHED: u16 = 5;

pub const CURSOR_SHAPE_BLOCK: u8 = 0;
pub const CURSOR_SHAPE_UNDERLINE: u8 = 1;
pub const CURSOR_SHAPE_BEAM: u8 = 2;
pub const CURSOR_SHAPE_DEFAULT: u8 = 3;
pub const CURSOR_BLINKING: u8 = 1 << 7;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WireCell {
    pub ch: u32,
    pub fg: u32,
    pub bg: u32,
    pub underline_color: u32,
    pub attrs: u16,
    pub width: u8,
    pub link: u8,
}

const _: [(); CELL_LEN] = [(); std::mem::size_of::<WireCell>()];
const _: [(); 4] = [(); std::mem::align_of::<WireCell>()];

impl Default for WireCell {
    fn default() -> Self {
        Self::BLANK
    }
}

impl WireCell {
    pub const BLANK: WireCell = WireCell {
        ch: ' ' as u32,
        fg: COLOR_DEFAULT,
        bg: COLOR_DEFAULT,
        underline_color: COLOR_DEFAULT,
        attrs: 0,
        width: 1,
        link: LINK_NONE,
    };

    pub fn character(&self) -> char {
        char::from_u32(self.ch).unwrap_or(' ')
    }

    pub fn cluster_id(&self) -> Option<u16> {
        if self.ch >= CLUSTER_CH_BASE {
            u16::try_from(self.ch - CLUSTER_CH_BASE).ok()
        } else {
            None
        }
    }

    pub fn is_group_continuation(&self) -> bool {
        self.has(ATTR_GROUP_CONTINUE)
    }

    pub fn text<'a>(&self, clusters: &'a ClusterRecord) -> std::borrow::Cow<'a, str> {
        match self.cluster_id() {
            Some(id) => match clusters.get(id) {
                Some(text) => std::borrow::Cow::Borrowed(text),
                None => std::borrow::Cow::Borrowed(" "),
            },
            None => std::borrow::Cow::Owned(self.character().to_string()),
        }
    }

    pub fn has(&self, attr: u16) -> bool {
        self.attrs & attr != 0
    }

    pub fn underline_style(&self) -> u16 {
        (self.attrs & UNDERLINE_MASK) >> UNDERLINE_SHIFT
    }

    #[inline]
    fn to_bytes(self) -> [u8; CELL_LEN] {
        let [c0, c1, c2, c3] = self.ch.to_le_bytes();
        let [f0, f1, f2, f3] = self.fg.to_le_bytes();
        let [b0, b1, b2, b3] = self.bg.to_le_bytes();
        let [u0, u1, u2, u3] = self.underline_color.to_le_bytes();
        let [a0, a1] = self.attrs.to_le_bytes();
        [
            c0, c1, c2, c3, f0, f1, f2, f3, b0, b1, b2, b3, u0, u1, u2, u3, a0, a1, self.width,
            self.link,
        ]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WireColor {
    Default,
    Named(u8),
    Indexed(u8),
    Rgb(u8, u8, u8),
}

impl WireColor {
    pub fn pack(self) -> u32 {
        match self {
            WireColor::Default => (COLOR_TAG_DEFAULT as u32) << 24,
            WireColor::Named(index) => ((COLOR_TAG_NAMED as u32) << 24) | index as u32,
            WireColor::Indexed(index) => ((COLOR_TAG_INDEXED as u32) << 24) | index as u32,
            WireColor::Rgb(r, g, b) => {
                ((COLOR_TAG_RGB as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
            },
        }
    }

    pub fn unpack(packed: u32) -> WireColor {
        match (packed >> 24) as u8 {
            COLOR_TAG_NAMED => WireColor::Named(packed as u8),
            COLOR_TAG_INDEXED => WireColor::Indexed(packed as u8),
            COLOR_TAG_RGB => WireColor::Rgb(
                ((packed >> 16) & 0xff) as u8,
                ((packed >> 8) & 0xff) as u8,
                (packed & 0xff) as u8,
            ),
            _ => WireColor::Default,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct RowRecord {
    pub y: u16,
    pub x0: u16,
    pub len: u16,
}

fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct PaneRect {
    pub x: u16,
    pub y: u16,
    pub cols: u16,
    pub rows: u16,
    pub top: u8,
    pub bottom: u8,
    pub left: u8,
    pub right: u8,
    pub flags: u8,
}

impl PaneRect {
    pub fn wants_mouse(&self) -> bool {
        self.flags & PANE_WANTS_MOUSE != 0
    }

    fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.x.to_le_bytes());
        out.extend_from_slice(&self.y.to_le_bytes());
        out.extend_from_slice(&self.cols.to_le_bytes());
        out.extend_from_slice(&self.rows.to_le_bytes());
        out.push(self.top);
        out.push(self.bottom);
        out.push(self.left);
        out.push(self.right);
        out.push(self.flags);
        out.extend_from_slice(&[0u8; 3]);
    }

    fn decode(entry: &[u8]) -> Option<Self> {
        let entry = entry.get(..GEOMETRY_ENTRY_LEN)?;
        Some(PaneRect {
            x: u16::from_le_bytes([entry[0], entry[1]]),
            y: u16::from_le_bytes([entry[2], entry[3]]),
            cols: u16::from_le_bytes([entry[4], entry[5]]),
            rows: u16::from_le_bytes([entry[6], entry[7]]),
            top: entry[8],
            bottom: entry[9],
            left: entry[10],
            right: entry[11],
            flags: entry[12],
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct GeometryRecord {
    pub panes: Vec<PaneRect>,
}

impl GeometryRecord {
    fn encode_payload(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&(self.panes.len() as u16).to_le_bytes());
        out.extend_from_slice(&(GEOMETRY_ENTRY_LEN as u16).to_le_bytes());
        put_u32(out, 0);
        for pane in &self.panes {
            pane.encode(out);
        }
    }

    fn decode(payload: &[u8]) -> Option<Self> {
        let header = payload.get(..GEOMETRY_HEADER_LEN)?;
        let pane_count = u16::from_le_bytes([header[0], header[1]]) as usize;
        let entry_len = u16::from_le_bytes([header[2], header[3]]) as usize;
        if entry_len < GEOMETRY_ENTRY_LEN {
            return None;
        }
        let entries = payload.get(GEOMETRY_HEADER_LEN..)?;
        let mut panes = Vec::with_capacity(pane_count);
        for index in 0..pane_count {
            let at = index.checked_mul(entry_len)?;
            let end = at.checked_add(entry_len)?;
            panes.push(PaneRect::decode(entries.get(at..end)?)?);
        }
        Some(GeometryRecord { panes })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkEntry {
    pub id: u8,
    pub uri: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct LinkRecord {
    pub entries: Vec<LinkEntry>,
}

impl LinkRecord {
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn encode_payload(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&(self.entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(LINK_ENTRY_HEADER_LEN as u16).to_le_bytes());
        put_u32(out, 0);
        for entry in &self.entries {
            let uri = entry.uri.as_bytes();
            out.push(entry.id);
            out.push(0);
            out.extend_from_slice(&(uri.len() as u16).to_le_bytes());
            out.extend_from_slice(uri);
        }
    }

    fn decode(payload: &[u8]) -> Option<Self> {
        let header = payload.get(..LINKS_HEADER_LEN)?;
        let entry_count = u16::from_le_bytes([header[0], header[1]]) as usize;
        let entry_header_len = u16::from_le_bytes([header[2], header[3]]) as usize;
        if entry_header_len < LINK_ENTRY_HEADER_LEN {
            return None;
        }
        let mut at = LINKS_HEADER_LEN;
        let mut entries = Vec::with_capacity(entry_count);
        for _ in 0..entry_count {
            let entry_header = payload.get(at..at.checked_add(entry_header_len)?)?;
            let id = entry_header[0];
            let uri_len = u16::from_le_bytes([entry_header[2], entry_header[3]]) as usize;
            at += entry_header_len;
            let uri = payload.get(at..at.checked_add(uri_len)?)?;
            at += uri_len;
            if id == LINK_NONE {
                return None;
            }
            entries.push(LinkEntry {
                id,
                uri: std::str::from_utf8(uri).ok()?.to_owned(),
            });
        }
        Some(LinkRecord { entries })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClusterEntry {
    pub id: u16,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct ClusterRecord {
    pub entries: Vec<ClusterEntry>,
}

impl ClusterRecord {
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn get(&self, id: u16) -> Option<&str> {
        match self.entries.binary_search_by_key(&id, |entry| entry.id) {
            Ok(index) => Some(self.entries[index].text.as_str()),
            Err(_) => self
                .entries
                .iter()
                .find(|entry| entry.id == id)
                .map(|entry| entry.text.as_str()),
        }
    }

    fn encode_payload(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&(self.entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(CLUSTER_ENTRY_HEADER_LEN as u16).to_le_bytes());
        put_u32(out, 0);
        for entry in &self.entries {
            let text = entry.text.as_bytes();
            out.extend_from_slice(&entry.id.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&(text.len() as u16).to_le_bytes());
            out.extend_from_slice(text);
        }
    }

    fn decode(payload: &[u8]) -> Option<Self> {
        if payload.len() > MAX_CLUSTER_RECORD_LEN {
            return None;
        }
        let header = payload.get(..CLUSTERS_HEADER_LEN)?;
        let entry_count = u16::from_le_bytes([header[0], header[1]]) as usize;
        let entry_header_len = u16::from_le_bytes([header[2], header[3]]) as usize;
        if entry_header_len < CLUSTER_ENTRY_HEADER_LEN {
            return None;
        }
        let mut at = CLUSTERS_HEADER_LEN;
        let mut entries: Vec<ClusterEntry> = Vec::with_capacity(entry_count.min(4096));
        for _ in 0..entry_count {
            let entry_header = payload.get(at..at.checked_add(entry_header_len)?)?;
            let id = u16::from_le_bytes([entry_header[0], entry_header[1]]);
            let text_len = u16::from_le_bytes([entry_header[4], entry_header[5]]) as usize;
            at += entry_header_len;
            if text_len == 0 || text_len > MAX_CLUSTER_ENTRY_LEN {
                return None;
            }
            let text = payload.get(at..at.checked_add(text_len)?)?;
            at += text_len;
            let text = std::str::from_utf8(text).ok()?.to_owned();
            entries.push(ClusterEntry { id, text });
        }
        entries.sort_by_key(|entry| entry.id);
        if entries.windows(2).any(|pair| pair[0].id == pair[1].id) {
            return None;
        }
        Some(ClusterRecord { entries })
    }
}

#[derive(Default)]
struct ClusterInterner {
    by_text: std::collections::HashMap<String, u16>,
    record: ClusterRecord,
    bytes: usize,
}

impl ClusterInterner {
    fn intern(&mut self, text: &str) -> Option<u32> {
        if let Some(id) = self.by_text.get(text) {
            return Some(CLUSTER_CH_BASE + *id as u32);
        }
        if text.is_empty() || text.len() > MAX_CLUSTER_ENTRY_LEN {
            return None;
        }
        let cost = CLUSTER_ENTRY_HEADER_LEN + text.len();
        if self.bytes + cost + CLUSTERS_HEADER_LEN > MAX_CLUSTER_RECORD_LEN {
            return None;
        }
        let id = u16::try_from(self.record.entries.len()).ok()?;
        self.by_text.insert(text.to_owned(), id);
        self.record.entries.push(ClusterEntry {
            id,
            text: text.to_owned(),
        });
        self.bytes += cost;
        Some(CLUSTER_CH_BASE + id as u32)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameHeader {
    pub version: u8,
    pub flags: u8,
    pub cols: u16,
    pub rows: u16,
    pub seq: u64,
    pub cursor_x: u16,
    pub cursor_y: u16,
    pub cursor_shape: u8,
    pub cursor_visible: bool,
    pub row_record_count: u32,
    pub cells_offset: u32,
    pub cells_len: u32,
    pub metadata_offset: u32,
    pub metadata_len: u32,
}

impl FrameHeader {
    pub fn full_repaint(&self) -> bool {
        self.flags & FLAG_FULL_REPAINT != 0
    }

    pub fn clear(&self) -> bool {
        self.flags & FLAG_CLEAR != 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CursorState {
    pub x: u16,
    pub y: u16,
    pub shape: u8,
    pub visible: bool,
}

impl Default for CursorState {
    fn default() -> Self {
        CursorState {
            x: 0,
            y: 0,
            shape: CURSOR_SHAPE_DEFAULT,
            visible: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodeError {
    TooShort,
    UnsupportedVersion(u8),
    BadSection,
    CellCountMismatch,
    RowOutOfRange,
    CellsExhausted,
    BadMetadataRecord,
}

impl Display for DecodeError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            DecodeError::TooShort => write!(f, "the frame is shorter than its header"),
            DecodeError::UnsupportedVersion(version) => {
                write!(f, "the frame declares wire version {}", version)
            },
            DecodeError::BadSection => write!(f, "a frame section runs outside the frame"),
            DecodeError::CellCountMismatch => {
                write!(f, "the cell section is not a whole number of cells")
            },
            DecodeError::RowOutOfRange => write!(f, "a row record runs outside the viewport"),
            DecodeError::CellsExhausted => {
                write!(f, "the row records name more cells than the frame carries")
            },
            DecodeError::BadMetadataRecord => {
                write!(
                    f,
                    "a frame metadata record is malformed or runs past its section"
                )
            },
        }
    }
}

impl std::error::Error for DecodeError {}

fn align_up(value: usize, alignment: usize) -> usize {
    value.div_ceil(alignment) * alignment
}

pub struct FrameBuilder {
    cols: u16,
    rows: u16,
    seq: u64,
    flags: u8,
    cursor: CursorState,
    records: Vec<RowRecord>,
    cells: Vec<u8>,
    metadata: Vec<u8>,
    clusters: ClusterInterner,
}

impl FrameBuilder {
    pub fn new(cols: u16, rows: u16, seq: u64) -> Self {
        FrameBuilder {
            cols,
            rows,
            seq,
            flags: 0,
            cursor: CursorState::default(),
            records: Vec::new(),
            cells: Vec::new(),
            metadata: Vec::new(),
            clusters: ClusterInterner::default(),
        }
    }

    pub fn cluster(&mut self, text: &str) -> Option<u32> {
        self.clusters.intern(text)
    }

    pub fn set_full_repaint(&mut self, full_repaint: bool) {
        self.set_flag(FLAG_FULL_REPAINT, full_repaint);
    }

    pub fn set_clear(&mut self, clear: bool) {
        self.set_flag(FLAG_CLEAR, clear);
    }

    fn set_flag(&mut self, flag: u8, on: bool) {
        if on {
            self.flags |= flag;
        } else {
            self.flags &= !flag;
        }
    }

    pub fn set_cursor(&mut self, cursor: CursorState) {
        self.cursor = cursor;
    }

    pub fn cols(&self) -> u16 {
        self.cols
    }

    pub fn rows(&self) -> u16 {
        self.rows
    }

    pub fn push_row(&mut self, y: u16, x0: u16, cells: &[WireCell]) {
        if y >= self.rows || x0 >= self.cols || cells.is_empty() {
            return;
        }
        let room = (self.cols - x0) as usize;
        let cells = &cells[..cells.len().min(room)];
        self.records.push(RowRecord {
            y,
            x0,
            len: cells.len() as u16,
        });
        let start = self.cells.len();
        self.cells.resize(start + cells.len() * CELL_LEN, 0);
        for (slot, cell) in self.cells[start..].chunks_exact_mut(CELL_LEN).zip(cells) {
            let slot: &mut [u8; CELL_LEN] = slot.try_into().expect("chunks are CELL_LEN long");
            *slot = cell.to_bytes();
        }
    }

    fn push_record(&mut self, kind: u8, payload: impl FnOnce(&mut Vec<u8>)) {
        let start = self.metadata.len();
        self.metadata.push(kind);
        self.metadata.extend_from_slice(&[0; 3]);
        self.metadata.extend_from_slice(&0u32.to_le_bytes());
        payload(&mut self.metadata);
        let payload_len = self.metadata.len() - start - METADATA_RECORD_HEADER_LEN;
        self.metadata[start + 4..start + 8].copy_from_slice(&(payload_len as u32).to_le_bytes());
        self.metadata.resize(align_up(self.metadata.len(), 4), 0);
    }

    pub fn push_geometry(&mut self, record: &GeometryRecord) {
        self.push_record(RECORD_KIND_GEOMETRY, |out| record.encode_payload(out));
    }

    pub fn push_links(&mut self, record: &LinkRecord) {
        if record.is_empty() {
            return;
        }
        self.push_record(RECORD_KIND_LINKS, |out| record.encode_payload(out));
    }

    pub fn finish(mut self) -> Vec<u8> {
        let clusters = std::mem::take(&mut self.clusters.record);
        if !clusters.is_empty() {
            self.push_record(RECORD_KIND_CLUSTERS, |out| clusters.encode_payload(out));
        }
        let records_offset = HEADER_LEN;
        let records_len = self.records.len() * ROW_RECORD_LEN;
        let cells_offset = align_up(records_offset + records_len, 4);
        let cells_len = self.cells.len();
        let metadata_offset = align_up(cells_offset + cells_len, 4);
        let metadata_len = self.metadata.len();
        let total = metadata_offset + metadata_len;

        let mut frame = Vec::with_capacity(total);
        frame.push(WIRE_VERSION);
        frame.push(self.flags);
        frame.extend_from_slice(&self.cols.to_le_bytes());
        frame.extend_from_slice(&self.rows.to_le_bytes());
        frame.extend_from_slice(&self.seq.to_le_bytes());
        frame.extend_from_slice(&self.cursor.x.to_le_bytes());
        frame.extend_from_slice(&self.cursor.y.to_le_bytes());
        frame.push(self.cursor.shape);
        frame.push(u8::from(self.cursor.visible));
        frame.extend_from_slice(&(self.records.len() as u32).to_le_bytes());
        frame.extend_from_slice(&(cells_offset as u32).to_le_bytes());
        frame.extend_from_slice(&(cells_len as u32).to_le_bytes());
        frame.extend_from_slice(&(metadata_offset as u32).to_le_bytes());
        frame.extend_from_slice(&(metadata_len as u32).to_le_bytes());
        // Retain the empty sideband range in the version-four header.
        frame.extend_from_slice(&(total as u32).to_le_bytes());
        frame.extend_from_slice(&0u32.to_le_bytes());
        debug_assert_eq!(frame.len(), HEADER_LEN);

        for record in &self.records {
            frame.extend_from_slice(&record.y.to_le_bytes());
            frame.extend_from_slice(&record.x0.to_le_bytes());
            frame.extend_from_slice(&record.len.to_le_bytes());
            frame.extend_from_slice(&0u16.to_le_bytes());
        }
        frame.resize(cells_offset, 0);
        frame.extend_from_slice(&self.cells);
        frame.resize(metadata_offset, 0);
        frame.extend_from_slice(&self.metadata);
        frame
    }
}

pub struct FrameView<'a> {
    header: FrameHeader,
    buffer: &'a [u8],
}

pub fn decode(buffer: &[u8]) -> Result<FrameView<'_>, DecodeError> {
    if buffer.len() < HEADER_LEN {
        return Err(DecodeError::TooShort);
    }
    let u16_at = |offset: usize| u16::from_le_bytes([buffer[offset], buffer[offset + 1]]);
    let u32_at = |offset: usize| {
        u32::from_le_bytes([
            buffer[offset],
            buffer[offset + 1],
            buffer[offset + 2],
            buffer[offset + 3],
        ])
    };
    let version = buffer[0];
    if version != WIRE_VERSION {
        return Err(DecodeError::UnsupportedVersion(version));
    }
    let mut seq_bytes = [0u8; 8];
    seq_bytes.copy_from_slice(&buffer[6..14]);
    let header = FrameHeader {
        version,
        flags: buffer[1],
        cols: u16_at(2),
        rows: u16_at(4),
        seq: u64::from_le_bytes(seq_bytes),
        cursor_x: u16_at(14),
        cursor_y: u16_at(16),
        cursor_shape: buffer[18],
        cursor_visible: buffer[19] != 0,
        row_record_count: u32_at(20),
        cells_offset: u32_at(24),
        cells_len: u32_at(28),
        metadata_offset: u32_at(32),
        metadata_len: u32_at(36),
    };

    let records_len = (header.row_record_count as usize)
        .checked_mul(ROW_RECORD_LEN)
        .ok_or(DecodeError::BadSection)?;
    let records_end = HEADER_LEN
        .checked_add(records_len)
        .ok_or(DecodeError::BadSection)?;
    if records_end > buffer.len() {
        return Err(DecodeError::BadSection);
    }

    let cells_offset = header.cells_offset as usize;
    let cells_len = header.cells_len as usize;
    let cells_end = cells_offset
        .checked_add(cells_len)
        .ok_or(DecodeError::BadSection)?;
    if cells_offset < records_end || cells_end > buffer.len() {
        return Err(DecodeError::BadSection);
    }
    if !cells_len.is_multiple_of(CELL_LEN) {
        return Err(DecodeError::CellCountMismatch);
    }

    let metadata_offset = header.metadata_offset as usize;
    let metadata_end = metadata_offset
        .checked_add(header.metadata_len as usize)
        .ok_or(DecodeError::BadSection)?;
    if metadata_offset < cells_end || metadata_end > buffer.len() {
        return Err(DecodeError::BadSection);
    }

    let reserved_offset = u32_at(40) as usize;
    if reserved_offset < metadata_end || reserved_offset > buffer.len() || u32_at(44) != 0 {
        return Err(DecodeError::BadSection);
    }

    let mut at = metadata_offset;
    while at < metadata_end {
        let header_end = at
            .checked_add(METADATA_RECORD_HEADER_LEN)
            .ok_or(DecodeError::BadMetadataRecord)?;
        if header_end > metadata_end {
            return Err(DecodeError::BadMetadataRecord);
        }
        let payload_len = u32::from_le_bytes([
            buffer[at + 4],
            buffer[at + 5],
            buffer[at + 6],
            buffer[at + 7],
        ]) as usize;
        let payload_end = header_end
            .checked_add(payload_len)
            .ok_or(DecodeError::BadMetadataRecord)?;
        if payload_end > metadata_end {
            return Err(DecodeError::BadMetadataRecord);
        }
        let payload = &buffer[header_end..payload_end];
        let valid = match buffer[at] {
            RECORD_KIND_GEOMETRY => GeometryRecord::decode(payload).is_some(),
            RECORD_KIND_LINKS => LinkRecord::decode(payload).is_some(),
            RECORD_KIND_CLUSTERS => ClusterRecord::decode(payload).is_some(),
            _ => false,
        };
        if !valid {
            return Err(DecodeError::BadMetadataRecord);
        }
        at = align_up(payload_end, 4);
    }

    let available_cells = cells_len / CELL_LEN;
    let mut named_cells = 0usize;
    for index in 0..header.row_record_count as usize {
        let base = HEADER_LEN + index * ROW_RECORD_LEN;
        let y = u16::from_le_bytes([buffer[base], buffer[base + 1]]);
        let x0 = u16::from_le_bytes([buffer[base + 2], buffer[base + 3]]);
        let len = u16::from_le_bytes([buffer[base + 4], buffer[base + 5]]);
        if y >= header.rows {
            return Err(DecodeError::RowOutOfRange);
        }
        if x0 as usize + len as usize > header.cols as usize {
            return Err(DecodeError::RowOutOfRange);
        }
        named_cells += len as usize;
        if named_cells > available_cells {
            return Err(DecodeError::CellsExhausted);
        }
    }
    if named_cells != available_cells {
        return Err(DecodeError::CellCountMismatch);
    }

    let view = FrameView { header, buffer };
    let mut clusters: Option<ClusterRecord> = None;
    let mut at = cells_offset;
    while at < cells_end {
        let ch = u32::from_le_bytes([buffer[at], buffer[at + 1], buffer[at + 2], buffer[at + 3]]);
        if ch >= CLUSTER_CH_BASE {
            let record = clusters.get_or_insert_with(|| view.clusters());
            let referenced = u16::try_from(ch - CLUSTER_CH_BASE)
                .ok()
                .and_then(|id| record.get(id));
            if referenced.is_none() {
                return Err(DecodeError::BadMetadataRecord);
            }
        }
        at += CELL_LEN;
    }

    Ok(view)
}

impl<'a> FrameView<'a> {
    pub fn header(&self) -> &FrameHeader {
        &self.header
    }

    pub fn cursor(&self) -> CursorState {
        CursorState {
            x: self.header.cursor_x,
            y: self.header.cursor_y,
            shape: self.header.cursor_shape,
            visible: self.header.cursor_visible,
        }
    }

    pub fn geometry(&self) -> Option<GeometryRecord> {
        let start = self.header.metadata_offset as usize;
        let end = start + self.header.metadata_len as usize;
        let mut geometry = None;
        let mut at = start;
        while at < end {
            let header_end = at + METADATA_RECORD_HEADER_LEN;
            let payload_len = u32::from_le_bytes([
                self.buffer[at + 4],
                self.buffer[at + 5],
                self.buffer[at + 6],
                self.buffer[at + 7],
            ]) as usize;
            let payload_end = header_end + payload_len;
            if self.buffer[at] == RECORD_KIND_GEOMETRY {
                geometry = GeometryRecord::decode(&self.buffer[header_end..payload_end]);
            }
            at = align_up(payload_end, 4);
        }
        geometry
    }

    pub fn links(&self) -> LinkRecord {
        let start = self.header.metadata_offset as usize;
        let end = start + self.header.metadata_len as usize;
        let mut links = LinkRecord::default();
        let mut at = start;
        while at < end {
            let header_end = at + METADATA_RECORD_HEADER_LEN;
            let payload_len = u32::from_le_bytes([
                self.buffer[at + 4],
                self.buffer[at + 5],
                self.buffer[at + 6],
                self.buffer[at + 7],
            ]) as usize;
            let payload_end = header_end + payload_len;
            if self.buffer[at] == RECORD_KIND_LINKS {
                if let Some(record) = LinkRecord::decode(&self.buffer[header_end..payload_end]) {
                    links.entries.extend(record.entries);
                }
            }
            at = align_up(payload_end, 4);
        }
        links
    }

    pub fn clusters(&self) -> ClusterRecord {
        let start = self.header.metadata_offset as usize;
        let end = start + self.header.metadata_len as usize;
        let mut clusters = ClusterRecord::default();
        let mut at = start;
        while at < end {
            let header_end = at + METADATA_RECORD_HEADER_LEN;
            let payload_len = u32::from_le_bytes([
                self.buffer[at + 4],
                self.buffer[at + 5],
                self.buffer[at + 6],
                self.buffer[at + 7],
            ]) as usize;
            let payload_end = header_end + payload_len;
            if self.buffer[at] == RECORD_KIND_CLUSTERS {
                if let Some(record) = ClusterRecord::decode(&self.buffer[header_end..payload_end]) {
                    clusters.entries.extend(record.entries);
                }
            }
            at = align_up(payload_end, 4);
        }
        clusters.entries.sort_by_key(|entry| entry.id);
        clusters
    }

    fn record_at(&self, index: usize) -> RowRecord {
        let base = HEADER_LEN + index * ROW_RECORD_LEN;
        RowRecord {
            y: u16::from_le_bytes([self.buffer[base], self.buffer[base + 1]]),
            x0: u16::from_le_bytes([self.buffer[base + 2], self.buffer[base + 3]]),
            len: u16::from_le_bytes([self.buffer[base + 4], self.buffer[base + 5]]),
        }
    }

    pub fn rows(&self) -> RowIter<'_, 'a> {
        RowIter {
            view: self,
            index: 0,
            cursor: self.header.cells_offset as usize,
        }
    }

    fn cell(&self, at: usize) -> WireCell {
        let mut chunk = [0u8; CELL_LEN];
        chunk.copy_from_slice(&self.buffer[at..at + CELL_LEN]);
        WireCell {
            ch: u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]),
            fg: u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]),
            bg: u32::from_le_bytes([chunk[8], chunk[9], chunk[10], chunk[11]]),
            underline_color: u32::from_le_bytes([chunk[12], chunk[13], chunk[14], chunk[15]]),
            attrs: u16::from_le_bytes([chunk[16], chunk[17]]),
            width: chunk[18],
            link: chunk[19],
        }
    }
}

pub struct RowIter<'v, 'a> {
    view: &'v FrameView<'a>,
    index: usize,
    cursor: usize,
}

impl<'v, 'a> Iterator for RowIter<'v, 'a> {
    type Item = (RowRecord, Vec<WireCell>);

    fn next(&mut self) -> Option<Self::Item> {
        if self.index >= self.view.header.row_record_count as usize {
            return None;
        }
        let record = self.view.record_at(self.index);
        let mut cells = Vec::with_capacity(record.len as usize);
        for offset in 0..record.len as usize {
            cells.push(self.view.cell(self.cursor + offset * CELL_LEN));
        }
        self.index += 1;
        self.cursor += record.len as usize * CELL_LEN;
        Some((record, cells))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell(character: char) -> WireCell {
        WireCell {
            ch: character as u32,
            ..WireCell::BLANK
        }
    }

    fn run(text: &str) -> Vec<WireCell> {
        text.chars().map(cell).collect()
    }

    fn grid(cols: usize, rows: usize, frame: &[u8]) -> Vec<WireCell> {
        let view = decode(frame).expect("the frame should decode");
        let mut destination = vec![WireCell::BLANK; cols * rows];
        for (record, cells) in view.rows() {
            let start = record.y as usize * cols + record.x0 as usize;
            destination[start..start + cells.len()].copy_from_slice(&cells);
        }
        destination
    }

    fn error_of(frame: &[u8]) -> Option<DecodeError> {
        decode(frame).err()
    }

    #[test]
    fn pane_mirror_frame_keeps_its_version_four_layout() {
        let mut builder = FrameBuilder::new(1, 1, 42);
        let ch = builder.cluster("e\u{0301}").unwrap();
        builder.push_row(
            0,
            0,
            &[WireCell {
                ch,
                link: 1,
                ..WireCell::BLANK
            }],
        );
        let geometry = GeometryRecord {
            panes: vec![PaneRect {
                cols: 1,
                rows: 1,
                flags: PANE_WANTS_MOUSE,
                ..PaneRect::default()
            }],
        };
        let links = LinkRecord {
            entries: vec![link(1, "file:///tmp/x")],
        };
        builder.push_geometry(&geometry);
        builder.push_links(&links);
        let frame = builder.finish();

        assert_eq!(frame[0], 4);
        let section_ranges: Vec<u32> = frame[24..48]
            .chunks_exact(4)
            .map(|field| u32::from_le_bytes(field.try_into().unwrap()))
            .collect();
        assert_eq!(section_ranges, [56, 20, 76, 96, 172, 0]);
        assert_eq!([frame[76], frame[108], frame[144]], [6, 7, 9]);
        let view = decode(&frame).unwrap();
        assert_eq!(view.geometry(), Some(geometry));
        assert_eq!(view.links(), links);
        assert_eq!(view.clusters().get(0), Some("e\u{0301}"));
    }

    #[test]
    fn frames_with_retired_window_records_are_rejected() {
        let mut frame = FrameBuilder::new(4, 1, 0).finish();
        frame[36..40].copy_from_slice(&8u32.to_le_bytes());
        frame[40..44].copy_from_slice(&56u32.to_le_bytes());
        frame.extend_from_slice(&[4, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(error_of(&frame), Some(DecodeError::BadMetadataRecord));
    }

    fn text_of(cells: &[WireCell], cols: usize, row: usize) -> String {
        cells[row * cols..(row + 1) * cols]
            .iter()
            .map(WireCell::character)
            .collect()
    }

    #[test]
    fn a_frame_round_trips_its_header_and_rows() {
        let mut builder = FrameBuilder::new(8, 3, 42);
        builder.set_full_repaint(true);
        builder.set_cursor(CursorState {
            x: 3,
            y: 1,
            shape: CURSOR_SHAPE_BEAM | CURSOR_BLINKING,
            visible: true,
        });
        builder.push_row(1, 2, &run("abc"));
        let frame = builder.finish();

        let view = decode(&frame).unwrap();
        let header = *view.header();
        assert_eq!(header.version, WIRE_VERSION);
        assert_eq!((header.cols, header.rows), (8, 3));
        assert_eq!(header.seq, 42);
        assert!(header.full_repaint());
        assert!(!header.clear());
        assert_eq!(
            view.cursor(),
            CursorState {
                x: 3,
                y: 1,
                shape: CURSOR_SHAPE_BEAM | CURSOR_BLINKING,
                visible: true
            }
        );

        let rows: Vec<_> = view.rows().collect();
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0].0,
            RowRecord {
                y: 1,
                x0: 2,
                len: 3
            }
        );
        assert_eq!(rows[0].1, run("abc"));
        assert_eq!(text_of(&grid(8, 3, &frame), 8, 1), "  abc   ");
    }

    #[test]
    fn the_cell_array_starts_on_a_four_byte_boundary() {
        for record_count in 0..5u16 {
            let mut builder = FrameBuilder::new(4, 8, 0);
            for y in 0..record_count {
                builder.push_row(y, 0, &run("z"));
            }
            let frame = builder.finish();
            let view = decode(&frame).unwrap();
            assert_eq!(view.header().cells_offset % 4, 0);
        }
    }

    #[test]
    fn every_style_field_survives_the_wire() {
        let styled = WireCell {
            ch: '\u{4f60}' as u32,
            fg: WireColor::Rgb(1, 2, 3).pack(),
            bg: WireColor::Indexed(208).pack(),
            underline_color: WireColor::Named(4).pack(),
            attrs: ATTR_BOLD | ATTR_ITALIC | ATTR_FAST_BLINK | (UNDERLINE_CURLY << UNDERLINE_SHIFT),
            width: 2,
            link: 17,
        };
        let mut builder = FrameBuilder::new(4, 1, 1);
        builder.push_row(0, 0, &[styled, WireCell::BLANK]);
        let frame = builder.finish();
        let cells = grid(4, 1, &frame);

        assert_eq!(cells[0], styled);
        assert_eq!(cells[0].character(), '\u{4f60}');
        assert!(cells[0].has(ATTR_BOLD) && cells[0].has(ATTR_ITALIC));
        assert!(!cells[0].has(ATTR_SLOW_BLINK) && cells[0].has(ATTR_FAST_BLINK));
        assert_eq!(cells[0].underline_style(), UNDERLINE_CURLY);
        assert_eq!(WireColor::unpack(cells[0].fg), WireColor::Rgb(1, 2, 3));
        assert_eq!(WireColor::unpack(cells[0].bg), WireColor::Indexed(208));
        assert_eq!(
            WireColor::unpack(cells[0].underline_color),
            WireColor::Named(4)
        );
        assert_eq!(WireColor::unpack(COLOR_DEFAULT), WireColor::Default);
    }

    #[test]
    fn a_run_that_would_overrun_the_right_edge_is_truncated_rather_than_emitted() {
        let mut builder = FrameBuilder::new(4, 1, 0);
        builder.push_row(0, 2, &run("abcd"));
        let frame = builder.finish();
        let view = decode(&frame).unwrap();
        assert_eq!(
            view.rows().next().unwrap().0,
            RowRecord {
                y: 0,
                x0: 2,
                len: 2
            }
        );
        assert_eq!(text_of(&grid(4, 1, &frame), 4, 0), "  ab");
    }

    #[test]
    fn a_run_outside_the_viewport_is_dropped_entirely() {
        let mut builder = FrameBuilder::new(4, 2, 0);
        builder.push_row(2, 0, &run("gone"));
        builder.push_row(0, 4, &run("gone"));
        builder.push_row(0, 0, &[]);
        let frame = builder.finish();
        assert_eq!(decode(&frame).unwrap().header().row_record_count, 0);
    }

    #[test]
    fn a_truncated_buffer_is_rejected() {
        let mut builder = FrameBuilder::new(4, 1, 0);
        builder.push_row(0, 0, &run("ab"));
        let frame = builder.finish();
        assert_eq!(
            error_of(&frame[..HEADER_LEN - 1]),
            Some(DecodeError::TooShort)
        );
        for cut in [HEADER_LEN, HEADER_LEN + 4, frame.len() - 1] {
            assert!(
                decode(&frame[..cut]).is_err(),
                "a frame cut at {} decoded",
                cut
            );
        }
    }

    #[test]
    fn a_foreign_wire_version_is_rejected() {
        let mut frame = FrameBuilder::new(4, 1, 0).finish();
        frame[0] = WIRE_VERSION + 1;
        assert_eq!(
            error_of(&frame),
            Some(DecodeError::UnsupportedVersion(WIRE_VERSION + 1))
        );
        for version in [2, 3] {
            frame[0] = version;
            assert_eq!(
                error_of(&frame),
                Some(DecodeError::UnsupportedVersion(version))
            );
        }
    }

    #[test]
    fn a_row_record_outside_the_viewport_is_rejected() {
        let mut builder = FrameBuilder::new(4, 2, 0);
        builder.push_row(0, 0, &run("ab"));
        let frame = builder.finish();

        let mut past_the_bottom = frame.clone();
        past_the_bottom[HEADER_LEN] = 9;
        assert_eq!(error_of(&past_the_bottom), Some(DecodeError::RowOutOfRange));

        let mut past_the_right = frame.clone();
        past_the_right[HEADER_LEN + 2] = 3;
        assert_eq!(error_of(&past_the_right), Some(DecodeError::RowOutOfRange));

        let mut overlong = frame;
        overlong[HEADER_LEN + 4] = 5;
        assert_eq!(error_of(&overlong), Some(DecodeError::RowOutOfRange));
    }

    #[test]
    fn section_offsets_that_leave_the_frame_are_rejected() {
        let mut builder = FrameBuilder::new(4, 1, 0);
        builder.push_row(0, 0, &run("ab"));
        let frame = builder.finish();

        let mut cells_past_the_end = frame.clone();
        cells_past_the_end[24..28].copy_from_slice(&(frame.len() as u32 + 8).to_le_bytes());
        assert_eq!(error_of(&cells_past_the_end), Some(DecodeError::BadSection));

        let mut cells_inside_the_records = frame.clone();
        cells_inside_the_records[24..28].copy_from_slice(&(HEADER_LEN as u32).to_le_bytes());
        assert_eq!(
            error_of(&cells_inside_the_records),
            Some(DecodeError::BadSection)
        );

        let mut metadata_past_the_end = frame.clone();
        metadata_past_the_end[36..40].copy_from_slice(&1024u32.to_le_bytes());
        assert_eq!(
            error_of(&metadata_past_the_end),
            Some(DecodeError::BadSection)
        );

        let mut nonempty_reserved_range = frame.clone();
        nonempty_reserved_range[44..48].copy_from_slice(&1024u32.to_le_bytes());
        assert_eq!(
            error_of(&nonempty_reserved_range),
            Some(DecodeError::BadSection)
        );

        let mut ragged_cells = frame;
        ragged_cells[28..32].copy_from_slice(&(CELL_LEN as u32 * 2 - 1).to_le_bytes());
        assert!(decode(&ragged_cells).is_err());
    }

    #[test]
    fn records_that_name_more_cells_than_the_frame_carries_are_rejected() {
        let mut builder = FrameBuilder::new(8, 1, 0);
        builder.push_row(0, 0, &run("ab"));
        let mut frame = builder.finish();
        frame[HEADER_LEN + 4] = 4;
        assert_eq!(error_of(&frame), Some(DecodeError::CellsExhausted));
    }

    #[test]
    fn records_that_name_fewer_cells_than_the_frame_carries_are_rejected() {
        let mut builder = FrameBuilder::new(8, 1, 0);
        builder.push_row(0, 0, &run("ab"));
        let mut frame = builder.finish();
        frame[HEADER_LEN + 4] = 1;
        assert_eq!(error_of(&frame), Some(DecodeError::CellCountMismatch));
    }

    fn pane(x: u16, y: u16, cols: u16, rows: u16, flags: u8) -> PaneRect {
        PaneRect {
            x,
            y,
            cols,
            rows,
            top: 1,
            bottom: 1,
            left: 1,
            right: 1,
            flags,
        }
    }

    #[test]
    fn a_geometry_record_round_trips_every_field_of_every_pane() {
        let record = GeometryRecord {
            panes: vec![
                pane(0, 0, 40, 20, 0),
                PaneRect {
                    x: 40,
                    y: 0,
                    cols: 40,
                    rows: 20,
                    top: 0,
                    bottom: 0,
                    left: 0,
                    right: 0,
                    flags: PANE_WANTS_MOUSE,
                },
                PaneRect {
                    x: 0,
                    y: 20,
                    cols: 80,
                    rows: 1,
                    top: 0,
                    bottom: 0,
                    left: 0,
                    right: 0,
                    flags: 0,
                },
            ],
        };

        let mut builder = FrameBuilder::new(80, 21, 0);
        builder.push_geometry(&record);
        let frame = builder.finish();

        let view = decode(&frame).unwrap();
        assert_eq!(view.geometry(), Some(record));
        assert!(view.links().is_empty());
    }

    #[test]
    fn a_frame_without_a_geometry_record_reports_none() {
        let mut builder = FrameBuilder::new(4, 1, 0);
        builder.push_row(0, 0, &run("ab"));
        builder.push_links(&LinkRecord {
            entries: vec![link(1, "file:///tmp/x")],
        });
        let frame = builder.finish();
        assert_eq!(decode(&frame).unwrap().geometry(), None);
    }

    #[test]
    fn an_empty_geometry_record_survives_the_wire_as_an_empty_list() {
        let mut builder = FrameBuilder::new(4, 1, 0);
        builder.push_geometry(&GeometryRecord::default());
        let frame = builder.finish();
        assert_eq!(
            decode(&frame).unwrap().geometry(),
            Some(GeometryRecord::default())
        );
    }

    #[test]
    fn a_geometry_record_that_names_more_panes_than_it_carries_is_rejected() {
        let mut builder = FrameBuilder::new(4, 1, 0);
        builder.push_geometry(&GeometryRecord {
            panes: vec![pane(0, 0, 4, 1, 0)],
        });
        let mut frame = builder.finish();
        let at = decode(&frame).unwrap().header().metadata_offset as usize;
        frame[at + METADATA_RECORD_HEADER_LEN..at + METADATA_RECORD_HEADER_LEN + 2]
            .copy_from_slice(&9u16.to_le_bytes());
        assert_eq!(error_of(&frame), Some(DecodeError::BadMetadataRecord));
    }

    #[test]
    fn a_geometry_record_declaring_a_shorter_entry_than_this_build_knows_is_rejected() {
        let mut builder = FrameBuilder::new(4, 1, 0);
        builder.push_geometry(&GeometryRecord {
            panes: vec![pane(0, 0, 4, 1, 0)],
        });
        let mut frame = builder.finish();
        let at = decode(&frame).unwrap().header().metadata_offset as usize;
        frame[at + METADATA_RECORD_HEADER_LEN + 2..at + METADATA_RECORD_HEADER_LEN + 4]
            .copy_from_slice(&8u16.to_le_bytes());
        assert_eq!(error_of(&frame), Some(DecodeError::BadMetadataRecord));
    }

    fn link(id: u8, uri: &str) -> LinkEntry {
        LinkEntry {
            id,
            uri: uri.to_owned(),
        }
    }

    fn linked(character: char, id: u8) -> WireCell {
        WireCell {
            link: id,
            ..cell(character)
        }
    }

    #[test]
    fn a_link_table_round_trips_every_entry_and_the_cells_that_name_them() {
        let record = LinkRecord {
            entries: vec![
                link(1, "https://example.com/one"),
                link(2, "mailto:someone@example.com"),
                link(255, ""),
            ],
        };
        let mut builder = FrameBuilder::new(6, 1, 7);
        builder.push_row(0, 0, &[linked('a', 1), linked('b', 2), cell('c')]);
        builder.push_links(&record);
        let frame = builder.finish();

        let view = decode(&frame).expect("the frame should decode");
        assert_eq!(view.links(), record);
        let cells = grid(6, 1, &frame);
        assert_eq!(cells[0].link, 1);
        assert_eq!(cells[1].link, 2);
        assert_eq!(cells[2].link, LINK_NONE);
        assert_eq!(cells[3].link, LINK_NONE);
    }

    #[test]
    fn a_link_table_shares_the_record_stream_with_geometry() {
        let links = LinkRecord {
            entries: vec![link(3, "file:///tmp/x")],
        };
        let geometry = GeometryRecord {
            panes: vec![pane(0, 0, 8, 4, PANE_WANTS_MOUSE)],
        };
        let mut builder = FrameBuilder::new(8, 4, 1);
        builder.push_geometry(&geometry);
        builder.push_links(&links);
        let frame = builder.finish();

        let view = decode(&frame).expect("the frame should decode");
        assert_eq!(view.links(), links);
        assert_eq!(view.geometry(), Some(geometry));
    }

    #[test]
    fn a_frame_without_a_link_table_reports_an_empty_one() {
        let mut builder = FrameBuilder::new(4, 1, 0);
        builder.push_row(0, 0, &run("abcd"));
        let frame = builder.finish();
        assert!(decode(&frame).unwrap().links().is_empty());
    }

    #[test]
    fn an_empty_link_table_is_never_written_to_the_wire() {
        let mut builder = FrameBuilder::new(4, 1, 0);
        builder.push_links(&LinkRecord::default());
        let frame = builder.finish();
        assert_eq!(decode(&frame).unwrap().header().metadata_len, 0);
    }

    fn one_link_frame() -> (Vec<u8>, usize) {
        let mut builder = FrameBuilder::new(4, 1, 0);
        builder.push_links(&LinkRecord {
            entries: vec![link(1, "https://example.com")],
        });
        let frame = builder.finish();
        let payload =
            decode(&frame).unwrap().header().metadata_offset as usize + METADATA_RECORD_HEADER_LEN;
        (frame, payload)
    }

    #[test]
    fn a_metadata_record_that_overruns_its_section_is_rejected() {
        let (mut frame, payload) = one_link_frame();
        frame[payload - 4..payload].copy_from_slice(&4096u32.to_le_bytes());
        assert_eq!(error_of(&frame), Some(DecodeError::BadMetadataRecord));
    }

    #[test]
    fn a_link_table_that_names_more_entries_than_it_carries_is_rejected() {
        let (mut frame, payload) = one_link_frame();
        frame[payload] = 2;
        assert_eq!(error_of(&frame), Some(DecodeError::BadMetadataRecord));
    }

    #[test]
    fn a_link_entry_header_shorter_than_this_build_knows_is_rejected() {
        let (mut frame, payload) = one_link_frame();
        frame[payload + 2] = (LINK_ENTRY_HEADER_LEN - 1) as u8;
        assert_eq!(error_of(&frame), Some(DecodeError::BadMetadataRecord));
    }

    #[test]
    fn a_link_entry_header_wider_than_this_build_knows_is_read_and_skipped() {
        let uri = "https://example.com/widened";
        let mut payload = Vec::new();
        payload.extend_from_slice(&1u16.to_le_bytes());
        payload.extend_from_slice(&((LINK_ENTRY_HEADER_LEN + 4) as u16).to_le_bytes());
        put_u32(&mut payload, 0);
        payload.push(9);
        payload.push(0);
        payload.extend_from_slice(&(uri.len() as u16).to_le_bytes());
        payload.extend_from_slice(&[0xde, 0xad, 0xbe, 0xef]);
        payload.extend_from_slice(uri.as_bytes());

        let record = LinkRecord::decode(&payload).expect("a widened entry should be readable");
        assert_eq!(record.entries, vec![link(9, uri)]);
    }

    #[test]
    fn a_link_entry_claiming_the_no_link_id_is_rejected() {
        let (mut frame, payload) = one_link_frame();
        frame[payload + LINKS_HEADER_LEN] = LINK_NONE;
        assert_eq!(error_of(&frame), Some(DecodeError::BadMetadataRecord));
    }

    #[test]
    fn a_link_entry_whose_uri_is_not_text_is_rejected() {
        let mut payload = Vec::new();
        payload.extend_from_slice(&1u16.to_le_bytes());
        payload.extend_from_slice(&(LINK_ENTRY_HEADER_LEN as u16).to_le_bytes());
        put_u32(&mut payload, 0);
        payload.push(1);
        payload.push(0);
        payload.extend_from_slice(&2u16.to_le_bytes());
        payload.extend_from_slice(&[0xff, 0xfe]);
        assert_eq!(LinkRecord::decode(&payload), None);
    }

    #[test]
    fn a_link_table_that_carries_no_entries_decodes_to_an_empty_one() {
        let mut payload = Vec::new();
        payload.extend_from_slice(&0u16.to_le_bytes());
        payload.extend_from_slice(&(LINK_ENTRY_HEADER_LEN as u16).to_le_bytes());
        put_u32(&mut payload, 0);
        assert_eq!(LinkRecord::decode(&payload), Some(LinkRecord::default()));
    }

    fn cluster_cell(builder: &mut FrameBuilder, text: &str, width: u8, attrs: u16) -> WireCell {
        WireCell {
            ch: builder.cluster(text).unwrap(),
            width,
            attrs,
            ..WireCell::BLANK
        }
    }

    fn texts(view: &FrameView<'_>, cells: &[WireCell]) -> Vec<String> {
        let clusters = view.clusters();
        cells
            .iter()
            .map(|c| c.text(&clusters).into_owned())
            .collect()
    }

    fn metadata_payload_with_clusters(entries: &[(u16, &[u8])]) -> Vec<u8> {
        let mut payload = Vec::new();
        payload.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        payload.extend_from_slice(&(CLUSTER_ENTRY_HEADER_LEN as u16).to_le_bytes());
        put_u32(&mut payload, 0);
        for (id, text) in entries {
            payload.extend_from_slice(&id.to_le_bytes());
            payload.extend_from_slice(&0u16.to_le_bytes());
            payload.extend_from_slice(&(text.len() as u16).to_le_bytes());
            payload.extend_from_slice(text);
        }
        payload
    }

    #[test]
    fn cluster_cells_groups_and_wide_cells_round_trip() {
        let mut builder = FrameBuilder::new(10, 2, 1);
        let family_head = cluster_cell(&mut builder, "\u{1F468}\u{200D}", 2, 0);
        let family_middle = cluster_cell(&mut builder, "\u{1F469}\u{200D}", 2, ATTR_GROUP_CONTINUE);
        let family_tail = WireCell {
            ch: '\u{1F467}' as u32,
            width: 2,
            attrs: ATTR_GROUP_CONTINUE,
            ..WireCell::BLANK
        };
        let filler = WireCell::BLANK;
        let wide = WireCell {
            ch: '\u{17D8}' as u32,
            width: 3,
            ..WireCell::BLANK
        };
        let row = vec![
            family_head,
            filler,
            family_middle,
            filler,
            family_tail,
            filler,
            wide,
            filler,
            filler,
        ];
        builder.push_row(0, 0, &row);
        let frame = builder.finish();
        let view = decode(&frame).unwrap();
        assert_eq!(view.header().version, WIRE_VERSION);
        let (_, cells) = view.rows().next().unwrap();
        assert_eq!(
            texts(&view, &cells),
            vec![
                "\u{1F468}\u{200D}",
                " ",
                "\u{1F469}\u{200D}",
                " ",
                "\u{1F467}",
                " ",
                "\u{17D8}",
                " ",
                " "
            ]
        );
        let continuations: Vec<bool> = cells.iter().map(|c| c.is_group_continuation()).collect();
        assert_eq!(
            continuations,
            vec![false, false, true, false, true, false, false, false, false]
        );
        assert_eq!(cells[6].width, 3);
        assert_eq!(cells[0].character(), ' ');
    }

    #[test]
    fn a_frame_without_clusters_carries_no_cluster_record() {
        let mut builder = FrameBuilder::new(4, 1, 1);
        builder.push_row(0, 0, &run("abcd"));
        let frame = builder.finish();
        let view = decode(&frame).unwrap();
        assert!(view.clusters().is_empty());
        assert_eq!(view.header().metadata_len, 0);
    }

    #[test]
    fn identical_cluster_texts_share_one_id_within_a_frame() {
        let mut builder = FrameBuilder::new(4, 1, 1);
        let first = builder.cluster("e\u{0301}").unwrap();
        let second = builder.cluster("e\u{0301}").unwrap();
        let third = builder.cluster("a\u{0301}").unwrap();
        assert_eq!(first, second);
        assert_ne!(first, third);
        let cells: Vec<WireCell> = [first, second, third]
            .iter()
            .map(|ch| WireCell {
                ch: *ch,
                ..WireCell::BLANK
            })
            .collect();
        builder.push_row(0, 0, &cells);
        let frame = builder.finish();
        assert_eq!(decode(&frame).unwrap().clusters().entries.len(), 2);
    }

    #[test]
    fn malformed_cluster_records_are_rejected() {
        assert!(
            ClusterRecord::decode(&metadata_payload_with_clusters(&[(0, b"\xff\xfe")])).is_none()
        );
        assert!(ClusterRecord::decode(&metadata_payload_with_clusters(&[(0, b"")])).is_none());
        assert!(
            ClusterRecord::decode(&metadata_payload_with_clusters(&[(0, b"ab"), (0, b"cd")]))
                .is_none()
        );
        let oversize = vec![b'a'; MAX_CLUSTER_ENTRY_LEN + 1];
        assert!(
            ClusterRecord::decode(&metadata_payload_with_clusters(&[(0, &oversize)])).is_none()
        );
        let entry = vec![b'a'; MAX_CLUSTER_ENTRY_LEN];
        let many: Vec<(u16, &[u8])> = (0..300u16).map(|id| (id, entry.as_slice())).collect();
        assert!(ClusterRecord::decode(&metadata_payload_with_clusters(&many)).is_none());
        assert_eq!(
            ClusterRecord::decode(&metadata_payload_with_clusters(&[(3, b"ok")]))
                .unwrap()
                .get(3),
            Some("ok")
        );
    }

    #[test]
    fn a_cell_referring_to_a_missing_cluster_is_rejected() {
        let mut builder = FrameBuilder::new(2, 1, 1);
        let real = cluster_cell(&mut builder, "e\u{0301}", 1, 0);
        let missing = WireCell {
            ch: CLUSTER_CH_BASE + 7,
            ..WireCell::BLANK
        };
        builder.push_row(0, 0, &[real, missing]);
        assert!(decode(&builder.finish()).is_err());
    }
}
