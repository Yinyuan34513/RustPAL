use std::time::{SystemTime, UNIX_EPOCH};

use pal_assets::avi::{self, AviFile};
use pal_assets::fbp::{FbpArchive, FBP_HEIGHT, FBP_PIXELS, FBP_WIDTH};
use pal_assets::palette::{Palette, PaletteSet};
use pal_assets::rle::RleBitmap;
use pal_assets::rng::{RngArchive, RNG_FRAME_PIXELS};
use pal_core::game::GameInput;
use pal_core::role::RoleSprites;

use crate::renderer::Renderer;

const TRADEMARK_ANIMATION: usize = 6;
const TRADEMARK_PALETTE: usize = 3;
const TRADEMARK_FRAME_MS: u32 = 40;
const TRADEMARK_HOLD_MS: u32 = 1_000;
const SPLASH_UP_PICTURE: usize = 38;
const SPLASH_DOWN_PICTURE: usize = 39;
const SPLASH_TITLE_SPRITE: usize = 71;
const SPLASH_CRANE_SPRITE: usize = 73;
const SPLASH_PALETTE: usize = 1;
const SPLASH_FRAME_MS: u32 = 85;
const SPLASH_PALETTE_FADE_MS: u32 = 15_000;
const SCREEN_FADE_MS: u32 = 600;
/// Frames a cutscene ignores skip input after starting. The menu confirm key
/// that starts a new game is still held when the cutscene queues, so without
/// this the first tick would skip the whole cutscene (SDL PAL runs its AVI
/// loop in a fresh input context after the menu exits). ~0.5s at 15 fps.
const SKIP_LOCK_FRAMES: usize = 8;
const SPLASH_SKIP_STEP_MS: u32 = 8;
const SPLASH_SKIP_VIRTUAL_MS: u32 = 250;
const SPLASH_SKIP_HOLD_MS: u32 = 500;
const CRANE_COUNT: usize = 9;
const CRANE_ANIMATION_FRAMES: usize = 8;

pub(super) const TITLE_MUSIC: u16 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OpeningAnimationAction {
    None,
    PlayTitleMusic,
    StopTitleMusic,
    /// Win95/98 `1.avi` trademark cutscene should start (caller plays its audio).
    PlayAvi,
    /// Win95/98 `2.avi` splash cutscene should start (caller plays its audio).
    PlayAviSplash,
    Finished,
}

/// Win95/98 CRAM cutscene playback state.
///
/// Cutscenes replace the corresponding DOS screens when present (SDLPAL
/// `PAL_TrademarkScreen` tries `1.avi`, `PAL_SplashScreen` tries `2.avi`);
/// frames are decoded lazily per frame to RGB565 -> RGBA truecolor written
/// straight to the framebuffer, matching SDL PAL's 16-bit surface depth swap.
/// Lazy decoding keeps startup fast and memory bounded (5.avi alone holds
/// ~4600 frames). The `01wb` PCM audio blocks are collected at construction
/// and handed to the caller for playback.
pub(crate) struct AviPlayer {
    avi: AviFile,
    /// CRAM chunk offsets for 00dc video frames, in movi order.
    video_chunks: Vec<Vec<u8>>,
    /// Raw 8-bit mono PCM audio blocks (01wb chunks) in movi order.
    audio_blocks: Vec<Vec<u8>>,
    /// Audio stream descriptor from the AVI header, when present.
    audio: Option<pal_assets::avi::AviAudioInfo>,
    /// Frame display interval in milliseconds (from `avih`, 0 -> 66 ms).
    frame_ms: u32,
    accumulator_ms: u32,
    frame_index: usize,
    /// Persistent RGB555 surface (source geometry), decoded onto in place.
    ///
    /// SDL PAL creates its AVI surface once and decodes every frame onto it
    /// without clearing, so "skip" blocks and uncovered areas retain the
    /// previous frame's pixels. Keeping one buffer reproduces that carry;
    /// a fresh buffer per frame would render those areas as black.
    surface: Vec<u16>,
    /// Current frame converted to 320x200 RGBA (decoded lazily).
    current_rgba: Vec<u8>,
    /// Set when the player skips to the end (menu/search key or queue drain).
    skipped: bool,
    /// Frames remaining during which skip input is ignored.
    ///
    /// The menu's confirm key that starts a new game is still held when the
    /// cutscene queues; without this lock the first `advance_avi_queue` tick
    /// would see `confirm` and skip the whole cutscene instantly (SDL PAL runs
    /// its AVI loop in a fresh input context after the menu exits, so it never
    /// sees the triggering keypress). A short grace period lets the cutscene
    /// begin before skip is honored.
    skip_lock_frames: usize,
}

