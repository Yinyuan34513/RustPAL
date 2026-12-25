use std::path::{Path, PathBuf};

use pal_assets::battle::{BattleData, BattleEffects, BattleSpriteArchive};
use pal_assets::bitmap::Bitmap;
use pal_assets::fbp::FbpArchive;
use pal_assets::magic::Magics;
use pal_assets::midi::MidiSong;
use pal_assets::mkf::MkfArchive;
use pal_assets::objects::GlobalObjects;
use pal_assets::palette::{Palette, PaletteSet};
use pal_assets::player_roles::PlayerRoles;
use pal_assets::rle::RleBitmap;
use pal_assets::rng::RngArchive;
use pal_assets::scene::SceneData;
use pal_assets::script::ScriptTable;
use pal_assets::sprite::{sprite_from_yj1_chunk, Sprite};
use pal_assets::store::Stores;
use pal_assets::text::{BitmapFont, CodePage, ItemDescriptions, TextLibrary};
use pal_assets::voc::VocClip;
use pal_assets::yj2;
use pal_core::map::Map;
use pal_core::role::RoleSprites;
use pal_core::scene::SceneObject;
use pal_desktop::window::LoadedScene;

/// Resolve a data file name case-insensitively.
///
/// DOS releases ship upper-case names (`PAT.MKF`); Win95/98 SDL PAL packages
/// ship lower-case (`pat.mkf`). The exact name wins, then any directory entry
/// matching ignoring ASCII case. Returns `None` when no candidate exists.
pub(super) fn resolve_data_file(data_dir: &Path, name: &str) -> Option<PathBuf> {
    let exact = data_dir.join(name);
    if exact.is_file() {
        return Some(exact);
    }
    let lower_name = name.to_ascii_lowercase();
    let entries = std::fs::read_dir(data_dir).ok()?;
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let Some(file_name) = file_name.to_str() else {
            continue;
        };
        if file_name.eq_ignore_ascii_case(&lower_name) && entry.path().is_file() {
            return Some(entry.path());
        }
    }
    None
}

/// Resolve a data directory name case-insensitively.
///
/// Mirror of `resolve_data_file` for directories (e.g. `musics/`); the exact
/// name wins, then any entry matching ignoring ASCII case. Returns `None`
/// when no directory candidate exists.
pub(super) fn resolve_data_dir(data_dir: &Path, name: &str) -> Option<PathBuf> {
    let exact = data_dir.join(name);
    if exact.is_dir() {
        return Some(exact);
    }
    let lower_name = name.to_ascii_lowercase();
    let entries = std::fs::read_dir(data_dir).ok()?;
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let Some(file_name) = file_name.to_str() else {
            continue;
        };
        if file_name.eq_ignore_ascii_case(&lower_name) && entry.path().is_dir() {
            return Some(entry.path());
        }
    }
    None
}

/// Read a data file, trying the exact name first then any case-insensitive match.
pub(super) fn read_data_file(data_dir: &Path, name: &str) -> Option<Vec<u8>> {
    std::fs::read(resolve_data_file(data_dir, name)?).ok()
}

/// Whether a data file exists under any ASCII-case spelling.
pub(super) fn data_file_exists(data_dir: &Path, name: &str) -> bool {
    resolve_data_file(data_dir, name).is_some()
}

/// Detect the text code page from `WORD.DAT` content.
///
/// DOS releases store Traditional Chinese as Big5; Win95/98 releases store
/// Simplified Chinese as GB2312. The two encodings overlap in valid byte
/// ranges, so the decision is statistical: decode with each codec and pick
/// the one producing fewer replacement characters. Returns `None` when the
/// data is empty or equally ambiguous.
fn detect_code_page(word_data: &[u8]) -> Option<CodePage> {
    if word_data.is_empty() {
        return None;
    }
    // Big5 and GBK share valid byte ranges, so a plain decode rarely errors.
    // Count decoded characters instead: Big5 decodes far more CJK-ext glyphs
    // than the actual GB2312 text contains, producing mostly invalid code
    // points; GB2312 text decodes cleanly under GBK. Whichever codec yields
    // fewer out-of-range characters wins (SDLPAL's PAL_DetectCodePageForString
    // uses the same statistical approach).
    let big5_invalid = count_invalid_codepoints(&encoding_rs::BIG5.decode(word_data).0);
    let gbk_invalid = count_invalid_codepoints(&encoding_rs::GBK.decode(word_data).0);
    match (big5_invalid, gbk_invalid) {
        (b, g) if b < g => Some(CodePage::Big5),
        (b, g) if g < b => Some(CodePage::Gb2312),
        // Equally invalid or valid: default to Big5 (the historical DOS path).
        _ => Some(CodePage::Big5),
    }
}

