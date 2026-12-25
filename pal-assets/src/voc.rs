//! Sound clips stored in `VOC.MKF` (DOS) or `sounds.mkf` (Win95/98).
//!
//! DOS releases use Creative Voice (VOC) files; Win95/98 SDL PAL packages use
//! RIFF/WAVE files. Both are decoded into unsigned 8-bit mono PCM centered at
//! 128 so the rest of the pipeline stays format-agnostic.

const VOC_SIGNATURE: &[u8; 20] = b"Creative Voice File\x1a";
const RIFF_SIGNATURE: &[u8; 4] = b"RIFF";
const WAVE_TYPE: &[u8; 4] = b"WAVE";
const FMT_CHUNK: &[u8; 4] = b"fmt ";
const DATA_CHUNK: &[u8; 4] = b"data";
const PCM_FORMAT_TAG: u16 = 0x0001;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VocClip {
    pub sample_rate: u32,
    /// Unsigned 8-bit mono PCM, centered at 128.
    pub samples: Vec<u8>,
}

impl VocClip {
    /// Decode one sound clip, trying VOC then RIFF/WAVE.
    pub fn parse(data: &[u8]) -> Option<Self> {
        if data.starts_with(RIFF_SIGNATURE) {
            Self::parse_wave(data)
        } else {
            Self::parse_voc(data)
        }
    }

    fn parse_voc(data: &[u8]) -> Option<Self> {
        if data.get(..20)? != VOC_SIGNATURE {
            return None;
        }
        let data_offset = usize::from(u16::from_le_bytes(data.get(20..22)?.try_into().ok()?));
        let version = u16::from_le_bytes(data.get(22..24)?.try_into().ok()?);
        let checksum = u16::from_le_bytes(data.get(24..26)?.try_into().ok()?);
        if data_offset < 26
            || data_offset > data.len()
            || checksum != (!version).wrapping_add(0x1234)
        {
            return None;
        }

        let mut cursor = data_offset;
        let mut sample_rate = None;
        let mut samples = Vec::new();
        let mut terminated = false;
        while cursor < data.len() {
            let block_type = *data.get(cursor)?;
            cursor += 1;
            if block_type == 0 {
                terminated = true;
                break;
            }
            let size_bytes = data.get(cursor..cursor.checked_add(3)?)?;
            cursor += 3;
            let size = usize::from(size_bytes[0])
                | (usize::from(size_bytes[1]) << 8)
                | (usize::from(size_bytes[2]) << 16);
            let block = data.get(cursor..cursor.checked_add(size)?)?;
            cursor += size;

            match block_type {
                1 => {
                    let (&time_constant, payload) = block.split_first()?;
                    let (&codec, pcm) = payload.split_first()?;
                    if codec != 0 {
                        return None;
                    }
                    let rate =
                        1_000_000u32.checked_div(256u32.checked_sub(time_constant.into())?)?;
                    set_sample_rate(&mut sample_rate, rate)?;
                    samples.extend_from_slice(pcm);
                }
                2 => {
                    sample_rate?;
                    samples.extend_from_slice(block);
                }
                3 => {
                    let count = u16::from_le_bytes(block.get(..2)?.try_into().ok()?);
                    let time_constant = *block.get(2)?;
                    if block.len() != 3 {
                        return None;
                    }
                    let rate =
                        1_000_000u32.checked_div(256u32.checked_sub(time_constant.into())?)?;
                    set_sample_rate(&mut sample_rate, rate)?;
                    samples.resize(samples.len().checked_add(usize::from(count) + 1)?, 128);
                }
                4 if block.len() == 2 => {}
                5 => {}
                9 => {
                    if block.len() < 12 {
                        return None;
                    }
                    let rate = u32::from_le_bytes(block[0..4].try_into().ok()?);
                    let bits = block[4];
                    let channels = block[5];
                    let codec = u16::from_le_bytes(block[6..8].try_into().ok()?);
                    if rate == 0 || bits != 8 || channels != 1 || codec != 0 {
                        return None;
                    }
                    set_sample_rate(&mut sample_rate, rate)?;
                    samples.extend_from_slice(&block[12..]);
                }
                _ => return None,
            }
        }

        terminated
            .then_some(Self {
                sample_rate: sample_rate?,
                samples,
            })
            .filter(|clip| !clip.samples.is_empty())
    }

