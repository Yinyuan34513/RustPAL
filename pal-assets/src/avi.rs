//! RIFF/AVI container parsing and Microsoft Video-1 (CRAM) decoding.
//!
//! Win95/98 releases ship `.avi` cutscenes (1-6.avi) encoded with the CRAM
//! fourcc: 16-bit video in 4x4 blocks plus 8-bit mono PCM audio. The CRAM
//! decoder is a port of SDLPAL's `PAL_RenderAVIFrameToSurface` (Microsoft
//! Video-1 decoder by Mike Melanson); container parsing mirrors
//! `PAL_ReadAVIInfo`. Output is an indexed 320x200 framebuffer (nearest-
//! scaled from the 288x180 source) matching the game's display geometry.

/// CRAM fourcc as stored little-endian in `biCompression`.
const CODEC_CRAM: u32 = u32::from_le_bytes(*b"CRAM");
/// Supported video bit depth; only 16-bit CRAM ships in PAL cutscenes.
const VIDEO_BITS: u16 = 16;
/// Output framebuffer geometry (matches the 320x200 display).
pub const AVI_OUT_WIDTH: usize = 320;
pub const AVI_OUT_HEIGHT: usize = 200;

/// One decoded video frame's source geometry and palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AviVideoInfo {
    pub width: u32,
    pub height: u32,
    /// Frame display interval in microseconds (from `avih`).
    pub microsec_per_frame: u32,
}

/// One parsed audio stream descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AviAudioInfo {
    pub channels: u16,
    pub sample_rate: u32,
    pub bits_per_sample: u16,
}

/// A fully parsed AVI file: video geometry plus the ordered movi chunk list.
#[derive(Debug, Clone)]
pub struct AviFile {
    pub video: AviVideoInfo,
    pub audio: Option<AviAudioInfo>,
    /// movi chunks in file order: `(fourcc, data)`.
    chunks: Vec<([u8; 4], Vec<u8>)>,
    cursor: usize,
}