/// Count characters that fall outside the CJK ranges a bitmap font covers.
///
/// Used to statistically separate Big5 from GB2312 text: the wrong codec
/// produces many characters in ranges the font (and the game text) never use.
fn count_invalid_codepoints(decoded: &str) -> usize {
    decoded
        .chars()
        .filter(|c| {
            let cp = *c as u32;
            // Valid PAL text ranges: CJK Unified Ideographs, CJK symbols,
            // fullwidth forms, and basic ASCII. Everything else is suspicious.
            !(0x0020..=0x007e).contains(&cp)
                && !(0x3000..=0x301e).contains(&cp)
                && !(0x4e00..=0x9fff).contains(&cp)
                && !(0xff01..=0xff5e).contains(&cp)
                && !(0xa1..=0xa9).contains(&cp) // C2 control/symbol range
                && !(0x2018..=0x201d).contains(&cp) // quotes/dashes
                && !(0x2014..=0x2015).contains(&cp)
                && !(0x00b7..=0x00b7).contains(&cp) // middle dot
                && !(0x00d7..=0x00d7).contains(&cp) // multiplication sign
                && !(0x00e0..=0x00ff).contains(&cp) // Latin-1 supplement
        })
        .count()
}

pub(super) fn load_palettes(data_dir: &Path) -> Option<Vec<PaletteSet>> {
    let data = read_data_file(data_dir, "PAT.MKF")?;
    let archive = MkfArchive::new(&data)?;
    (0..archive.chunk_count())
        .map(|index| PaletteSet::from_bytes(archive.read_chunk(index)?))
        .collect()
}

pub(super) fn load_fbp_archive(data_dir: &Path) -> Option<FbpArchive> {
    FbpArchive::new(&read_data_file(data_dir, "FBP.MKF")?)
}

pub(super) fn load_rng_archive(data_dir: &Path) -> Option<RngArchive> {
    RngArchive::new(&read_data_file(data_dir, "RNG.MKF")?)
}

pub(super) fn load_map(data_dir: &Path, map_num: usize) -> Option<Map> {
    let map_mkf = read_data_file(data_dir, "MAP.MKF")?;
    let gop_mkf = read_data_file(data_dir, "GOP.MKF")?;
    Map::load(map_num, &map_mkf, &gop_mkf)
}

pub(super) fn load_scene_data(data_dir: &Path) -> Option<SceneData> {
    let data = read_data_file(data_dir, "SSS.MKF")?;
    SceneData::parse(&data)
}

pub(super) fn load_text_resources(data_dir: &Path) -> Option<(TextLibrary, BitmapFont)> {
    let sss_data = read_data_file(data_dir, "SSS.MKF")?;
    let sss = MkfArchive::new(&sss_data)?;
    let word_data = read_data_file(data_dir, "WORD.DAT")?;
    let message_data = read_data_file(data_dir, "M.MSG")?;
    let text = TextLibrary::parse(&word_data, &message_data, sss.read_chunk(3)?)?;
    let detected = detect_code_page(&word_data).unwrap_or_default();

    // Prefer the original WOR16 Big5 font when present (DOS releases). Win95/98
    // packages omit it, so fall back to the built-in GB2312 font.
    if let (Some(code_table), Some(font_data)) = (
        read_data_file(data_dir, "WOR16.ASC"),
        read_data_file(data_dir, "WOR16.FON"),
    ) {
        if let Some(font) = BitmapFont::parse(&code_table, &font_data) {
            if detected == CodePage::Gb2312 {
                eprintln!("warning: WORD.DAT looks like GB2312 but only a Big5 font is present");
            }
            return Some((text, font));
        }
    }
    if detected == CodePage::Big5 {
        eprintln!("warning: WORD.DAT looks like Big5 but no WOR16 font is present; using GB2312");
    }
    Some((text, BitmapFont::from_gb2312()))
}

pub(super) fn load_item_descriptions(data_dir: &Path) -> Option<ItemDescriptions> {
    ItemDescriptions::parse(&read_data_file(data_dir, "desc.dat")?)
}

