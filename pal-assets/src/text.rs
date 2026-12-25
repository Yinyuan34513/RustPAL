//! Traditional and Simplified Chinese text and bitmap-font resources used by PAL.

use std::collections::BTreeMap;

use crate::gbfont::{GB_FONT_CODES, GB_FONT_GLYPHS};

const DEFAULT_WORD_LENGTH: usize = 10;
const FONT_DATA_OFFSET: usize = 0x682;
const GLYPH_SIZE: usize = 30;

/// Text encoding detected from the game data directory.
///
/// DOS releases store text as Big5 (Traditional); Win95/98 releases store it
/// as GB2312 (Simplified). The code page decides how multi-byte text is
/// split into glyph keys at render time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CodePage {
    /// Traditional Chinese (DOS releases). Glyph keys are raw Big5 codes.
    #[default]
    Big5,
    /// Simplified Chinese (Win95/98 releases). Glyph keys are Unicode code
    /// points converted from the raw GB2312 bytes.
    Gb2312,
}

/// Decode one GB2312/GBK two-byte sequence to its Unicode code point.
///
/// Returns `None` for incomplete or invalid sequences. GB2312 lead bytes are
/// `0xA1..=0xF7`; the trail byte decides validity. Decoding goes through
/// `encoding_rs::GBK` (a GB2312 superset) so the result matches the platform
/// decoder used elsewhere in the desktop layer.
pub fn gb2312_code(lead: u8, trail: u8) -> Option<u16> {
    if !(0xA1..=0xF7).contains(&lead) || !(0xA1..=0xFE).contains(&trail) {
        return None;
    }
    let bytes = [lead, trail];
    let (decoded, _, had_errors) = encoding_rs::GBK.decode(&bytes);
    if had_errors {
        return None;
    }
    let code_point = decoded.chars().next()? as u32;
    u16::try_from(code_point).ok()
}

/// One 16x15 monochrome glyph from `WOR16.FON` or the built-in GB2312 font.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FontGlyph {
    pub rows: [[u8; 2]; 15],
}

/// Code-page-aware glyph mapping.
///
/// Big5 fonts key glyphs by the raw Big5 code; GB2312 fonts key glyphs by the
/// Unicode code point. `code_page()` lets the renderer decode text bytes into
/// the right key space without knowing the source format.
#[derive(Debug)]
pub struct BitmapFont {
    glyphs: BTreeMap<u16, FontGlyph>,
    code_page: CodePage,
}

impl BitmapFont {
    /// Parse the Big5 code table and its corresponding 16x15 bitmap records.
    pub fn parse(code_table: &[u8], font_data: &[u8]) -> Option<Self> {
        if code_table.is_empty() || !code_table.len().is_multiple_of(2) {
            return None;
        }
        let glyph_count = code_table.len() / 2;
        let glyph_bytes = glyph_count.checked_mul(GLYPH_SIZE)?;
        let end = FONT_DATA_OFFSET.checked_add(glyph_bytes)?;
        if font_data.len() < end {
            return None;
        }

        let mut glyphs = BTreeMap::new();
        for (code, bytes) in code_table
            .chunks_exact(2)
            .zip(font_data[FONT_DATA_OFFSET..end].chunks_exact(GLYPH_SIZE))
        {
            let code = u16::from_be_bytes([code[0], code[1]]);
            let mut rows = [[0; 2]; 15];
            for (row, source) in rows.iter_mut().zip(bytes.chunks_exact(2)) {
                row.copy_from_slice(source);
            }
            glyphs.insert(code, FontGlyph { rows });
        }
        Some(Self {
            glyphs,
            code_page: CodePage::Big5,
        })
    }

    /// Build the built-in Simplified Chinese font from the generated GB2312
    /// glyph table. Source glyphs are 16x16 (32 bytes); the trailing row is
    /// dropped to match the renderer's 16x15 geometry.
    pub fn from_gb2312() -> Self {
        let mut glyphs = BTreeMap::new();
        for (index, code) in GB_FONT_CODES.iter().enumerate() {
            let bytes = &GB_FONT_GLYPHS[index * 32..index * 32 + 30];
            let mut rows = [[0; 2]; 15];
            for (row, source) in rows.iter_mut().zip(bytes.chunks_exact(2)) {
                row.copy_from_slice(source);
            }
            glyphs.insert(*code, FontGlyph { rows });
        }
        Self {
            glyphs,
            code_page: CodePage::Gb2312,
        }
    }