/// Parse an AVI file, extracting video geometry, audio format and movi chunks.
///
/// Validates the RIFF/AVI header and walks `hdrl` (stream headers) and `movi`
/// (interleaved `00dc` video / `01wb` audio blocks). Returns `None` on any
/// structural violation, mirroring SDL PAL's strict `PAL_ReadAVIInfo`.
pub fn parse(data: &[u8]) -> Option<AviFile> {
    if data.get(..4)? != b"RIFF" || data.get(8..12)? != b"AVI " {
        return None;
    }
    let riff_len = u32::from_le_bytes(data.get(4..8)?.try_into().ok()?) as usize;
    if riff_len + 8 > data.len() {
        return None;
    }

    let mut video: Option<AviVideoInfo> = None;
    let mut audio: Option<AviAudioInfo> = None;
    let mut chunks: Vec<([u8; 4], Vec<u8>)> = Vec::new();
    let mut microsec_per_frame = 0u32;

    // Walk hdrl for stream descriptors. Real AVI files wrap each strl in a
    // nested LIST('strl'), so recurse one level into LIST chunks.
    let hdrl = find_list(data, b"hdrl")?;
    let mut pos = hdrl + 12; // skip LIST + 'hdrl' fourcc
    let hdrl_end =
        hdrl + 8 + u32::from_le_bytes(data.get(hdrl + 4..hdrl + 8)?.try_into().ok()?) as usize;
    while pos + 8 <= hdrl_end {
        let tag = data.get(pos..pos + 4)?;
        let len = u32::from_le_bytes(data.get(pos + 4..pos + 8)?.try_into().ok()?) as usize;
        let body = pos + 8;
        let body_end = body.checked_add(len)?;
        if body_end > data.len() {
            return None;
        }
        if tag == b"avih" && len >= 8 {
            microsec_per_frame = u32::from_le_bytes(data.get(body..body + 4)?.try_into().ok()?);
        } else if tag == b"LIST" && data.get(body..body + 4)? == b"strl" {
            // Nested LIST('strl'): recurse into its contents.
            let strl_body = body + 4;
            let mut inner = strl_body;
            let mut stream_tag: Option<[u8; 4]> = None;
            let mut video_fmt: Option<(u32, u32, u16, u32)> = None;
            let mut audio_fmt: Option<(u16, u32, u16)> = None;
            while inner + 8 <= body_end {
                let itag = data.get(inner..inner + 4)?;
                let ilen =
                    u32::from_le_bytes(data.get(inner + 4..inner + 8)?.try_into().ok()?) as usize;
                let ibody = inner + 8;
                let ibody_end = ibody.checked_add(ilen)?;
                if ibody_end > data.len() {
                    return None;
                }
                if itag == b"strh" && ilen >= 48 {
                    stream_tag = Some(data.get(ibody..ibody + 4)?.try_into().ok()?);
                } else if itag == b"strf" {
                    if stream_tag.as_ref() == Some(b"vids") && ilen >= 20 {
                        // BITMAPINFOHEADER: biSize(0..4) biWidth(4..8) biHeight(8..12)
                        // biPlanes(12..14) biBitCount(14..16) biCompression(16..20)
                        let w =
                            u32::from_le_bytes(data.get(ibody + 4..ibody + 8)?.try_into().ok()?);
                        let h =
                            u32::from_le_bytes(data.get(ibody + 8..ibody + 12)?.try_into().ok()?);
                        let bits =
                            u16::from_le_bytes(data.get(ibody + 14..ibody + 16)?.try_into().ok()?);
                        let comp =
                            u32::from_le_bytes(data.get(ibody + 16..ibody + 20)?.try_into().ok()?);
                        video_fmt = Some((w, h, bits, comp));
                    } else if stream_tag.as_ref() == Some(b"auds") && ilen >= 16 {
                        // WAVEFORMATEX: wFormatTag(0..2) nChannels(2..4) nSamplesPerSec(4..8)
                        // nAvgBytesPerSec(8..12) nBlockAlign(12..14) wBitsPerSample(14..16)
                        let format_tag =
                            u16::from_le_bytes(data.get(ibody..ibody + 2)?.try_into().ok()?);
                        let ch =
                            u16::from_le_bytes(data.get(ibody + 2..ibody + 4)?.try_into().ok()?);
                        let rate =
                            u32::from_le_bytes(data.get(ibody + 4..ibody + 8)?.try_into().ok()?);
                        let bits =
                            u16::from_le_bytes(data.get(ibody + 14..ibody + 16)?.try_into().ok()?);
                        if format_tag == 1 {
                            // PCM only; matches SDL PAL's WAVEFormatPCM check.
                            audio_fmt = Some((ch, rate, bits));
                        }
                    }
                }
                inner = ibody_end + (ilen & 1);
            }
            if let Some((w, h, bits, comp)) = video_fmt {
                if bits != VIDEO_BITS || comp != CODEC_CRAM {
                    return None;
                }
                video = Some(AviVideoInfo {
                    width: w,
                    height: h,
                    microsec_per_frame,
                });
            }
            if let Some((ch, rate, bits)) = audio_fmt {
                audio = Some(AviAudioInfo {
                    channels: ch,
                    sample_rate: rate,
                    bits_per_sample: bits,
                });
            }
        }
        pos = body_end + (len & 1);
    }

    // Collect movi chunks (video 00dc and audio 01wb) in file order. Win95/98
    // AVI files nest media chunks inside LIST('rec') containers, so recurse
    // one level into LIST chunks; DOS-style flat movi also works.
    let movi = find_list(data, b"movi")?;
    let movi_end =
        movi + 8 + u32::from_le_bytes(data.get(movi + 4..movi + 8)?.try_into().ok()?) as usize;
    collect_movi_chunks(data, movi + 12, movi_end, &mut chunks)?;

    let video = video?;
    Some(AviFile {
        video,
        audio,
        chunks,
        cursor: 0,
    })
}

/// Collect media chunks from a movi region, recursing into nested LIST containers.
///
/// Win95/98 AVI files nest `00dc`/`01wb` media chunks inside `LIST('rec')`
/// containers; DOS-style flat movi lists them directly. Both are handled here
/// in file order so playback sees video and audio interleaved correctly.
fn collect_movi_chunks(
    data: &[u8],
    start: usize,
    end: usize,
    chunks: &mut Vec<([u8; 4], Vec<u8>)>,
) -> Option<()> {
    let mut pos = start;
    while pos + 8 <= end {
        let tag = data.get(pos..pos + 4)?;
        let len = u32::from_le_bytes(data.get(pos + 4..pos + 8)?.try_into().ok()?) as usize;
        let body = pos + 8;
        let body_end = body.checked_add(len)?.min(end);
        if body_end > data.len() {
            return None;
        }
        if tag == b"00dc" || tag == b"01wb" {
            let fourcc: [u8; 4] = tag.try_into().ok()?;
            chunks.push((fourcc, data.get(body..body_end)?.to_vec()));
        } else if tag == b"LIST" && body + 4 <= body_end {
            // Nested container (e.g. LIST('rec')): recurse into its contents.
            let inner_start = body + 4;
            collect_movi_chunks(data, inner_start, body_end, chunks)?;
        }
        pos = body_end + (len & 1);
    }
    Some(())
}