pub(super) fn load_script_table(data_dir: &Path) -> Option<ScriptTable> {
    let data = read_data_file(data_dir, "SSS.MKF")?;
    let archive = MkfArchive::new(&data)?;
    ScriptTable::parse(archive.read_chunk(4)?)
}

pub(super) fn load_sound_effects(data_dir: &Path) -> Option<Vec<u8>> {
    // DOS releases name the sound archive VOC.MKF; Win95/98 SDL PAL packages
    // name it sounds.mkf. Both hold the same VOC clip format, so try both.
    read_data_file(data_dir, "VOC.MKF").or_else(|| read_data_file(data_dir, "SOUNDS.MKF"))
}

pub(super) fn load_rix_music(data_dir: &Path) -> Option<Vec<u8>> {
    read_data_file(data_dir, "MUS.MKF")
}

pub(super) fn load_midi_music(data_dir: &Path) -> Option<Vec<u8>> {
    read_data_file(data_dir, "MIDI.MKF")
}

/// Collect scattered Win95/98 MIDI files (`musics/001.mid` .. `musics/NNN.mid`)
/// into a synthetic MKF archive.
///
/// SDL PAL loads Win95/98 music from `musics/%.3d.mid` first and falls back to
/// `midi.mkf`; Rust-PAL's audio backend consumes MKF chunks, so the scattered
/// files are packed here in 1-based ID order to reuse the existing playback
/// path. Returns `None` when the directory is missing or contains no valid
/// numbered files.
pub(super) fn load_scattered_midi(data_dir: &Path) -> Option<Vec<u8>> {
    // `MUSICS` is a directory, not a file, so resolve it with a directory-aware
    // case-insensitive lookup (resolve_data_file only matches files).
    let musics_dir = resolve_data_dir(data_dir, "MUSICS")?;
    let mut files: Vec<(u16, Vec<u8>)> = std::fs::read_dir(&musics_dir)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let name = entry.file_name().to_str()?.to_owned();
            let stem = name.strip_suffix(".mid")?;
            let id = stem.parse::<u16>().ok()?;
            if id == 0 || !(1..=999).contains(&id) {
                return None;
            }
            let bytes = std::fs::read(&path).ok()?;
            if bytes.starts_with(b"MThd") {
                Some((id, bytes))
            } else {
                None
            }
        })
        .collect();
    if files.is_empty() {
        return None;
    }
    files.sort_by_key(|(id, _)| *id);

    // Build a synthetic MKF mirroring MIDI.MKF's 1-based layout: chunk `id`
    // holds song `id`, so `read_chunk(music_id)` works unchanged. Chunk 0 is
    // an empty end-marker (SDL PAL never plays music 0); missing IDs become
    // empty chunks so the ID-to-chunk mapping stays dense.
    //
    // Layout (verified against MkfArchive): to address chunks 0..=max_id we
    // need chunk_count = max_id + 1, so table_size = (max_id + 2) * 4 and the
    // offset table holds exactly chunk_count + 1 = max_id + 2 entries:
    //   offsets[0] = table_size            (validator anchor, chunk 0 start)
    //   offsets[1] = table_size             (chunk 0 is empty: [ts, ts))
    //   offsets[1 + id] = end of chunk id   (cursor advances by song length)
    let max_id = files.last()?.0 as usize;
    let by_id: std::collections::BTreeMap<u16, &Vec<u8>> =
        files.iter().map(|(id, bytes)| (*id, bytes)).collect();
    let table_size = (max_id + 2) * 4;
    let mut offsets: Vec<u32> = Vec::with_capacity(max_id + 2);
    offsets.push(table_size as u32); // offsets[0]: validator anchor
    let mut cursor = table_size as u32;
    offsets.push(cursor); // offsets[1]: chunk 0 start == end (empty)
    for id in 1..=(max_id as u16) {
        if let Some(bytes) = by_id.get(&id) {
            cursor += bytes.len() as u32;
        }
        offsets.push(cursor); // end of chunk `id`
    }

    let mut data: Vec<u8> = Vec::new();
    for id in 1..=(max_id as u16) {
        if let Some(bytes) = by_id.get(&id) {
            data.extend_from_slice(bytes);
        }
    }
    let mut mkf = Vec::with_capacity(offsets.len() * 4 + data.len());
    for offset in offsets {
        mkf.extend_from_slice(&offset.to_le_bytes());
    }
    mkf.extend_from_slice(&data);
    Some(mkf)
}