impl AviPlayer {
    fn new(avi: AviFile) -> Option<Self> {
        let audio = avi.audio();
        let mut player = Self {
            avi,
            video_chunks: Vec::new(),
            audio_blocks: Vec::new(),
            audio,
            frame_ms: 66,
            accumulator_ms: 0,
            frame_index: 0,
            surface: Vec::new(),
            current_rgba: Vec::new(),
            skipped: false,
            skip_lock_frames: SKIP_LOCK_FRAMES,
        };
        while let Some((tag, chunk)) = player.avi.next_chunk() {
            if tag == *b"00dc" && !chunk.is_empty() {
                player.video_chunks.push(chunk.to_vec());
            } else if tag == *b"01wb" {
                player.audio_blocks.push(chunk.to_vec());
            }
        }
        if player.video_chunks.is_empty() {
            return None;
        }
        let microsec = player.avi.microsec_per_frame();
        if microsec > 0 {
            player.frame_ms = microsec.div_ceil(1000).max(1);
        }
        let video = player.avi.video();
        player.surface = vec![0u16; video.width as usize * video.height as usize];
        player.decode_frame(0)?;
        Some(player)
    }

    /// Decode one CRAM chunk into the persistent surface, then convert it to a
    /// 320x200 RGBA framebuffer. Decoding in place (without clearing) matches
    /// SDL PAL's frame-to-frame pixel carry for skip/uncovered blocks.
    fn decode_frame(&mut self, index: usize) -> Option<()> {
        let video = self.avi.video();
        let chunk = self.video_chunks.get(index)?;
        avi::decode_cram_frame_into(chunk, video.width, video.height, &mut self.surface)?;
        self.current_rgba = avi::rgb565_to_rgba(&self.surface, video.width, video.height)?;
        Some(())
    }

    /// Advance playback by `elapsed_ms`; returns true when the frame changed.
    fn update(&mut self, elapsed_ms: u32) -> bool {
        if self.skip_lock_frames > 0 {
            self.skip_lock_frames -= 1;
        }
        if self.frame_index + 1 >= self.video_chunks.len() {
            return false;
        }
        self.accumulator_ms = self.accumulator_ms.saturating_add(elapsed_ms);
        let mut changed = false;
        while self.accumulator_ms >= self.frame_ms && self.frame_index + 1 < self.video_chunks.len()
        {
            self.accumulator_ms -= self.frame_ms;
            self.frame_index += 1;
            changed = true;
        }
        if changed {
            let _ = self.decode_frame(self.frame_index);
        }
        changed
    }

    /// Whether skip input is currently honored (not in the startup grace
    /// period). The caller must not skip the cutscene while this is false.
    pub(crate) fn skip_allowed(&self) -> bool {
        self.skip_lock_frames == 0
    }

    fn is_finished(&self) -> bool {
        self.skipped || self.frame_index + 1 >= self.video_chunks.len()
    }

    fn current_rgba(&self) -> &[u8] {
        &self.current_rgba
    }

    /// Mark the cutscene as skipped; playback ends on the next check.
    pub(crate) fn set_skipped(&mut self, skipped: bool) {
        self.skipped = skipped;
    }

    /// Whether the cutscene was skipped by the player.
    pub(crate) fn is_skipped(&self) -> bool {
        self.skipped
    }

    /// Audio stream descriptor and PCM blocks for the caller to play.
    pub(crate) fn audio(&self) -> (Option<pal_assets::avi::AviAudioInfo>, &[Vec<u8>]) {
        (self.audio, &self.audio_blocks)
    }
}

impl OpeningAnimation {
    /// Audio of the trademark cutscene (`1.avi`), for the caller to start.
    pub(super) fn avi_audio(&self) -> Option<(pal_assets::avi::AviAudioInfo, Vec<Vec<u8>>)> {
        let player = self.avi.as_ref()?;
        let (audio, blocks) = player.audio();
        Some((audio?, blocks.to_vec()))
    }

    /// Audio of the splash cutscene (`2.avi`), for the caller to start.
    pub(super) fn avi_splash_audio(&self) -> Option<(pal_assets::avi::AviAudioInfo, Vec<Vec<u8>>)> {
        let player = self.avi_splash.as_ref()?;
        let (audio, blocks) = player.audio();
        Some((audio?, blocks.to_vec()))
    }

    /// Build a cutscene player from a parsed AVI, for the app-level cutscene
    /// queue (`3.avi` .. `6.avi`). Returns `None` when the file has no video.
    pub(super) fn avi_player(avi: AviFile) -> Option<AviPlayer> {
        AviPlayer::new(avi)
    }

    /// Audio of an arbitrary cutscene player, for the caller to start.
    pub(super) fn avi_player_audio(
        player: &AviPlayer,
    ) -> Option<(pal_assets::avi::AviAudioInfo, Vec<Vec<u8>>)> {
        let (audio, blocks) = player.audio();
        Some((audio?, blocks.to_vec()))
    }

    /// Advance one cutscene player; returns true when the frame changed.
    pub(super) fn avi_player_update(player: &mut AviPlayer, elapsed_ms: u32) -> bool {
        player.update(elapsed_ms)
    }

    /// Whether one cutscene player has finished.
    pub(super) fn avi_player_finished(player: &AviPlayer) -> bool {
        player.is_finished()
    }

    /// Whether one cutscene player honors skip input (startup grace expired).
    pub(super) fn avi_player_skip_allowed(player: &AviPlayer) -> bool {
        player.skip_allowed()
    }

