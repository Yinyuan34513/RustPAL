//! Rust-PAL desktop launcher.

mod asset_check;
mod assets;
mod bootstrap;
mod command;

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use pal_desktop::window::{
    run_game_window, run_scene_editor_window, GameResources, SceneEditorResources, Viewport,
};

use asset_check::check_assets;
use assets::load_runtime_scene_with_map;
use bootstrap::{bootstrap, bootstrap_scene_editor, BootstrappedGame, BootstrappedSceneEditor};
use command::{Command, CommandMode};

const SCREEN_WIDTH: u32 = 320;
const SCREEN_HEIGHT: u32 = 200;
const DEFAULT_SCENE: usize = 1;
// SDLPAL initializes gameplay with palette 0. Palette 1 is mostly grayscale.
const DEFAULT_PALETTE: usize = 0;

fn main() {
    let command = Command::parse(std::env::args().skip(1)).unwrap_or_else(|error| {
        eprintln!("{error}");
        std::process::exit(2);
    });

    match command.mode {
        CommandMode::Launcher => {
            println!("Rust-PAL M6 启动器");
            let initial_data_dir = command
                .data_dir
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned());
            if let Err(error) =
                pal_desktop::window::run_launcher_window(initial_data_dir.as_deref())
            {
                eprintln!("launcher window failed: {error}");
                std::process::exit(1);
            }
        }
        _ => run_game_mode(command),
    }
}

fn run_game_mode(command: Command) {
    let data_dir = command.data_dir.clone().unwrap_or_else(workspace_data_dir);
    if !data_dir.is_dir() {
        // 参考 SDLPAL：首次启动（数据目录未配置）自动弹出配置窗口；
        // 已完成首次配置则给出明确 CLI 提示，避免无头环境反复弹窗。
        if !pal_desktop::window::launcher_has_been_configured() {
            println!("首次启动：打开配置窗口选择游戏数据目录");
            // 数据目录缺失时才弹窗，不预填无效路径。
            if let Err(error) = pal_desktop::window::run_launcher_window(None) {
                eprintln!("launcher window failed: {error}");
                std::process::exit(1);
            }
            return;
        }
        eprintln!(
            "data directory not found: {} (copy the original game files there or pass --data-dir=<path>)",
            data_dir.display()
        );
        std::process::exit(2);
    }

    println!("Rust-PAL M6");
    println!("data: {}", data_dir.display());

    match command.mode {
        CommandMode::Launcher => {
            unreachable!("launcher mode is handled before data directory checks")
        }
        CommandMode::Run => {
            let boot = bootstrap(data_dir, command.sound_font_path.as_deref());
            print_bootstrap_summary(&boot);
            run_desktop(boot, command.music_backend);
        }
        CommandMode::CheckAssets => {
            let boot = bootstrap(data_dir, command.sound_font_path.as_deref());
            print_bootstrap_summary(&boot);
            check_assets(boot);
        }
        CommandMode::SceneEditor { scene } => {
            if let Err(error) = run_scene_editor(bootstrap_scene_editor(data_dir), scene) {
                eprintln!("{error}");
                std::process::exit(2);
            }
        }
    }
}

fn print_bootstrap_summary(boot: &BootstrappedGame) {
    let viewport = Viewport::from(boot.game.camera);
    println!(
        "scene {} loaded: map {}, {} event objects, {} tile frames, palette {}, viewport ({}, {})",
        boot.initial_scene_number,
        boot.initial_map_number,
        boot.initial_event_sprite_numbers.len(),
        boot.game.map.tile_sprite.frame_count(),
        DEFAULT_PALETTE,
        viewport.x,
        viewport.y,
    );
}

fn run_desktop(boot: BootstrappedGame, music_backend: pal_desktop::audio::MusicBackend) {
    let BootstrappedGame {
        data_dir,
        scene_data,
        initial_enter_script,
        opening_background,
        text,
        font,
        item_descriptions,
        script_table,
        voc_mkf,
        mus_mkf,
        midi_mkf,
        sound_font,
        avi,
        palettes,
        fbp_archive,
        rng_archive,
        role_sprites,
        dialog_faces,
        dialog_icons,
        ui_sprites,
        item_sprites,
        status_background,
        equip_background,
        enemy_battle_sprites,
        player_battle_sprites,
        magic_effect_sprites,
        battle_effects,
        battle_backgrounds,
        game,
        renderer,
        ..
    } = boot;
    let scene_data_dir = data_dir.clone();

    run_game_window(
        renderer,
        game,
        GameResources {
            role_sprites,
            script_table,
            initial_enter_script,
            opening_background,
            text,
            font,
            item_descriptions,
            dialog_faces,
            dialog_icons,
            ui_sprites,
            item_sprites,
            status_background,
            equip_background,
            enemy_battle_sprites,
            player_battle_sprites,
            magic_effect_sprites,
            battle_effects,
            battle_backgrounds,
            voc_mkf,
            mus_mkf,
            midi_mkf,
            sound_font,
            avi,
            music_backend,
            palettes,
            fbp_archive,
            rng_archive,
            original_save_dir: data_dir.clone(),
            snapshot_path: workspace_snapshot_path(),
            multiplayer_join: Some(Box::new(|addr, host| multiplayer_join(&addr, host))),
        },
        move |number, map_override, sprites| {
            load_runtime_scene_with_map(&scene_data_dir, &scene_data, number, map_override, sprites)
        },
    );
}