pub(super) fn load_sound_font(path: &Path) -> Option<Vec<u8>> {
    std::fs::read(path).ok()
}

pub(super) fn load_role_sprites(data_dir: &Path) -> Option<RoleSprites> {
    let data = read_data_file(data_dir, "MGO.MKF")?;
    RoleSprites::load(&data)
}

pub(super) fn load_enemy_battle_sprites(data_dir: &Path) -> Option<BattleSpriteArchive> {
    BattleSpriteArchive::load(&read_data_file(data_dir, "ABC.MKF")?)
}

pub(super) fn load_player_battle_sprites(data_dir: &Path) -> Option<BattleSpriteArchive> {
    BattleSpriteArchive::load(&read_data_file(data_dir, "F.MKF")?)
}

pub(super) fn load_magic_effect_sprites(data_dir: &Path) -> Option<BattleSpriteArchive> {
    BattleSpriteArchive::load(&read_data_file(data_dir, "FIRE.MKF")?)
}

pub(super) fn load_battle_effects(data_dir: &Path) -> Option<BattleEffects> {
    BattleEffects::load(&read_data_file(data_dir, "DATA.MKF")?)
}

pub(super) fn load_dialog_faces(data_dir: &Path) -> Option<Vec<Option<RleBitmap>>> {
    let data = read_data_file(data_dir, "RGM.MKF")?;
    let archive = MkfArchive::new(&data)?;
    Some(
        (0..archive.chunk_count())
            .map(|index| RleBitmap::decode(archive.read_chunk(index)?))
            .collect(),
    )
}

pub(super) fn load_dialog_icons(data_dir: &Path) -> Option<Vec<RleBitmap>> {
    let data = read_data_file(data_dir, "DATA.MKF")?;
    let archive = MkfArchive::new(&data)?;
    let chunk = archive.read_chunk(12)?;
    let sprite = Sprite::from_gop_chunk(chunk).or_else(|| sprite_from_yj1_chunk(chunk))?;
    let frames = sprite.decode_frames()?;
    (frames.len() >= 3).then_some(frames)
}

pub(super) fn load_ui_sprites(data_dir: &Path) -> Option<Vec<RleBitmap>> {
    let data = read_data_file(data_dir, "DATA.MKF")?;
    let archive = MkfArchive::new(&data)?;
    let chunk = archive.read_chunk(9)?;
    let sprite = Sprite::from_gop_chunk(chunk).or_else(|| sprite_from_yj1_chunk(chunk))?;
    let frames = sprite.decode_frames()?;
    (frames.len() > 70).then_some(frames)
}

pub(super) fn load_item_sprites(data_dir: &Path) -> Option<Vec<Option<RleBitmap>>> {
    let data = read_data_file(data_dir, "BALL.MKF")?;
    let archive = MkfArchive::new(&data)?;
    Some(
        (0..archive.chunk_count())
            .map(|index| {
                let chunk = archive.read_chunk(index)?;
                RleBitmap::decode(chunk)
                    .or_else(|| RleBitmap::decode(&yj2::decompress_chunk(chunk)?))
            })
            .collect(),
    )
}

pub(super) fn load_fbp_background(
    data_dir: &Path,
    palette: &Palette,
    index: usize,
) -> Option<Bitmap> {
    let data = read_data_file(data_dir, "FBP.MKF")?;
    let archive = MkfArchive::new(&data)?;
    let chunk = archive.read_chunk(index)?;
    let pixels = if chunk.len() == 320 * 200 {
        chunk.to_vec()
    } else {
        yj2::decompress_chunk(chunk)?
    };
    (pixels.len() == 320 * 200).then(|| Bitmap::from_indexed(pixels, 320, 200, palette))
}

pub(super) fn load_battle_backgrounds(
    data_dir: &Path,
    palette: &Palette,
) -> Option<Vec<Option<Bitmap>>> {
    let data = read_data_file(data_dir, "FBP.MKF")?;
    let archive = MkfArchive::new(&data)?;
    Some(
        (0..archive.chunk_count())
            .map(|index| {
                let chunk = archive.read_chunk(index)?;
                let pixels = if chunk.len() == 320 * 200 {
                    Some(chunk.to_vec())
                } else {
                    yj2::decompress_chunk(chunk)
                }?;
                (pixels.len() == 320 * 200).then(|| Bitmap::from_indexed(pixels, 320, 200, palette))
            })
            .collect(),
    )
}