/// Find a top-level RIFF LIST by fourcc, skipping non-LIST chunks (e.g. JUNK).
fn find_list(data: &[u8], fourcc: &[u8; 4]) -> Option<usize> {
    let mut pos = 12; // skip RIFF + size + AVI
    while pos + 8 <= data.len() {
        let tag = data.get(pos..pos + 4)?;
        let len = u32::from_le_bytes(data.get(pos + 4..pos + 8)?.try_into().ok()?) as usize;
        let body_end = pos.checked_add(8)?.checked_add(len)?;
        if body_end > data.len() {
            return None;
        }
        if tag == b"LIST" && data.get(pos + 8..pos + 12)? == fourcc {
            return Some(pos);
        }
        pos = body_end + (len & 1);
    }
    None
}

/// Load one `.avi` cutscene from a data directory, trying the exact name first
/// then any case-insensitive match (DOS ships upper-case, Win95/98 lower-case).
///
/// Returns `None` when the file is missing or fails the strict RIFF/AVI parse.
pub fn load_from_data_dir(data_dir: &std::path::Path, name: &str) -> Option<AviFile> {
    let exact = data_dir.join(name);
    let bytes = if exact.is_file() {
        std::fs::read(&exact).ok()?
    } else {
        let lower = name.to_ascii_lowercase();
        let entries = std::fs::read_dir(data_dir).ok()?;
        let path = entries.flatten().find_map(|entry| {
            let file_name = entry.file_name();
            file_name
                .to_str()
                .filter(|name| name.eq_ignore_ascii_case(&lower))
                .filter(|_| entry.path().is_file())
                .map(|_| entry.path())
        })?;
        std::fs::read(&path).ok()?
    };
    parse(&bytes)
}

impl AviFile {
    /// Next movi chunk `(fourcc, data)` in order, or `None` at end of file.
    pub fn next_chunk(&mut self) -> Option<([u8; 4], &[u8])> {
        let (tag, data) = self.chunks.get(self.cursor)?;
        self.cursor += 1;
        Some((*tag, data))
    }

    /// Frame display interval in microseconds; 0 means unlimited.
    pub fn microsec_per_frame(&self) -> u32 {
        self.video.microsec_per_frame
    }

    /// Source video geometry.
    pub fn video(&self) -> AviVideoInfo {
        self.video
    }

    /// Audio stream descriptor, when present.
    pub fn audio(&self) -> Option<AviAudioInfo> {
        self.audio
    }
}

/// Decode one CRAM video chunk into an RGB565 framebuffer at source geometry.
///
/// The CRAM stream is a sequence of 4x4 block commands (skip / solid / 2-color /
/// 8-color) written bottom-up; this is a faithful port of SDLPAL's
/// `PAL_RenderAVIFrameToSurface`. Output pixels are RGB565 (`0xRRRR RGGGG BBBBB`,
/// 5 bits per channel) so the desktop layer can convert them to truecolor for
/// presentation, matching SDL PAL's 16-bit surface. Returns `None` on a
/// truncated or malformed stream.
/// Decode one CRAM chunk into a fresh RGB555 framebuffer (source geometry).
///
/// This is a convenience wrapper over [`decode_cram_frame_into`] that
/// allocates a zeroed buffer. For cutscene playback that must match SDL PAL's
/// frame-to-frame pixel carry (skip blocks reuse the previous frame's pixels),
/// call [`decode_cram_frame_into`] with a persistent buffer instead.
pub fn decode_cram_frame_rgb565(chunk: &[u8], width: u32, height: u32) -> Option<Vec<u16>> {
    if width == 0 || height == 0 || !width.is_multiple_of(4) || !height.is_multiple_of(4) {
        return None;
    }
    let mut source = vec![0u16; width as usize * height as usize];
    decode_cram_frame_into(chunk, width, height, &mut source)?;
    Some(source)
}