    /// Look up one glyph by its code-page key (Big5 code or Unicode point).
    pub fn glyph(&self, code: u16) -> Option<&FontGlyph> {
        self.glyphs.get(&code)
    }

    /// Decode one multi-byte sequence according to this font's code page and
    /// look up the glyph. Big5 fonts key glyphs by the raw two-byte code;
    /// GB2312 fonts key glyphs by the Unicode code point decoded from the
    /// bytes. Returns `None` for incomplete or invalid sequences.
    pub fn glyph_for_bytes(&self, lead: u8, trail: u8) -> Option<&FontGlyph> {
        match self.code_page {
            CodePage::Big5 => self.glyphs.get(&u16::from_be_bytes([lead, trail])),
            CodePage::Gb2312 => gb2312_code(lead, trail).and_then(|code| self.glyphs.get(&code)),
        }
    }

    /// The text encoding this font's glyph keys belong to.
    pub fn code_page(&self) -> CodePage {
        self.code_page
    }

    pub fn glyph_count(&self) -> usize {
        self.glyphs.len()
    }
}

/// Optional Big5 item and magic descriptions supplied by SDLPAL `desc.dat`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ItemDescriptions {
    entries: BTreeMap<u16, Vec<Vec<u8>>>,
}

impl ItemDescriptions {
    /// Parse lines in the form `HEX_ID(name)=line one*line two`.
    ///
    /// Header and blank lines are ignored. `*` separates display lines while
    /// the retained text remains in its original Big5 encoding.
    pub fn parse(data: &[u8]) -> Option<Self> {
        let mut entries = BTreeMap::new();
        for raw_line in data.split(|byte| *byte == b'\n') {
            let line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
            let Some(open) = line.iter().position(|byte| *byte == b'(') else {
                continue;
            };
            let Ok(id_text) = std::str::from_utf8(&line[..open]) else {
                continue;
            };
            if id_text.is_empty() || !id_text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                continue;
            }
            let close = line.windows(2).position(|bytes| bytes == b")=")?;
            if close <= open + 1 {
                return None;
            }
            let id = u16::from_str_radix(id_text, 16).ok()?;
            let name = &line[open + 1..close];
            let description = &line[close + 2..];
            if name.is_empty()
                || description.is_empty()
                || !is_valid_big5_text(name)
                || !is_valid_big5_text(description)
            {
                return None;
            }
            let lines = description
                .split(|byte| *byte == b'*')
                .map(|line| (!line.is_empty()).then(|| line.to_vec()))
                .collect::<Option<Vec<_>>>()?;
            if entries.insert(id, lines).is_some() {
                return None;
            }
        }
        (!entries.is_empty()).then_some(Self { entries })
    }

    pub fn lines(&self, object_id: u16) -> Option<&[Vec<u8>]> {
        self.entries.get(&object_id).map(Vec::as_slice)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (u16, &[Vec<u8>])> {
        self.entries
            .iter()
            .map(|(&object_id, lines)| (object_id, lines.as_slice()))
    }
}

fn is_valid_big5_text(text: &[u8]) -> bool {
    let mut index = 0;
    while index < text.len() {
        let lead = text[index];
        if lead < 0x80 {
            index += 1;
            continue;
        }
        let Some(&trail) = text.get(index + 1) else {
            return false;
        };
        if !(0x81..=0xfe).contains(&lead)
            || !((0x40..=0x7e).contains(&trail) || (0xa1..=0xfe).contains(&trail))
        {
            return false;
        }
        index += 2;
    }
    true
}

/// Fixed-width words and indexed messages retained in their original Big5 encoding.
#[derive(Debug)]
pub struct TextLibrary {
    words: Vec<Vec<u8>>,
    messages: Vec<Vec<u8>>,
}

impl TextLibrary {
    /// Parse `WORD.DAT`, `M.MSG`, and the message-offset chunk from `SSS.MKF`.
    pub fn parse(word_data: &[u8], message_data: &[u8], message_index: &[u8]) -> Option<Self> {
        Self::parse_with_word_length(word_data, message_data, message_index, DEFAULT_WORD_LENGTH)
    }