pub(super) fn load_runtime_scene(
    data_dir: &Path,
    scene_data: &SceneData,
    number: u16,
    sprites: &RoleSprites,
) -> Option<LoadedScene> {
    load_runtime_scene_with_map(data_dir, scene_data, number, None, sprites)
}

pub(super) fn load_runtime_scene_with_map(
    data_dir: &Path,
    scene_data: &SceneData,
    number: u16,
    map_override: Option<u16>,
    sprites: &RoleSprites,
) -> Option<LoadedScene> {
    let scene = scene_data.scene(usize::from(number))?;
    Some(LoadedScene {
        number,
        map: load_map(
            data_dir,
            usize::from(map_override.unwrap_or(scene.scene.map_num)),
        )?,
        objects: create_scene_objects(&scene, sprites)?,
        enter_script: scene.scene.script_on_enter,
        teleport_script: scene.scene.script_on_teleport,
    })
}

pub(super) fn load_player_roles(data_dir: &Path) -> Option<PlayerRoles> {
    let data = read_data_file(data_dir, "DATA.MKF")?;
    let archive = MkfArchive::new(&data)?;
    PlayerRoles::parse(archive.read_chunk(3)?)
}

pub(super) fn load_battle_data(data_dir: &Path) -> Option<BattleData> {
    BattleData::parse(&read_data_file(data_dir, "DATA.MKF")?)
}

pub(super) fn load_magics(data_dir: &Path) -> Option<Magics> {
    let data = read_data_file(data_dir, "DATA.MKF")?;
    let archive = MkfArchive::new(&data)?;
    Magics::parse(archive.read_chunk(4)?)
}

pub(super) fn load_stores(data_dir: &Path) -> Option<Stores> {
    let data = read_data_file(data_dir, "DATA.MKF")?;
    let archive = MkfArchive::new(&data)?;
    Stores::parse(archive.read_chunk(0)?)
}

pub(super) fn load_global_objects(data_dir: &Path) -> Option<GlobalObjects> {
    let data = read_data_file(data_dir, "SSS.MKF")?;
    let archive = MkfArchive::new(&data)?;
    GlobalObjects::parse_auto(archive.read_chunk(2)?)
}

pub(super) fn validate_music(data: &[u8]) -> Option<usize> {
    let archive = MkfArchive::new(data)?;
    let mut count = 0;
    for index in 0..archive.chunk_count() {
        let chunk = archive.read_chunk(index)?;
        if chunk.is_empty() {
            continue;
        }
        MidiSong::parse(chunk)?;
        count += 1;
    }
    Some(count)
}

pub(super) fn validate_sound_effects(data: &[u8]) -> Option<usize> {
    let archive = MkfArchive::new(data)?;
    let mut count = 0;
    for index in 0..archive.chunk_count() {
        let chunk = archive.read_chunk(index)?;
        if chunk.is_empty() {
            continue;
        }
        VocClip::parse(chunk)?;
        count += 1;
    }
    Some(count)
}

pub(super) fn create_scene_objects(
    scene: &pal_assets::scene::SceneView<'_>,
    sprites: &RoleSprites,
) -> Option<Vec<SceneObject>> {
    let first_id = scene.scene.event_object_index.checked_add(1)?;
    scene
        .event_objects
        .iter()
        .enumerate()
        .map(|(index, event)| {
            let id = first_id.checked_add(u16::try_from(index).ok()?)?;
            let frame_count = if event.sprite_num == 0 {
                0
            } else {
                sprites.character_frame_count(event.sprite_num as usize)?
            };
            SceneObject::from_asset(id, event, frame_count)
        })
        .collect()
}

pub(super) fn create_global_scene_objects(
    scene_data: &SceneData,
    sprites: &RoleSprites,
) -> Option<Vec<SceneObject>> {
    scene_data
        .event_objects()
        .iter()
        .enumerate()
        .map(|(index, event)| {
            let id = u16::try_from(index).ok()?.checked_add(1)?;
            let frame_count = if event.sprite_num == 0 {
                0
            } else {
                sprites.character_frame_count(event.sprite_num as usize)?
            };
            SceneObject::from_asset(id, event, frame_count)
        })
        .collect()
}