/// Decode one CRAM chunk into an existing RGB555 framebuffer, matching SDL PAL's
/// `PAL_RenderAVIFrameToSurface`.
///
/// The destination buffer is **not** cleared first: SDL PAL creates its AVI
/// surface once and decodes every frame onto it without zeroing, so "skip"
/// blocks (and areas the stream does not cover) retain the previous frame's
/// pixels. Writing into a persistent buffer reproduces that behavior; clearing
/// it would render those areas as black, which is the "black random blocks"
/// discrepancy seen against SDL PAL. Returns `None` on a truncated stream,
/// leaving the buffer untouched.
pub fn decode_cram_frame_into(
    chunk: &[u8],
    width: u32,
    height: u32,
    source: &mut [u16],
) -> Option<()> {
    if width == 0 || height == 0 || !width.is_multiple_of(4) || !height.is_multiple_of(4) {
        return None;
    }
    let width = width as usize;
    let height = height as usize;
    if source.len() != width * height {
        return None;
    }
    let stride = width;
    let blocks_wide = width >> 2;
    let blocks_high = height >> 2;
    let row_dec = stride as i64 + 4;
    let mut stream = 0usize;
    let mut skip_blocks: usize = 0;
    let mut total_blocks = (blocks_wide * blocks_high) as i64;

    macro_rules! read_u16 {
        () => {{
            let b = *chunk.get(stream)?;
            let t = *chunk.get(stream + 1)?;
            stream += 2;
            u16::from_le_bytes([b, t])
        }};
    }
    macro_rules! need {
        ($n:expr) => {
            if stream + $n > chunk.len() {
                return None;
            }
        };
    }

    for block_y in (1..=blocks_high).rev() {
        let mut block_ptr = ((block_y * 4) - 1) * stride;
        for _ in 0..blocks_wide {
            if skip_blocks > 0 {
                block_ptr += 4;
                skip_blocks -= 1;
                total_blocks -= 1;
                continue;
            }
            let mut pixel_ptr = block_ptr as i64;

            need!(2);
            let byte_a = chunk[stream];
            let byte_b = chunk[stream + 1];
            stream += 2;

            if byte_a == 0 && byte_b == 0 && total_blocks == 0 {
                break;
            } else if (byte_b & 0xFC) == 0x84 {
                skip_blocks = (((byte_b - 0x84) as usize) << 8) + byte_a as usize - 1;
            } else if byte_b < 0x80 {
                let mut flags = ((byte_b as u16) << 8) | byte_a as u16;
                need!(4);
                let mut colors = [0u16; 8];
                colors[0] = read_u16!();
                colors[1] = read_u16!();
                if colors[0] & 0x8000 != 0 {
                    need!(12);
                    for color in colors[2..].iter_mut() {
                        *color = read_u16!();
                    }
                    for pixel_y in 0..4 {
                        for pixel_x in 0..4 {
                            let index = ((pixel_y & 0x2) << 1)
                                + (pixel_x & 0x2)
                                + (((flags & 0x1) ^ 1) as usize);
                            source[pixel_ptr as usize] = colors[index];
                            pixel_ptr += 1;
                            flags >>= 1;
                        }
                        pixel_ptr -= row_dec;
                    }
                } else {
                    for _ in 0..4 {
                        for _ in 0..4 {
                            source[pixel_ptr as usize] = colors[((flags & 0x1) ^ 1) as usize];
                            pixel_ptr += 1;
                            flags >>= 1;
                        }
                        pixel_ptr -= row_dec;
                    }
                }
            } else {
                let color = ((byte_b as u16) << 8) | byte_a as u16;
                for _ in 0..4 {
                    for _ in 0..4 {
                        source[pixel_ptr as usize] = color;
                        pixel_ptr += 1;
                    }
                    pixel_ptr -= row_dec;
                }
            }
            block_ptr += 4;
            total_blocks -= 1;
        }
    }

    Some(())
}