    fn parse_with_word_length(
        word_data: &[u8],
        message_data: &[u8],
        message_index: &[u8],
        word_length: usize,
    ) -> Option<Self> {
        if word_length == 0
            || word_data.is_empty()
            || !word_data.len().is_multiple_of(word_length)
            || message_index.len() < 8
            || !message_index.len().is_multiple_of(4)
        {
            return None;
        }

        let words = word_data
            .chunks_exact(word_length)
            .map(|word| {
                let end = word
                    .iter()
                    .rposition(|byte| *byte != 0 && *byte != b' ')
                    .map_or(0, |index| index + 1);
                let mut word = word[..end].to_vec();
                if word.last() == Some(&b'1') {
                    word.pop();
                    while word.last() == Some(&b' ') {
                        word.pop();
                    }
                }
                word
            })
            .collect();

        let offsets = message_index
            .chunks_exact(4)
            .map(|bytes| {
                usize::try_from(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])).ok()
            })
            .collect::<Option<Vec<_>>>()?;
        if offsets[0] != 0
            || offsets.windows(2).any(|pair| pair[0] > pair[1])
            || offsets.last().copied()? > message_data.len()
        {
            return None;
        }
        let messages = offsets
            .windows(2)
            .map(|pair| message_data[pair[0]..pair[1]].to_vec())
            .collect();

        Some(Self { words, messages })
    }

    pub fn word(&self, index: usize) -> Option<&[u8]> {
        self.words.get(index).map(Vec::as_slice)
    }

    pub fn message(&self, index: usize) -> Option<&[u8]> {
        self.messages.get(index).map(Vec::as_slice)
    }

    pub fn word_count(&self) -> usize {
        self.words.len()
    }

    pub fn message_count(&self) -> usize {
        self.messages.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_words_and_indexed_messages() {
        let words = b"first     second   1";
        let messages = b"onetwothree";
        let mut index = Vec::new();
        for offset in [0u32, 3, 6, 11] {
            index.extend_from_slice(&offset.to_le_bytes());
        }

        let text = TextLibrary::parse(words, messages, &index).unwrap();
        assert_eq!(text.word_count(), 2);
        assert_eq!(text.word(0), Some(b"first".as_slice()));
        assert_eq!(text.word(1), Some(b"second".as_slice()));
        assert_eq!(text.message_count(), 3);
        assert_eq!(text.message(1), Some(b"two".as_slice()));
        assert_eq!(text.message(2), Some(b"three".as_slice()));
    }

    #[test]
    fn rejects_invalid_text_boundaries() {
        assert!(TextLibrary::parse(b"short", b"message", &[0; 8]).is_none());

        let past_end = [0u32, 8]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>();
        assert!(TextLibrary::parse(&[b' '; 10], b"short", &past_end).is_none());

        let backwards = [0u32, 4, 3]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>();
        assert!(TextLibrary::parse(&[b' '; 10], b"text", &backwards).is_none());
    }

    #[test]
    fn parses_optional_item_descriptions_and_line_breaks() {
        let data = b"header\r\n3d(\xa4\x40\xa4\x41)=\xa4\x42*HP+150\r\n40(\xa4\x43)=\xa4\x44\r\n";
        let descriptions = ItemDescriptions::parse(data).unwrap();
        assert_eq!(descriptions.len(), 2);
        assert_eq!(
            descriptions.lines(0x3d),
            Some([b"\xa4\x42".to_vec(), b"HP+150".to_vec()].as_slice())
        );
        assert_eq!(
            descriptions.lines(0x40),
            Some([b"\xa4\x44".to_vec()].as_slice())
        );
        assert_eq!(descriptions.lines(0x41), None);
    }

    #[test]
    fn rejects_malformed_or_duplicate_item_descriptions() {
        assert!(ItemDescriptions::parse(b"3d(\xa4\x40)=\xa4\r\n").is_none());
        assert!(
            ItemDescriptions::parse(b"3d(\xa4\x40)=first\r\n3d(\xa4\x40)=second\r\n").is_none()
        );
        assert!(ItemDescriptions::parse(b"3d(\xa4\x40)=valid\r\n40(broken\r\n").is_none());
        assert!(ItemDescriptions::parse(b"header only\r\n").is_none());
    }

    #[test]
    fn parses_font_mapping_and_rejects_truncation() {
        let mut font_data = vec![0; FONT_DATA_OFFSET + GLYPH_SIZE];
        font_data[FONT_DATA_OFFSET] = 0x80;
        let font = BitmapFont::parse(&[0xb8, 0x67], &font_data).unwrap();
        assert_eq!(font.glyph_count(), 1);
        assert_eq!(font.glyph(0xb867).unwrap().rows[0], [0x80, 0]);
        assert!(BitmapFont::parse(&[0xb8], &font_data).is_none());
        assert!(BitmapFont::parse(&[0xb8, 0x67], &font_data[..font_data.len() - 1]).is_none());
    }
}