/// Connect to a pal-server session and report the confirmed role.
///
/// The main-menu handler is synchronous, so this builds a dedicated tokio
/// runtime, joins the session, and then **stores** the runtime and client in a
/// process-global slot so the connection stays alive for the rest of the game
/// session (a full game-state sync loop is a future extension). Returns
/// `Err(reason)` when the server is unreachable or the session role cannot be
/// confirmed.
fn multiplayer_join(addr: &str, host: bool) -> Result<(), String> {
    let config =
        pal_server::config::PalConfig::load(&pal_server::config::PalConfig::default_path());
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let (client, info) = runtime
        .block_on(pal_server::client::join_game_session(
            addr,
            &config.username,
            host,
        ))
        .map_err(|e| e.to_string())?;
    eprintln!(
        "multiplayer: joined {addr} as {} (host={})",
        client.username, info.is_host
    );
    // Keep the runtime and client alive for the process lifetime by moving them
    // into a leaked box; the runtime's worker threads pump the connection in the
    // background. (A proper long-lived session manager is a future extension.)
    let session = MultiplayerSession {
        _runtime: runtime,
        client,
        is_host: info.is_host,
        host: info.host,
    };
    if STORED_SESSION.set(session).is_err() {
        // A session is already stored; this should not happen in normal use.
        return Err("a multiplayer session is already active".into());
    }
    Ok(())
}

/// A live multiplayer session kept alive for the game's duration.
struct MultiplayerSession {
    /// Runtime whose worker threads pump the client connection.
    _runtime: tokio::runtime::Runtime,
    /// The connected client (kept alive; not currently driven).
    #[allow(dead_code)]
    client: pal_server::client::Client,
    /// Whether this client is the session host.
    #[allow(dead_code)]
    is_host: bool,
    /// Username of the current host.
    #[allow(dead_code)]
    host: Option<String>,
}

/// Process-global storage for the active multiplayer session.
static STORED_SESSION: OnceLock<MultiplayerSession> = OnceLock::new();

fn run_scene_editor(
    boot: BootstrappedSceneEditor,
    initial_scene_number: u16,
) -> Result<(), String> {
    let BootstrappedSceneEditor {
        data_dir,
        scene_data,
        script_table,
        text,
        font,
        item_descriptions,
        player_roles,
        global_objects,
        battle_data,
        magics,
        stores,
        item_sprites,
        enemy_battle_sprites,
        player_battle_sprites,
        magic_effect_sprites,
        script_references,
        role_sprites,
        renderer,
    } = boot;
    let scene_count = u16::try_from(scene_data.scene_count()).expect("too many scenes");
    validate_scene_number(initial_scene_number, scene_count)?;
    let initial_scene = load_runtime_scene_with_map(
        &data_dir,
        &scene_data,
        initial_scene_number,
        None,
        &role_sprites,
    )
    .ok_or_else(|| format!("failed to load scene {initial_scene_number}"))?;
    let scene_data_dir = data_dir.clone();

    run_scene_editor_window(
        renderer,
        initial_scene,
        SceneEditorResources {
            data_dir,
            role_sprites,
            script_table,
            text,
            font,
            item_descriptions,
            player_roles,
            global_objects,
            battle_data,
            magics,
            stores,
            item_sprites,
            enemy_battle_sprites,
            player_battle_sprites,
            magic_effect_sprites,
            script_references,
            scene_count,
        },
        move |number, sprites| {
            load_runtime_scene_with_map(&scene_data_dir, &scene_data, number, None, sprites)
        },
    );
    Ok(())
}

fn validate_scene_number(scene: u16, scene_count: u16) -> Result<(), String> {
    if (1..=scene_count).contains(&scene) {
        Ok(())
    } else {
        Err(format!("scene {scene} is outside 1..={scene_count}"))
    }
}

fn workspace_data_dir() -> PathBuf {
    let data = workspace_root().join("data");
    // SDL PAL 数据包解压后常多一层 `data/data/`。若默认目录没有游戏文件
    // 而嵌套目录有，则自动使用嵌套目录，避免要求手动传 --data-dir。
    // 文件名大小写不敏感（DOS 版大写、Win95/98 版小写）。
    if !dir_has_game_file(&data) && dir_has_game_file(&data.join("data")) {
        return data.join("data");
    }
    data
}

/// Whether a directory contains a palette file under any ASCII-case spelling.
fn dir_has_game_file(dir: &std::path::Path) -> bool {
    if dir.join("PAT.MKF").is_file() {
        return true;
    }
    std::fs::read_dir(dir).ok().is_some_and(|entries| {
        entries.flatten().any(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.eq_ignore_ascii_case("PAT.MKF"))
                && entry.path().is_file()
        })
    })
}

fn workspace_snapshot_path() -> PathBuf {
    workspace_root().join("rust-pal.snapshot.json")
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("launcher must be inside the workspace")
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editor_scene_selection_requires_a_valid_one_based_scene() {
        assert_eq!(validate_scene_number(1, 293), Ok(()));
        assert_eq!(validate_scene_number(293, 293), Ok(()));
        assert_eq!(
            validate_scene_number(294, 293),
            Err("scene 294 is outside 1..=293".to_owned())
        );
        assert!(validate_scene_number(0, 293).is_err());
    }
}