/// Convert one RGB555 framebuffer (source geometry) to 32-bit RGBA, nearest-
/// scaling to the 320x200 display framebuffer.
///
/// SDL PAL creates its AVI surface as a 15-bit RGB555 surface (masks
/// `R=0x7C00 G=0x3E0 B=0x1F`, `Rloss=Gloss=Bloss=3`), not RGB565. Rust-PAL's
/// framebuffer is RGBA, so each 5-bit channel is expanded to 8 bits (high bits
/// replicated). Using the wrong 5/6/5 split garbles the green channel and
/// produces the red/green speckle seen during cutscene playback.
pub fn rgb565_to_rgba(frame: &[u16], width: u32, height: u32) -> Option<Vec<u8>> {
    if width == 0 || height == 0 || frame.len() != (width as usize) * (height as usize) {
        return None;
    }
    let mut out = vec![0u8; AVI_OUT_WIDTH * AVI_OUT_HEIGHT * 4];
    for y in 0..AVI_OUT_HEIGHT {
        let sy = (y * height as usize) / AVI_OUT_HEIGHT;
        for x in 0..AVI_OUT_WIDTH {
            let sx = (x * width as usize) / AVI_OUT_WIDTH;
            let pixel = frame[sy * width as usize + sx];
            // RGB555: R=bits 10..14, G=bits 5..9, B=bits 0..4 (5 bits each).
            let r5 = (pixel >> 10) & 0x1f;
            let g5 = (pixel >> 5) & 0x1f;
            let b5 = pixel & 0x1f;
            let offset = (y * AVI_OUT_WIDTH + x) * 4;
            out[offset] = expand5(r5);
            out[offset + 1] = expand5(g5);
            out[offset + 2] = expand5(b5);
            out[offset + 3] = 255;
        }
    }
    Some(out)
}

/// 5-bit channel to 8-bit by replicating the high bits (31 -> 255).
fn expand5(value: u16) -> u8 {
    ((value << 3) | (value >> 2)) as u8
}