    /// Decode a RIFF/WAVE sound clip (Win95/98 `sounds.mkf`).
    ///
    /// Only PCM (`fmt` tag 1) mono clips are supported; 16-bit samples are
    /// converted to unsigned 8-bit centered at 128 so the rest of the pipeline
    /// stays format-agnostic. 8-bit mono clips are passed through unchanged.
    fn parse_wave(data: &[u8]) -> Option<Self> {
        if data.get(..4)? != RIFF_SIGNATURE || data.get(8..12)? != WAVE_TYPE {
            return None;
        }
        let riff_len = u32::from_le_bytes(data.get(4..8)?.try_into().ok()?) as usize;
        if riff_len + 8 > data.len() {
            return None;
        }

        let mut cursor = 12usize;
        let mut sample_rate: Option<u32> = None;
        let mut bits: Option<u16> = None;
        let mut samples: Vec<u8> = Vec::new();
        let mut have_fmt = false;
        let mut have_data = false;

        while cursor + 8 <= data.len() {
            let chunk_type = data.get(cursor..cursor + 4)?;
            let chunk_len =
                u32::from_le_bytes(data.get(cursor + 4..cursor + 8)?.try_into().ok()?) as usize;
            let chunk_start = cursor + 8;
            let chunk_end = chunk_start.checked_add(chunk_len)?;
            if chunk_end > data.len() {
                return None;
            }
            let chunk = data.get(chunk_start..chunk_end)?;

            if chunk_type == FMT_CHUNK {
                if chunk.len() != 16 || have_fmt {
                    return None;
                }
                let format_tag = u16::from_le_bytes(chunk.get(..2)?.try_into().ok()?);
                let channels = u16::from_le_bytes(chunk.get(2..4)?.try_into().ok()?);
                let rate = u32::from_le_bytes(chunk.get(4..8)?.try_into().ok()?);
                let depth = u16::from_le_bytes(chunk.get(14..16)?.try_into().ok()?);
                if format_tag != PCM_FORMAT_TAG || channels != 1 || rate == 0 {
                    return None;
                }
                if depth != 8 && depth != 16 {
                    return None;
                }
                sample_rate = Some(rate);
                bits = Some(depth);
                have_fmt = true;
            } else if chunk_type == DATA_CHUNK {
                if !have_fmt || have_data {
                    return None;
                }
                let depth = bits?;
                if depth == 16 {
                    // 16-bit signed PCM -> unsigned 8-bit centered at 128.
                    for pair in chunk.chunks_exact(2) {
                        let sample = i16::from_le_bytes([pair[0], pair[1]]);
                        samples.push(((sample as i32 + 32768) >> 8) as u8);
                    }
                } else {
                    samples.extend_from_slice(chunk);
                }
                have_data = true;
                // SDL PAL stops at the `data` chunk and ignores trailing
                // metadata (LIST, ID3, etc.), so we do the same.
                break;
            }
            // Chunks are word-aligned.
            cursor = chunk_end + (chunk_len & 1);
        }

        if !have_fmt || !have_data {
            return None;
        }
        Some(Self {
            sample_rate: sample_rate?,
            samples,
        })
        .filter(|clip| !clip.samples.is_empty())
    }
}