    /// Current RGBA frame of one cutscene player for truecolor presentation.
    pub(super) fn avi_player_rgba(player: &AviPlayer) -> &[u8] {
        player.current_rgba()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpeningAnimationPhase {
    /// Win95/98 `1.avi` cutscene (truecolor), played before the RNG trademark.
    Avi,
    /// Win95/98 `2.avi` splash cutscene (truecolor), played before the FBP splash.
    AviSplash,
    Trademark {
        next_frame: usize,
        frame_accumulator_ms: u32,
    },
    TrademarkHold {
        remaining_ms: u32,
    },
    TrademarkFadeOut {
        elapsed_ms: u32,
    },
    Splash,
    SplashCompleting {
        elapsed_ms: u32,
        accelerate_ms: u32,
        total_ms: u32,
        start_palette_ms: u32,
    },
    SplashFadeOut {
        elapsed_ms: u32,
    },
    Finished,
}

#[derive(Debug, Clone, Copy)]
struct Crane {
    /// The original loop decrements X after drawing. Stored X is therefore the
    /// next frame's position and the current frame is rendered at `x + 1`.
    x: i32,
    y: i32,
    frame: usize,
}

/// The DOS startup sequence from `PAL_TrademarkScreen` and `PAL_SplashScreen`.
pub(super) struct OpeningAnimation {
    /// Win95/98 `1.avi` cutscene, played as a truecolor trademark pre-phase
    /// when present (SDLPAL tries `1.avi` before the RNG trademark).
    avi: Option<AviPlayer>,
    /// Whether the `1.avi` audio has already been requested by the caller.
    avi_audio_started: bool,
    /// Win95/98 `2.avi` cutscene, played as a truecolor splash when present
    /// (SDLPAL tries `2.avi` before the FBP splash screen).
    avi_splash: Option<AviPlayer>,
    phase: OpeningAnimationPhase,
    trademark_frame_count: usize,
    trademark_canvas: Vec<u8>,
    splash_up: Vec<u8>,
    splash_down: Vec<u8>,
    title: RleBitmap,
    crane_frames: Vec<RleBitmap>,
    cranes: [Crane; CRANE_COUNT],
    splash_image_position: usize,
    splash_title_height: usize,
    splash_frame: u32,
    splash_frame_accumulator_ms: u32,
    splash_palette_ms: u32,
}

impl OpeningAnimation {
    pub(super) fn from_resources(
        fbp: &FbpArchive,
        rng: &RngArchive,
        sprites: &RoleSprites,
        avi: Option<AviFile>,
        avi_splash: Option<AviFile>,
    ) -> Result<Self, String> {
        let animation = rng
            .animation(TRADEMARK_ANIMATION)
            .ok_or_else(|| format!("RNG animation {TRADEMARK_ANIMATION} is unavailable"))?;
        let trademark_frame_count = (0..animation.frame_count())
            .take_while(|&frame| {
                animation
                    .compressed_frame(frame)
                    .is_some_and(|data| !data.is_empty())
            })
            .count();
        if trademark_frame_count == 0 {
            return Err(format!("RNG animation {TRADEMARK_ANIMATION} has no frames"));
        }
        let mut trademark_canvas = vec![0; RNG_FRAME_PIXELS];
        animation
            .apply_frame(0, &mut trademark_canvas)
            .ok_or_else(|| format!("RNG animation {TRADEMARK_ANIMATION} frame 0 is invalid"))?;

        let splash_up = fbp
            .frame(SPLASH_UP_PICTURE)
            .ok_or_else(|| format!("FBP picture {SPLASH_UP_PICTURE} is unavailable"))?;
        let splash_down = fbp
            .frame(SPLASH_DOWN_PICTURE)
            .ok_or_else(|| format!("FBP picture {SPLASH_DOWN_PICTURE} is unavailable"))?;
        let title = sprites
            .decode_frame(SPLASH_TITLE_SPRITE, 0)
            .ok_or_else(|| format!("MGO sprite {SPLASH_TITLE_SPRITE} is unavailable"))?;
        let crane_frame_count = sprites
            .character_frame_count(SPLASH_CRANE_SPRITE)
            .ok_or_else(|| format!("MGO sprite {SPLASH_CRANE_SPRITE} is unavailable"))?;
        if crane_frame_count < CRANE_ANIMATION_FRAMES {
            return Err(format!(
                "MGO sprite {SPLASH_CRANE_SPRITE} has only {crane_frame_count} frames"
            ));
        }
        let crane_frames = (0..crane_frame_count.min(CRANE_ANIMATION_FRAMES + 1))
            .map(|frame| {
                sprites
                    .decode_frame(SPLASH_CRANE_SPRITE, frame)
                    .ok_or_else(|| {
                        format!("MGO sprite {SPLASH_CRANE_SPRITE} frame {frame} is invalid")
                    })
            })
            .collect::<Result<Vec<_>, _>>()?;

        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(1, |duration| duration.as_secs() as u32)
            .max(1);
        Ok(Self::new(
            avi.and_then(AviPlayer::new),
            avi_splash.and_then(AviPlayer::new),
            trademark_frame_count,
            trademark_canvas,
            splash_up,
            splash_down,
            title,
            crane_frames,
            seed,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn new(
        avi: Option<AviPlayer>,
        avi_splash: Option<AviPlayer>,
        trademark_frame_count: usize,
        trademark_canvas: Vec<u8>,
        splash_up: Vec<u8>,
        splash_down: Vec<u8>,
        title: RleBitmap,
        crane_frames: Vec<RleBitmap>,
        seed: u32,
    ) -> Self {
        let mut random = PalRandom::new(seed);
        let cranes = std::array::from_fn(|_| Crane {
            x: random.range(300, 600),
            y: random.range(0, 80),
            frame: random.range(0, i32::try_from(crane_frames.len().min(9) - 1).unwrap_or(0))
                as usize,
        });
        // Win95/98 plays the 1.avi cutscene first; the RNG trademark only runs
        // when no AVI is available (SDLPAL PAL_TrademarkScreen ordering).
        let phase = if avi.is_some() {
            OpeningAnimationPhase::Avi
        } else if trademark_frame_count > 1 {
            OpeningAnimationPhase::Trademark {
                next_frame: 1,
                frame_accumulator_ms: 0,
            }
        } else {
            OpeningAnimationPhase::TrademarkHold {
                remaining_ms: TRADEMARK_HOLD_MS,
            }
        };
        Self {
            avi,
            avi_audio_started: false,
            avi_splash,
            phase,
            trademark_frame_count,
            trademark_canvas,
            splash_up,
            splash_down,
            title,
            crane_frames,
            cranes,
            splash_image_position: FBP_HEIGHT,
            splash_title_height: 0,
            splash_frame: 0,
            splash_frame_accumulator_ms: 0,
            splash_palette_ms: 0,
        }
    }

    pub(super) fn update(
        &mut self,
        elapsed_ms: u32,
        input: GameInput,
        rng: &RngArchive,
    ) -> Result<(bool, OpeningAnimationAction), String> {
        // The first update of the 1.avi trademark phase asks the caller to
        // start its PCM audio (SDLPAL feeds 01wb blocks during playback).
        let start_action = if self.phase == OpeningAnimationPhase::Avi && !self.avi_audio_started {
            self.avi_audio_started = true;
            Some(OpeningAnimationAction::PlayAvi)
        } else {
            None
        };
        let phase = std::mem::replace(&mut self.phase, OpeningAnimationPhase::Finished);
        let (next_phase, changed, action) = match phase {
            OpeningAnimationPhase::Avi => {
                // Win95/98 cutscene: advance frames on its own clock; a skipped
                // or finished AVI falls through to the trademark hold.
                let mut next = OpeningAnimationPhase::TrademarkHold {
                    remaining_ms: TRADEMARK_HOLD_MS,
                };
                let mut changed = false;
                if let Some(player) = self.avi.as_mut() {
                    if input.confirm || input.cancel {
                        // SDLPAL skips the cutscene on menu/search keys.
                        next = OpeningAnimationPhase::TrademarkHold { remaining_ms: 0 };
                    } else {
                        changed = player.update(elapsed_ms);
                        next = if player.is_finished() {
                            OpeningAnimationPhase::TrademarkHold { remaining_ms: 0 }
                        } else {
                            OpeningAnimationPhase::Avi
                        };
                    }
                }
                // When 1.avi ends, hand off to the 2.avi splash cutscene when
                // present; otherwise fall through to the trademark hold. The
                // hand-off must set `next` (not mutate `self.phase`) because the
                // caller assigns `self.phase = next_phase` after this match.
                let mut action = OpeningAnimationAction::None;
                if matches!(next, OpeningAnimationPhase::TrademarkHold { .. })
                    && self.avi_splash.is_some()
                {
                    next = OpeningAnimationPhase::AviSplash;
                    action = OpeningAnimationAction::PlayAviSplash;
                }
                (next, changed, action)
            }
            OpeningAnimationPhase::AviSplash => {
                // SDL PAL's PAL_SplashScreen does `if (PAL_PlayAVI("2.avi")) return;`
                // — when 2.avi plays, it returns immediately and never shows the
                // crane/FBP splash. So when 2.avi finishes (or is skipped), we go
                // straight to Finished, not to the Splash phase.
                let mut next = OpeningAnimationPhase::Finished;
                let mut changed = false;
                if let Some(player) = self.avi_splash.as_mut() {
                    if input.confirm || input.cancel {
                        // Skipped: SDL PAL would fall through to the DOS splash,
                        // but we've already committed to the Win95 path; go to
                        // Finished to avoid the crane image.
                        next = OpeningAnimationPhase::Finished;
                    } else {
                        changed = player.update(elapsed_ms);
                        next = if player.is_finished() {
                            OpeningAnimationPhase::Finished
                        } else {
                            OpeningAnimationPhase::AviSplash
                        };
                    }
                }
                let action = if matches!(next, OpeningAnimationPhase::Finished) {
                    OpeningAnimationAction::Finished
                } else {
                    OpeningAnimationAction::None
                };
                (next, changed, action)
            }
            OpeningAnimationPhase::Trademark {
                mut next_frame,
                mut frame_accumulator_ms,
            } => {
                frame_accumulator_ms = frame_accumulator_ms.saturating_add(elapsed_ms);
                let animation = rng
                    .animation(TRADEMARK_ANIMATION)
                    .ok_or_else(|| format!("RNG animation {TRADEMARK_ANIMATION} disappeared"))?;
                let mut changed = false;
                while frame_accumulator_ms >= TRADEMARK_FRAME_MS
                    && next_frame < self.trademark_frame_count
                {
                    animation
                        .apply_frame(next_frame, &mut self.trademark_canvas)
                        .ok_or_else(|| {
                            format!(
                                "RNG animation {TRADEMARK_ANIMATION} frame {next_frame} is invalid"
                            )
                        })?;
                    next_frame += 1;
                    frame_accumulator_ms -= TRADEMARK_FRAME_MS;
                    changed = true;
                }
                let next = if next_frame == self.trademark_frame_count {
                    OpeningAnimationPhase::TrademarkHold {
                        remaining_ms: TRADEMARK_HOLD_MS,
                    }
                } else {
                    OpeningAnimationPhase::Trademark {
                        next_frame,
                        frame_accumulator_ms,
                    }
                };
                (next, changed, OpeningAnimationAction::None)
            }
            OpeningAnimationPhase::TrademarkHold { remaining_ms } => {
                let remaining_ms = remaining_ms.saturating_sub(elapsed_ms);
                let next = if remaining_ms == 0 {
                    OpeningAnimationPhase::TrademarkFadeOut { elapsed_ms: 0 }
                } else {
                    OpeningAnimationPhase::TrademarkHold { remaining_ms }
                };
                (next, false, OpeningAnimationAction::None)
            }
            OpeningAnimationPhase::TrademarkFadeOut {
                elapsed_ms: fade_ms,
            } => {
                let fade_ms = fade_ms.saturating_add(elapsed_ms).min(SCREEN_FADE_MS);
                if fade_ms == SCREEN_FADE_MS {
                    self.advance_splash_frame();
                    (
                        OpeningAnimationPhase::Splash,
                        true,
                        OpeningAnimationAction::PlayTitleMusic,
                    )
                } else {
                    (
                        OpeningAnimationPhase::TrademarkFadeOut {
                            elapsed_ms: fade_ms,
                        },
                        true,
                        OpeningAnimationAction::None,
                    )
                }
            }
            OpeningAnimationPhase::Splash => {
                if input.confirm || input.cancel {
                    self.splash_title_height = usize::from(self.title.height);
                    let remaining_palette_ms =
                        SPLASH_PALETTE_FADE_MS.saturating_sub(self.splash_palette_ms);
                    if remaining_palette_ms == 0 {
                        (
                            OpeningAnimationPhase::SplashFadeOut { elapsed_ms: 0 },
                            true,
                            OpeningAnimationAction::StopTitleMusic,
                        )
                    } else {
                        let accelerate_ms = remaining_palette_ms
                            .div_ceil(SPLASH_SKIP_VIRTUAL_MS)
                            .saturating_mul(SPLASH_SKIP_STEP_MS);
                        (
                            OpeningAnimationPhase::SplashCompleting {
                                elapsed_ms: 0,
                                accelerate_ms,
                                total_ms: accelerate_ms.saturating_add(SPLASH_SKIP_HOLD_MS),
                                start_palette_ms: self.splash_palette_ms,
                            },
                            true,
                            OpeningAnimationAction::None,
                        )
                    }
                } else {
                    let previous_palette_ms = self.splash_palette_ms;
                    self.splash_palette_ms = self
                        .splash_palette_ms
                        .saturating_add(elapsed_ms)
                        .min(SPLASH_PALETTE_FADE_MS);
                    self.splash_frame_accumulator_ms =
                        self.splash_frame_accumulator_ms.saturating_add(elapsed_ms);
                    let mut changed = self.splash_palette_ms != previous_palette_ms;
                    while self.splash_frame_accumulator_ms >= SPLASH_FRAME_MS {
                        self.splash_frame_accumulator_ms -= SPLASH_FRAME_MS;
                        self.advance_splash_frame();
                        changed = true;
                    }
                    (
                        OpeningAnimationPhase::Splash,
                        changed,
                        OpeningAnimationAction::None,
                    )
                }
            }
            OpeningAnimationPhase::SplashCompleting {
                elapsed_ms: complete_ms,
                accelerate_ms,
                total_ms,
                start_palette_ms,
            } => {
                let complete_ms = complete_ms.saturating_add(elapsed_ms).min(total_ms);
                if accelerate_ms == 0 || complete_ms >= accelerate_ms {
                    self.splash_palette_ms = SPLASH_PALETTE_FADE_MS;
                } else {
                    let remaining = SPLASH_PALETTE_FADE_MS - start_palette_ms;
                    self.splash_palette_ms = start_palette_ms
                        .saturating_add(remaining.saturating_mul(complete_ms) / accelerate_ms);
                }
                if complete_ms == total_ms {
                    (
                        OpeningAnimationPhase::SplashFadeOut { elapsed_ms: 0 },
                        true,
                        OpeningAnimationAction::StopTitleMusic,
                    )
                } else {
                    (
                        OpeningAnimationPhase::SplashCompleting {
                            elapsed_ms: complete_ms,
                            accelerate_ms,
                            total_ms,
                            start_palette_ms,
                        },
                        true,
                        OpeningAnimationAction::None,
                    )
                }
            }
            OpeningAnimationPhase::SplashFadeOut {
                elapsed_ms: fade_ms,
            } => {
                let fade_ms = fade_ms.saturating_add(elapsed_ms).min(SCREEN_FADE_MS);
                if fade_ms == SCREEN_FADE_MS {
                    (
                        OpeningAnimationPhase::Finished,
                        true,
                        OpeningAnimationAction::Finished,
                    )
                } else {
                    (
                        OpeningAnimationPhase::SplashFadeOut {
                            elapsed_ms: fade_ms,
                        },
                        true,
                        OpeningAnimationAction::None,
                    )
                }
            }
            OpeningAnimationPhase::Finished => (
                OpeningAnimationPhase::Finished,
                false,
                OpeningAnimationAction::None,
            ),
        };
        self.phase = next_phase;
        // The 1.avi audio start takes priority on the first frame; later
        // actions (splash handoff, music) proceed normally.
        let action = start_action.unwrap_or(action);
        Ok((changed, action))
    }

    pub(super) fn render(
        &self,
        renderer: &mut Renderer,
        palettes: &[PaletteSet],
    ) -> Result<(), String> {
        // Win95/98 cutscenes render as truecolor (SDLPAL swaps the screen to a
        // 16-bit surface during AVI playback); bypass the indexed palette.
        if matches!(
            self.phase,
            OpeningAnimationPhase::Avi | OpeningAnimationPhase::AviSplash
        ) {
            let player = match self.phase {
                OpeningAnimationPhase::Avi => self.avi.as_ref(),
                OpeningAnimationPhase::AviSplash => self.avi_splash.as_ref(),
                _ => None,
            };
            let Some(player) = player else {
                return Err("AVI cutscene player is missing".to_owned());
            };
            if !renderer.replace_screen(player.current_rgba()) {
                return Err("AVI cutscene frame has the wrong size".to_owned());
            }
            renderer.apply_brightness(self.brightness());
            return Ok(());
        }
        if self.is_trademark_phase() {
            let palette = palettes
                .get(TRADEMARK_PALETTE)
                .ok_or_else(|| format!("palette {TRADEMARK_PALETTE} is unavailable"))?
                .select(false);
            renderer.set_palette(palette);
            if !renderer.replace_with_indexed(&self.trademark_canvas) {
                return Err("trademark screen has the wrong size".to_owned());
            }
            renderer.apply_brightness(self.brightness());
            return Ok(());
        }

        let palette = palettes
            .get(SPLASH_PALETTE)
            .ok_or_else(|| format!("palette {SPLASH_PALETTE} is unavailable"))?
            .select(false);
        renderer.set_palette(palette);
        let splash = self.compose_splash_background();
        if !renderer.replace_with_indexed(&splash) {
            return Err("splash screen has the wrong size".to_owned());
        }
        for crane in &self.cranes {
            let Some(frame) = self.crane_frames.get(crane.frame) else {
                continue;
            };
            renderer.blit_rle(frame, crane.x + 1, crane.y);
        }
        draw_rle_rows(
            renderer,
            palette,
            &self.title,
            255,
            10,
            self.splash_title_height,
        );
        renderer.apply_brightness(self.brightness());
        Ok(())
    }

    fn is_trademark_phase(&self) -> bool {
        matches!(
            self.phase,
            OpeningAnimationPhase::Trademark { .. }
                | OpeningAnimationPhase::TrademarkHold { .. }
                | OpeningAnimationPhase::TrademarkFadeOut { .. }
        )
    }

    fn brightness(&self) -> u8 {
        match self.phase {
            OpeningAnimationPhase::Avi | OpeningAnimationPhase::AviSplash => 64,
            OpeningAnimationPhase::Trademark { .. }
            | OpeningAnimationPhase::TrademarkHold { .. } => 64,
            OpeningAnimationPhase::TrademarkFadeOut { elapsed_ms }
            | OpeningAnimationPhase::SplashFadeOut { elapsed_ms } => {
                ((SCREEN_FADE_MS - elapsed_ms).saturating_mul(64) / SCREEN_FADE_MS) as u8
            }
            OpeningAnimationPhase::Splash | OpeningAnimationPhase::SplashCompleting { .. } => {
                (self.splash_palette_ms.saturating_mul(64) / SPLASH_PALETTE_FADE_MS) as u8
            }
            OpeningAnimationPhase::Finished => 0,
        }
    }

    fn advance_splash_frame(&mut self) {
        if self.splash_image_position > 1 {
            self.splash_image_position -= 1;
        }
        let odd_animation_frame = self.splash_frame & 1 != 0;
        for crane in &mut self.cranes {
            if odd_animation_frame {
                crane.frame = (crane.frame + 1) % CRANE_ANIMATION_FRAMES;
            }
            if self.splash_image_position > 1 && self.splash_image_position & 1 != 0 {
                crane.y += 1;
            }
            crane.x -= 1;
        }
        self.splash_frame = self.splash_frame.wrapping_add(1);
        self.splash_title_height =
            (self.splash_title_height + 1).min(usize::from(self.title.height));
    }

    fn compose_splash_background(&self) -> Vec<u8> {
        let mut output = vec![0; FBP_PIXELS];
        let position = self.splash_image_position.min(FBP_HEIGHT);
        let upper_rows = FBP_HEIGHT - position;
        let upper_bytes = upper_rows * FBP_WIDTH;
        let upper_start = position * FBP_WIDTH;
        output[..upper_bytes]
            .copy_from_slice(&self.splash_up[upper_start..upper_start + upper_bytes]);
        let lower_bytes = position * FBP_WIDTH;
        output[upper_bytes..upper_bytes + lower_bytes]
            .copy_from_slice(&self.splash_down[..lower_bytes]);
        output
    }
}

fn draw_rle_rows(
    renderer: &mut Renderer,
    palette: &Palette,
    bitmap: &RleBitmap,
    x: i32,
    y: i32,
    visible_rows: usize,
) {
    let width = usize::from(bitmap.width);
    for row in 0..visible_rows.min(usize::from(bitmap.height)) {
        for column in 0..width {
            let source = row * width + column;
            if !bitmap.opaque[source] {
                continue;
            }
            let (r, g, b) = palette.get_rgb(bitmap.pixels[source]);
            renderer.put_rgba(x + column as i32, y + row as i32, [r, g, b, 255]);
        }
    }
}

struct PalRandom {
    seed: u32,
}

impl PalRandom {
    fn new(seed: u32) -> Self {
        Self { seed }
    }

    fn range(&mut self, from: i32, to: i32) -> i32 {
        if to <= from {
            return from;
        }
        self.seed = self
            .seed
            .wrapping_mul(1_664_525)
            .wrapping_add(1_013_904_223);
        let random = (self.seed >> 1).wrapping_add(1_073_741_824);
        let width = u32::try_from(to - from + 1).unwrap_or(1);
        from + i32::try_from(random % width).unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pal_assets::palette::{Palette, PaletteColor};

    fn bitmap(width: u16, height: u16, index: u8) -> RleBitmap {
        let count = usize::from(width) * usize::from(height);
        RleBitmap {
            width,
            height,
            pixels: vec![index; count],
            opaque: vec![true; count],
        }
    }

    fn opening_animation(phase: OpeningAnimationPhase) -> OpeningAnimation {
        OpeningAnimation {
            avi: None,
            avi_audio_started: false,
            avi_splash: None,
            phase,
            trademark_frame_count: 1,
            trademark_canvas: vec![1; RNG_FRAME_PIXELS],
            splash_up: vec![1; FBP_PIXELS],
            splash_down: vec![2; FBP_PIXELS],
            title: bitmap(2, 2, 3),
            crane_frames: vec![bitmap(1, 1, 4); CRANE_ANIMATION_FRAMES],
            cranes: [Crane {
                x: 400,
                y: 20,
                frame: 0,
            }; CRANE_COUNT],
            splash_image_position: 100,
            splash_title_height: 1,
            splash_frame: 0,
            splash_frame_accumulator_ms: 0,
            splash_palette_ms: SPLASH_PALETTE_FADE_MS,
        }
    }

    /// Regression: when 1.avi finishes and 2.avi is available, the animation
    /// must transition into `AviSplash` (not stay on `TrademarkHold`). The
    /// hand-off sets `next` so the caller's `self.phase = next_phase` keeps it.
    ///
    /// The first update starts 1.avi audio (`PlayAvi` takes priority); the
    /// second update sees the finished cutscene and hands off to 2.avi.
    #[test]
    fn avi_handoff_enters_splash_phase_when_splash_cutscene_exists() {
        let mut animation = opening_animation(OpeningAnimationPhase::Avi);
        animation.avi = Some(finished_test_player());
        animation.avi_splash = Some(finished_test_player());

        // First frame: audio start takes priority, but the phase already
        // hands off to AviSplash because the 2-frame cutscene is finished.
        let (_, action) = animation
            .update(100, GameInput::default(), &test_rng())
            .unwrap();
        assert_eq!(action, OpeningAnimationAction::PlayAvi);
        assert!(matches!(animation.phase, OpeningAnimationPhase::AviSplash));

        // Second frame: now in AviSplash, the splash cutscene finishes. SDL PAL's
        // PAL_SplashScreen does `if (PAL_PlayAVI("2.avi")) return;` — when 2.avi
        // plays, it returns immediately and never shows the crane/FBP splash, so
        // we go straight to Finished (not Splash with title music).
        let (_, action) = animation
            .update(100, GameInput::default(), &test_rng())
            .unwrap();
        assert_eq!(action, OpeningAnimationAction::Finished);
        assert!(matches!(animation.phase, OpeningAnimationPhase::Finished));
    }

    /// A 2-frame single-color cutscene that finishes after one update.
    fn finished_test_player() -> AviPlayer {
        // Build a 2-frame AVI by hand: one solid-color 00dc chunk per frame.
        let avi_bytes = test_avi_bytes(2);
        let avi = pal_assets::avi::parse(&avi_bytes).expect("test avi parses");
        AviPlayer::new(avi).expect("test avi player builds")
    }

    /// Regression: a freshly queued cutscene ignores skip input during its
    /// startup grace period, so the menu confirm key that started it cannot
    /// skip the whole cutscene on the first tick (SDL PAL runs its AVI loop in
    /// a fresh input context after the menu exits). After the grace period
    /// expires, skip is honored again.
    #[test]
    fn cutscene_skip_lock_blocks_instant_skip_then_releases() {
        let avi_bytes = test_avi_bytes(SKIP_LOCK_FRAMES + 4);
        let avi = pal_assets::avi::parse(&avi_bytes).expect("test avi parses");
        let mut player = AviPlayer::new(avi).expect("test avi player builds");

        // During the grace period, skip is not allowed.
        assert!(!player.skip_allowed());
        // Advance past the grace period.
        for _ in 0..SKIP_LOCK_FRAMES {
            player.update(1);
        }
        // After the grace period, skip is allowed again.
        assert!(player.skip_allowed());
    }

    fn test_rng() -> RngArchive {
        RngArchive::new(&[8, 0, 0, 0, 8, 0, 0, 0]).unwrap()
    }

    /// Build a minimal video-only AVI with `frames` solid-color 00dc chunks.
    /// Each frame is 288x180; the CRAM stream is one solid block per 4x4 tile.
    fn test_avi_bytes(frames: usize) -> Vec<u8> {
        let mut hdrl = Vec::new();
        let mut avih = vec![0u8; 56];
        avih[..4].copy_from_slice(&66_667u32.to_le_bytes());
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
        strf[16..20].copy_from_slice(&u32::from_le_bytes(*b"CRAM").to_le_bytes());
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

        // 288x180 = 72*45 = 3240 solid blocks of color 0x9234. Solid encoding
        // requires byte_b >= 0x80 (and (byte_b & 0xFC) != 0x84); color is
        // (byte_b << 8) | byte_a, so byte_a=0x34, byte_b=0x92.
        let mut frame_data = Vec::new();
        for _ in 0..3240 {
            frame_data.extend_from_slice(&[0x34, 0x92]);
        }
        let mut movi = Vec::new();
        for _ in 0..frames {
            movi.extend_from_slice(b"00dc");
            movi.extend_from_slice(&(frame_data.len() as u32).to_le_bytes());
            movi.extend_from_slice(&frame_data);
        }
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
    fn splash_composes_upper_and_lower_pictures_at_the_original_split() {
        let animation = opening_animation(OpeningAnimationPhase::Splash);
        let screen = animation.compose_splash_background();

        assert!(screen[..100 * FBP_WIDTH].iter().all(|&pixel| pixel == 1));
        assert!(screen[100 * FBP_WIDTH..].iter().all(|&pixel| pixel == 2));
    }

    #[test]
    fn splash_waits_for_input_then_stops_music_and_fades_out() {
        let mut animation = opening_animation(OpeningAnimationPhase::Splash);
        let empty_rng = RngArchive::new(&[8, 0, 0, 0, 8, 0, 0, 0]).unwrap();
        let input = GameInput {
            direction: None,
            direction_pressed: None,
            confirm: true,
            cancel: false,
            ..GameInput::default()
        };

        let (_, action) = animation.update(50, input, &empty_rng).unwrap();
        assert_eq!(action, OpeningAnimationAction::StopTitleMusic);
        assert!(matches!(
            animation.phase,
            OpeningAnimationPhase::SplashFadeOut { .. }
        ));
        let (_, action) = animation
            .update(SCREEN_FADE_MS, GameInput::default(), &empty_rng)
            .unwrap();
        assert_eq!(action, OpeningAnimationAction::Finished);
        assert_eq!(animation.brightness(), 0);
    }

    #[test]
    fn splash_render_applies_palette_and_title_reveal() {
        let animation = opening_animation(OpeningAnimationPhase::Splash);
        let mut colors = [PaletteColor { r: 0, g: 0, b: 0 }; 256];
        colors[1] = PaletteColor { r: 63, g: 0, b: 0 };
        colors[2] = PaletteColor { r: 0, g: 63, b: 0 };
        colors[3] = PaletteColor { r: 0, g: 0, b: 63 };
        let set = PaletteSet {
            day: Palette { colors },
            night: None,
        };
        let palettes = vec![set.clone(), set];
        let mut renderer = Renderer::new(Palette::default(), FBP_WIDTH, FBP_HEIGHT);

        animation.render(&mut renderer, &palettes).unwrap();

        assert_eq!(&renderer.screen()[0..4], &[252, 0, 0, 255]);
        let lower = 150 * FBP_WIDTH * 4;
        assert_eq!(&renderer.screen()[lower..lower + 4], &[0, 252, 0, 255]);
        let title = (10 * FBP_WIDTH + 255) * 4;
        assert_eq!(&renderer.screen()[title..title + 4], &[0, 0, 252, 255]);
    }
}