/// Decode one 8-bit mono PCM audio chunk into signed samples centered at 0.
///
/// SDL PAL feeds raw WAV bytes to SDL's converter; Rust-PAL keeps the same
/// 8-bit unsigned convention as `VocClip` (centered at 128) so the existing
/// audio pipeline can consume it unchanged.
pub fn decode_pcm8(chunk: &[u8]) -> Vec<u8> {
    chunk.to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a minimal valid RIFF/AVI with one CRAM video stream and one
    /// 8-bit mono audio stream, plus a two-chunk movi list.
    fn minimal_avi() -> Vec<u8> {
        let mut hdrl = Vec::new();
        // avih: microsec_per_frame = 66667 (15 fps), rest zero.
        let mut avih = vec![0u8; 56];
        avih[..4].copy_from_slice(&66667u32.to_le_bytes());
        hdrl.extend_from_slice(b"avih");
        hdrl.extend_from_slice(&(avih.len() as u32).to_le_bytes());
        hdrl.extend_from_slice(&avih);
        // strl: vids strh + strf (CRAM 288x180 16-bit).
        let mut strl = Vec::new();
        let mut strh = vec![0u8; 48];
        strh[..4].copy_from_slice(b"vids");
        strl.extend_from_slice(b"strh");
        strl.extend_from_slice(&(strh.len() as u32).to_le_bytes());
        strl.extend_from_slice(&strh);
        // BITMAPINFOHEADER: biSize=40, w=288, h=180, planes=1, bits=16, comp=CRAM.
        let mut strf = vec![0u8; 40];
        strf[..4].copy_from_slice(&40u32.to_le_bytes());
        strf[4..8].copy_from_slice(&288u32.to_le_bytes());
        strf[8..12].copy_from_slice(&180u32.to_le_bytes());
        strf[12..14].copy_from_slice(&1u16.to_le_bytes());
        strf[14..16].copy_from_slice(&16u16.to_le_bytes());
        strf[16..20].copy_from_slice(&CODEC_CRAM.to_le_bytes());
        strl.extend_from_slice(b"strf");
        strl.extend_from_slice(&(strf.len() as u32).to_le_bytes());
        strl.extend_from_slice(&strf);
        hdrl.extend_from_slice(b"LIST");
        hdrl.extend_from_slice(&((strl.len() + 4) as u32).to_le_bytes());
        hdrl.extend_from_slice(b"strl");
        hdrl.extend_from_slice(&strl);

        // 音频流：auds strh + PCM strf（8-bit 单声道 22050Hz）。
        let mut astrl = Vec::new();
        let mut astrh = vec![0u8; 48];
        astrh[..4].copy_from_slice(b"auds");
        astrl.extend_from_slice(b"strh");
        astrl.extend_from_slice(&(astrh.len() as u32).to_le_bytes());
        astrl.extend_from_slice(&astrh);
        // WAVEFORMATEX: tag=1(PCM) ch=1 rate=22050 avgBytes=22050 align=1 bits=8
        let mut astrf = vec![0u8; 18];
        astrf[..2].copy_from_slice(&1u16.to_le_bytes());
        astrf[2..4].copy_from_slice(&1u16.to_le_bytes());
        astrf[4..8].copy_from_slice(&22050u32.to_le_bytes());
        astrf[8..12].copy_from_slice(&22050u32.to_le_bytes());
        astrf[12..14].copy_from_slice(&1u16.to_le_bytes());
        astrf[14..16].copy_from_slice(&8u16.to_le_bytes());
        astrl.extend_from_slice(b"strf");
        astrl.extend_from_slice(&(astrf.len() as u32).to_le_bytes());
        astrl.extend_from_slice(&astrf);
        hdrl.extend_from_slice(b"LIST");
        hdrl.extend_from_slice(&((astrl.len() + 4) as u32).to_le_bytes());
        hdrl.extend_from_slice(b"strl");
        hdrl.extend_from_slice(&astrl);

        let mut hdrl_list = Vec::new();
        hdrl_list.extend_from_slice(b"LIST");
        hdrl_list.extend_from_slice(&((hdrl.len() + 4) as u32).to_le_bytes());
        hdrl_list.extend_from_slice(b"hdrl");
        hdrl_list.extend_from_slice(&hdrl);

        // movi: one 01wb audio chunk + one 00dc video chunk.
        let audio_data = vec![128u8; 64];
        let video_data = vec![0u8; 32];
        let mut movi = Vec::new();
        movi.extend_from_slice(b"01wb");
        movi.extend_from_slice(&(audio_data.len() as u32).to_le_bytes());
        movi.extend_from_slice(&audio_data);
        movi.extend_from_slice(b"00dc");
        movi.extend_from_slice(&(video_data.len() as u32).to_le_bytes());
        movi.extend_from_slice(&video_data);
        let mut movi_list = Vec::new();
        movi_list.extend_from_slice(b"LIST");
        movi_list.extend_from_slice(&((movi.len() + 4) as u32).to_le_bytes());
        movi_list.extend_from_slice(b"movi");
        movi_list.extend_from_slice(&movi);

        let mut body = Vec::new();
        body.extend_from_slice(&hdrl_list);
        body.extend_from_slice(&movi_list);
        let mut avi = Vec::new();
        avi.extend_from_slice(b"RIFF");
        avi.extend_from_slice(&((body.len() + 4) as u32).to_le_bytes());
        avi.extend_from_slice(b"AVI ");
        avi.extend_from_slice(&body);
        avi
    }

    #[test]
    fn parses_minimal_avi_geometry_and_chunks() {
        let mut avi = parse(&minimal_avi()).expect("minimal avi parses");
        assert_eq!(avi.video().width, 288);
        assert_eq!(avi.video().height, 180);
        assert_eq!(avi.microsec_per_frame(), 66667);
        let audio = avi.audio().expect("audio stream present");
        assert_eq!(audio.channels, 1);
        assert_eq!(audio.sample_rate, 22050);
        assert_eq!(audio.bits_per_sample, 8);
        // Two movi chunks collected in order.
        let first = avi.next_chunk().expect("first chunk");
        assert_eq!(first.0, *b"01wb");
        let second = avi.next_chunk().expect("second chunk");
        assert_eq!(second.0, *b"00dc");
        assert!(avi.next_chunk().is_none());
    }

    /// Build a minimal AVI whose movi nests media chunks inside LIST('rec')
    /// containers, mirroring Win95/98 SDL PAL packages.
    fn nested_rec_avi() -> Vec<u8> {
        let mut hdrl = Vec::new();
        let mut avih = vec![0u8; 56];
        avih[..4].copy_from_slice(&66667u32.to_le_bytes());
        hdrl.extend_from_slice(b"avih");
        hdrl.extend_from_slice(&(avih.len() as u32).to_le_bytes());
        hdrl.extend_from_slice(&avih);
        let mut strl = Vec::new();
        let mut strh = vec![0u8; 48];
        strh[..4].copy_from_slice(b"vids");
        strl.extend_from_slice(b"strh");
        strl.extend_from_slice(&(strh.len() as u32).to_le_bytes());
        strl.extend_from_slice(&strh);
        let mut strf = vec![0u8; 40];
        strf[..4].copy_from_slice(&40u32.to_le_bytes());
        strf[4..8].copy_from_slice(&288u32.to_le_bytes());
        strf[8..12].copy_from_slice(&180u32.to_le_bytes());
        strf[12..14].copy_from_slice(&1u16.to_le_bytes());
        strf[14..16].copy_from_slice(&16u16.to_le_bytes());
        strf[16..20].copy_from_slice(&CODEC_CRAM.to_le_bytes());
        strl.extend_from_slice(b"strf");
        strl.extend_from_slice(&(strf.len() as u32).to_le_bytes());
        strl.extend_from_slice(&strf);
        hdrl.extend_from_slice(b"LIST");
        hdrl.extend_from_slice(&((strl.len() + 4) as u32).to_le_bytes());
        hdrl.extend_from_slice(b"strl");
        hdrl.extend_from_slice(&strl);
        let mut hdrl_list = Vec::new();
        hdrl_list.extend_from_slice(b"LIST");
        hdrl_list.extend_from_slice(&((hdrl.len() + 4) as u32).to_le_bytes());
        hdrl_list.extend_from_slice(b"hdrl");
        hdrl_list.extend_from_slice(&hdrl);

        // movi wraps each media pair in a LIST('rec') container.
        let audio_data = vec![128u8; 16];
        let video_data = vec![0u8; 8];
        let mut rec = Vec::new();
        rec.extend_from_slice(b"01wb");
        rec.extend_from_slice(&(audio_data.len() as u32).to_le_bytes());
        rec.extend_from_slice(&audio_data);
        rec.extend_from_slice(b"00dc");
        rec.extend_from_slice(&(video_data.len() as u32).to_le_bytes());
        rec.extend_from_slice(&video_data);
        let mut rec_list = Vec::new();
        rec_list.extend_from_slice(b"LIST");
        rec_list.extend_from_slice(&((rec.len() + 4) as u32).to_le_bytes());
        rec_list.extend_from_slice(b"rec ");
        rec_list.extend_from_slice(&rec);

        let mut movi = Vec::new();
        movi.extend_from_slice(&rec_list);
        let mut movi_list = Vec::new();
        movi_list.extend_from_slice(b"LIST");
        movi_list.extend_from_slice(&((movi.len() + 4) as u32).to_le_bytes());
        movi_list.extend_from_slice(b"movi");
        movi_list.extend_from_slice(&movi);

        let mut body = Vec::new();
        body.extend_from_slice(&hdrl_list);
        body.extend_from_slice(&movi_list);
        let mut avi = Vec::new();
        avi.extend_from_slice(b"RIFF");
        avi.extend_from_slice(&((body.len() + 4) as u32).to_le_bytes());
        avi.extend_from_slice(b"AVI ");
        avi.extend_from_slice(&body);
        avi
    }

    #[test]
    fn collects_chunks_nested_in_rec_lists() {
        // Win95/98 AVI nests media inside LIST('rec'); the parser must recurse
        // and still collect both chunks in file order.
        let mut avi = parse(&nested_rec_avi()).expect("nested avi parses");
        assert_eq!(avi.video().width, 288);
        let first = avi.next_chunk().expect("first chunk");
        assert_eq!(first.0, *b"01wb");
        let second = avi.next_chunk().expect("second chunk");
        assert_eq!(second.0, *b"00dc");
        assert!(avi.next_chunk().is_none());
    }

    #[test]
    fn rejects_non_riff_and_non_avi() {
        assert!(parse(b"RIFF....WAVE....").is_none());
        assert!(parse(b"RIFF....AVI ....").is_none());
        assert!(parse(&[]).is_none());
    }

    #[test]
    fn cram_solid_block_fills_frame() {
        // Solid block: byte_b >= 0x80 and (byte_b & 0xFC) != 0x84; color is
        // (byte_b << 8) | byte_a. Use color 0x9234 (byte_a=0x34, byte_b=0x92).
        // 288x180 = 72*45 = 3240 blocks; fill all with the same solid color.
        let mut chunk = Vec::new();
        for _ in 0..3240 {
            chunk.extend_from_slice(&[0x34, 0x92]); // solid color 0x9234
        }
        let frame = decode_cram_frame_rgb565(&chunk, 288, 180).expect("cram decodes");
        assert_eq!(frame.len(), 288 * 180);
        // Every pixel is the solid color 0x9234.
        assert!(frame.iter().all(|&pixel| pixel == 0x9234));
    }

    #[test]
    fn rejects_truncated_cram_stream() {
        // A 2-color block (byte_b < 0x80) promises 4+ bytes of color data but
        // none is provided, so decoding must fail.
        let chunk = [0x00, 0x10]; // flags=0x1000, byte_b=0x10 < 0x80 -> 2-color
        assert!(decode_cram_frame_rgb565(&chunk, 288, 180).is_none());
    }

    #[test]
    fn rgb565_to_rgba_expands_channels() {
        // SDL PAL's AVI surface is RGB555 (R=0x7C00 G=0x3E0 B=0x1F), so pure
        // red is r5=31 (0x7C00), not RGB565's 0xF800. Each 5-bit channel
        // expands to 255 by high-bit replication.
        let frame = vec![0x7C00u16; 4];
        let rgba = rgb565_to_rgba(&frame, 2, 2).expect("converts");
        assert_eq!(rgba.len(), AVI_OUT_WIDTH * AVI_OUT_HEIGHT * 4);
        assert_eq!(&rgba[0..4], &[255, 0, 0, 255]);
        // Pure green: g5=31 (0x03E0).
        let frame = vec![0x03E0u16; 4];
        let rgba = rgb565_to_rgba(&frame, 2, 2).expect("converts");
        assert_eq!(&rgba[0..4], &[0, 255, 0, 255]);
        // Pure blue: b5=31 (0x001F).
        let frame = vec![0x001Fu16; 4];
        let rgba = rgb565_to_rgba(&frame, 2, 2).expect("converts");
        assert_eq!(&rgba[0..4], &[0, 0, 255, 255]);
    }

    #[test]
    fn rgb565_to_rgba_rejects_size_mismatch() {
        let frame = vec![0u16; 3];
        assert!(rgb565_to_rgba(&frame, 2, 2).is_none());
    }

    #[test]
    fn pcm8_passthrough() {
        assert_eq!(decode_pcm8(&[1, 128, 255]), vec![1, 128, 255]);
    }

    /// Regression: SDL PAL decodes every frame onto one persistent surface
    /// without clearing, so "skip" blocks retain the previous frame's pixels.
    /// `decode_cram_frame_into` must write into an existing buffer and leave
    /// uncovered/skip areas untouched (not zero them), matching that carry.
    #[test]
    fn cram_decode_into_preserves_prior_pixels_in_skip_blocks() {
        // Frame 1: a full solid block fills the whole 4x4 tile with color
        // 0x9234 (byte_a=0x34, byte_b=0x92).
        let mut chunk1 = Vec::new();
        for _ in 0..3240 {
            chunk1.extend_from_slice(&[0x34, 0x92]);
        }
        // Frame 2: a skip command (byte_b & 0xFC == 0x84) for all blocks, so
        // the stream carries no pixel data and the surface must keep frame 1.
        // skip_blocks = ((0x84 - 0x84) << 8) + byte_a - 1 = byte_a - 1; use
        // byte_a = 0xFF to skip up to 254 blocks, repeated to cover 3240.
        let mut chunk2 = Vec::new();
        // Each skip command consumes 2 stream bytes and skips (byte_a - 1)
        // further blocks; the first block itself is also skipped by the loop.
        // Emit enough skip commands to cover the whole frame.
        loop {
            if chunk2.len() >= 2 * 3240 {
                break;
            }
            chunk2.extend_from_slice(&[0xFF, 0x84]); // skip 254 more blocks
        }
        let mut surface = vec![0u16; 288 * 180];
        decode_cram_frame_into(&chunk1, 288, 180, &mut surface).expect("frame1 decodes");
        assert!(surface.iter().all(|&p| p == 0x9234));
        // Decode frame 2 onto the SAME buffer: skip blocks must keep frame 1's
        // pixels, not zero them.
        decode_cram_frame_into(&chunk2, 288, 180, &mut surface).expect("frame2 decodes");
        assert!(
            surface.iter().all(|&p| p == 0x9234),
            "skip blocks must retain prior-frame pixels (SDL PAL carry)"
        );
    }
}