fn set_sample_rate(current: &mut Option<u32>, rate: u32) -> Option<()> {
    if rate == 0 || current.is_some_and(|current| current != rate) {
        return None;
    }
    *current = Some(rate);
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn voc(blocks: &[u8]) -> Vec<u8> {
        let version = 0x010a_u16;
        let mut data = VOC_SIGNATURE.to_vec();
        data.extend_from_slice(&26u16.to_le_bytes());
        data.extend_from_slice(&version.to_le_bytes());
        data.extend_from_slice(&(!version).wrapping_add(0x1234).to_le_bytes());
        data.extend_from_slice(blocks);
        data
    }

    #[test]
    fn parses_pcm_continuation_and_silence() {
        let clip = VocClip::parse(&voc(&[
            1, 4, 0, 0, 156, 0, 0, 255, 2, 2, 0, 0, 64, 192, 3, 3, 0, 0, 1, 0, 156, 0,
        ]))
        .unwrap();
        assert_eq!(clip.sample_rate, 10_000);
        assert_eq!(clip.samples, vec![0, 255, 64, 192, 128, 128]);
    }

    #[test]
    fn parses_new_pcm_markers_and_text_blocks() {
        let clip = VocClip::parse(&voc(&[
            4, 2, 0, 0, 9, 0, // marker
            5, 3, 0, 0, b'P', b'A', b'L', // text
            9, 14, 0, 0, 0x10, 0x27, 0, 0, 8, 1, 0, 0, 0, 0, 0, 0, 12, 34, // PCM
            0,
        ]))
        .unwrap();
        assert_eq!(clip.sample_rate, 10_000);
        assert_eq!(clip.samples, [12, 34]);
    }

    #[test]
    fn rejects_truncation_bad_headers_and_unsupported_codecs() {
        assert!(VocClip::parse(&[]).is_none());
        let mut bad_checksum = voc(&[0]);
        bad_checksum[24] ^= 1;
        assert!(VocClip::parse(&bad_checksum).is_none());
        assert!(VocClip::parse(&voc(&[1, 4, 0, 0, 156, 1, 0, 0, 0])).is_none());
        assert!(VocClip::parse(&voc(&[1, 8, 0])).is_none());
        assert!(VocClip::parse(&voc(&[1, 4, 0, 0, 156, 0, 0, 1])).is_none());
    }

    fn wave(fmt_bits: u16, pcm: &[u8]) -> Vec<u8> {
        let mut fmt = Vec::new();
        fmt.extend_from_slice(&PCM_FORMAT_TAG.to_le_bytes());
        fmt.extend_from_slice(&1u16.to_le_bytes()); // mono
        fmt.extend_from_slice(&22_050u32.to_le_bytes());
        fmt.extend_from_slice(&0u32.to_le_bytes()); // byte rate (unused)
        fmt.extend_from_slice(&fmt_bits.div_ceil(8).to_le_bytes()); // block align
        fmt.extend_from_slice(&fmt_bits.to_le_bytes());
        let mut data = RIFF_SIGNATURE.to_vec();
        data.extend_from_slice(&((4 + 8 + fmt.len() + 8 + pcm.len()) as u32).to_le_bytes());
        data.extend_from_slice(WAVE_TYPE);
        data.extend_from_slice(FMT_CHUNK);
        data.extend_from_slice(&(fmt.len() as u32).to_le_bytes());
        data.extend_from_slice(&fmt);
        data.extend_from_slice(DATA_CHUNK);
        data.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
        data.extend_from_slice(pcm);
        data
    }

    #[test]
    fn parses_8bit_wave_passsthrough() {
        let clip = VocClip::parse(&wave(8, &[0, 128, 255])).unwrap();
        assert_eq!(clip.sample_rate, 22_050);
        assert_eq!(clip.samples, vec![0, 128, 255]);
    }

    #[test]
    fn converts_16bit_wave_to_centered_8bit() {
        // -32768 -> 0, 0 -> 128, 32767 -> 255 (approximately).
        let pcm = [-32768i16, 0, 32767];
        let mut bytes = Vec::new();
        for sample in pcm {
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
        let clip = VocClip::parse(&wave(16, &bytes)).unwrap();
        assert_eq!(clip.sample_rate, 22_050);
        assert_eq!(clip.samples, vec![0, 128, 255]);
    }

    #[test]
    fn rejects_non_pcm_stereo_and_truncated_wave() {
        assert!(VocClip::parse(b"RIFF....WAVEfmt ").is_none());
        // Stereo is unsupported.
        let mut stereo = wave(8, &[0, 128]);
        stereo[14] = 2; // channels field
        assert!(VocClip::parse(&stereo).is_none());
        // Truncated data chunk.
        let truncated = wave(8, &[0, 128, 255]);
        assert!(VocClip::parse(&truncated[..truncated.len() - 1]).is_none());
    }
}
