//! 图形化启动器窗口：选择数据目录、音乐后端并启动游戏或工具模式。
//!
//! 参考 SDLPAL `palcfg.c` 的启动配置行为（`GamePath`、`MUSIC` 选择与
//! `LAUNCHSETTING` 启动设置界面），本窗口在启动前集中确认运行配置。
//! 设置通过 eframe persistence 按 app id 记忆，下次启动自动恢复。

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use eframe::egui;

use crate::audio::MusicBackend;

use super::system_font;

/// 启动器记忆的设置键（eframe persistence）。
const SETTINGS_KEY: &str = "rust-pal-launcher-settings";

/// 启动游戏所需的最小数据文件集合。
///
/// 与 `pal-launcher` 的 `assets.rs` 加载顺序保持一致；缺失任何一项都意味着
/// 引导会 panic，因此在启动器中提前给出可读提示。文件名按 ASCII 大小写不敏感
/// 匹配（DOS 版大写、Win95/98 版小写）。`WOR16.*` 字库和 `VOC/sounds` 音效是
/// 组校验：DOS 版需要 WOR16 字库，Win95/98 版用内置 GB2312 字库；音效接受
/// VOC.MKF 或 sounds.mkf 之一。
const REQUIRED_FILES: &[&str] = &[
    "PAT.MKF", "FBP.MKF", "RNG.MKF", "MAP.MKF", "GOP.MKF", "SSS.MKF", "WORD.DAT", "M.MSG",
    "MUS.MKF", "MGO.MKF", "RGM.MKF", "DATA.MKF", "ABC.MKF", "F.MKF", "FIRE.MKF", "BALL.MKF",
];

/// 组校验：至少一个候选文件存在即视为满足。
const REQUIRED_GROUPS: &[&[&str]] = &[
    // 音效：DOS 版 VOC.MKF，Win95/98 版 sounds.mkf，二者必居其一。
    &["VOC.MKF", "SOUNDS.MKF"],
];

/// 可选数据文件：缺失时游戏仍可运行，仅影响对应功能。
///
/// `WOR16.ASC`/`WOR16.FON` 是 DOS 版 Big5 字库；Win95/98 版用内置 GB2312 字库，
/// 因此字库缺失不算错误。`desc.dat`、`MIDI.MKF`、`TimGM6mb.sf2` 同样可选。
const OPTIONAL_FILES: &[&str] = &[
    "desc.dat",
    "MIDI.MKF",
    "TimGM6mb.sf2",
    "WOR16.ASC",
    "WOR16.FON",
];

/// 持久化用设置；音乐后端以字符串存储，避免给共享枚举加 serde 派生。
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
struct PersistedSettings {
    data_dir: String,
    music: String,
    /// 是否已完成过首次配置并启动过游戏（参考 SDLPAL `LaunchSetting` 首次启动行为）。
    #[serde(default)]
    launched: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LauncherSettings {
    data_dir: String,
    music_backend: MusicBackend,
}

impl Default for LauncherSettings {
    fn default() -> Self {
        Self {
            data_dir: String::new(),
            music_backend: MusicBackend::Midi,
        }
    }
}

impl LauncherSettings {
    fn from_persisted(persisted: PersistedSettings) -> Self {
        let music_backend = match persisted.music.as_str() {
            "rix" => MusicBackend::Rix,
            _ => MusicBackend::Midi,
        };
        Self {
            data_dir: persisted.data_dir,
            music_backend,
        }
    }

    fn to_persisted(&self, launched: bool) -> PersistedSettings {
        PersistedSettings {
            data_dir: self.data_dir.clone(),
            music: music_arg(self.music_backend).to_owned(),
            launched,
        }
    }
}

/// 启动器要执行的目标动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LauncherAction {
    /// 以正常游戏模式启动（打开游戏窗口）。
    Run,
    /// 执行无窗口真实资源检查（`--check-assets`）。
    CheckAssets,
    /// 打开独立只读场景检查器（`--scene-editor`）。
    SceneEditor,
}

/// 启动器窗口状态。
struct LauncherApp {
    settings: LauncherSettings,
    data_dir_input: String,
    /// 上次检查得到的数据目录校验结果；None 表示尚未检查或目录已变更。
    validation: Option<DataDirValidation>,
    /// 待启动的动作；点击按钮后设置，由 update 消费后派生子进程。
    pending_action: Option<LauncherAction>,
    /// 子进程退出状态提示，显示在窗口底部。
    last_exit: Option<String>,
    /// 是否已完成过首次配置并启动（参考 SDLPAL `LaunchSetting` 首次启动行为）。
    launched: bool,
}

#[derive(Clone)]
struct DataDirValidation {
    path: PathBuf,
    missing_required: Vec<String>,
    missing_optional: Vec<String>,
    sound_font_warning: bool,
}

impl DataDirValidation {
    fn is_complete(&self) -> bool {
        self.missing_required.is_empty()
    }
}

impl LauncherApp {
    fn new(cc: &eframe::CreationContext<'_>, initial_data_dir: Option<String>) -> Self {
        configure_egui(&cc.egui_ctx);
        let persisted = cc
            .storage
            .and_then(|storage| eframe::get_value::<PersistedSettings>(storage, SETTINGS_KEY))
            .unwrap_or_default();
        let mut settings = LauncherSettings::from_persisted(persisted.clone());
        // 命令行 --data-dir 非空时覆盖持久化设置，保持 GUI 与 CLI 一致。
        if let Some(dir) = initial_data_dir.filter(|dir| !dir.trim().is_empty()) {
            settings.data_dir = dir.trim().to_owned();
        }
        let data_dir_input = settings.data_dir.clone();
        let validation = if data_dir_input.is_empty() {
            None
        } else {
            Some(validate_data_dir(Path::new(&data_dir_input)))
        };
        Self {
            settings,
            data_dir_input,
            validation,
            pending_action: None,
            last_exit: None,
            launched: persisted.launched,
        }
    }

    fn sync_settings_from_input(&mut self) {
        self.settings.data_dir = self.data_dir_input.trim().to_owned();
        let path = if self.data_dir_input.trim().is_empty() {
            None
        } else {
            Some(PathBuf::from(self.data_dir_input.trim()))
        };
        let changed = self
            .validation
            .as_ref()
            .map(|v| v.path != path.clone().unwrap_or_default());
        self.validation = path.map(|path| validate_data_dir(&path));
        if changed.unwrap_or(false) {
            // 目录变化后旧提示可能误导，清掉退出状态。
            self.last_exit = None;
        }
    }

    fn launch(&mut self, action: LauncherAction) {
        self.sync_settings_from_input();
        let validation = self.validation.clone();
        let Some(validation) = validation else {
            self.last_exit = Some("请先填写数据目录路径".to_owned());
            return;
        };
        if !validation.is_complete() {
            self.last_exit = Some(format!(
                "数据目录缺少必需文件：{}",
                validation.missing_required.join(", ")
            ));
            return;
        }
        self.launched = true;
        self.pending_action = Some(action);
    }

    /// 派生子进程执行选定动作；返回 Some 表示已退出并携带状态描述。
    fn spawn_pending_action(&mut self) -> Option<String> {
        let action = self.pending_action.take()?;
        let data_dir = self.settings.data_dir.trim().to_owned();
        let exe = match std::env::current_exe() {
            Ok(exe) => exe,
            Err(error) => return Some(format!("无法定位可执行文件：{error}")),
        };
        let mut command = Command::new(exe);
        command.arg(format!("--data-dir={data_dir}"));
        match action {
            LauncherAction::Run => {
                command.arg(format!(
                    "--music={}",
                    music_arg(self.settings.music_backend)
                ));
            }
            LauncherAction::CheckAssets => {
                command.arg("--check-assets");
            }
            LauncherAction::SceneEditor => {
                command.arg("--scene-editor");
            }
        }
        command.stdout(Stdio::inherit());
        command.stderr(Stdio::inherit());
        match command.spawn() {
            Ok(mut child) => match child.wait() {
                Ok(status) if status.success() => Some(format!("{} 已完成", action_label(action))),
                Ok(status) => Some(format!(
                    "{} 失败（退出码 {}）",
                    action_label(action),
                    status
                )),
                Err(error) => Some(format!("{} 无法等待：{error}", action_label(action))),
            },
            Err(error) => Some(format!("{} 无法启动：{error}", action_label(action))),
        }
    }
}

impl eframe::App for LauncherApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if let Some(exit) = self.spawn_pending_action() {
            self.last_exit = Some(exit);
        }

        egui::CentralPanel::default().show(ctx, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(24.0);
                ui.heading("Rust-PAL 启动器");
                ui.label("仙剑奇侠传 Rust 重实现 · M6");
                ui.add_space(16.0);
            });

            ui.group(|ui| {
                ui.horizontal(|ui| {
                    ui.label("数据目录：");
                    let response = ui.text_edit_singleline(&mut self.data_dir_input);
                    if response.lost_focus() {
                        self.sync_settings_from_input();
                    }
                    if ui.button("检查").clicked() {
                        self.sync_settings_from_input();
                    }
                });
                if let Some(validation) = &self.validation {
                    ui.add_space(4.0);
                    if validation.missing_required.is_empty() {
                        ui.colored_label(egui::Color32::LIGHT_GREEN, "必需文件齐全");
                    } else {
                        ui.colored_label(
                            egui::Color32::LIGHT_RED,
                            format!("缺少必需文件：{}", validation.missing_required.join(", ")),
                        );
                    }
                    if !validation.missing_optional.is_empty() {
                        ui.colored_label(
                            egui::Color32::YELLOW,
                            format!(
                                "可选文件缺失（不影响启动）：{}",
                                validation.missing_optional.join(", ")
                            ),
                        );
                    }
                    if validation.sound_font_warning {
                        ui.colored_label(
                            egui::Color32::YELLOW,
                            "未找到 TimGM6mb.sf2，MIDI 音乐将回退到 RIX/OPL2",
                        );
                    }
                }
            });

            ui.add_space(8.0);
            ui.group(|ui| {
                ui.horizontal(|ui| {
                    ui.label("音乐后端：");
                    ui.radio_value(&mut self.settings.music_backend, MusicBackend::Midi, "MIDI");
                    ui.radio_value(
                        &mut self.settings.music_backend,
                        MusicBackend::Rix,
                        "RIX/OPL2",
                    );
                });
                ui.label("MIDI 需要数据目录中的 MIDI.MKF 与 TimGM6mb.sf2；RIX 仅依赖 MUS.MKF。");
            });

            ui.add_space(16.0);
            ui.horizontal(|ui| {
                ui.add_space(8.0);
                if ui
                    .add_sized([120.0, 32.0], egui::Button::new("启动游戏"))
                    .clicked()
                {
                    self.launch(LauncherAction::Run);
                }
                if ui
                    .add_sized([120.0, 32.0], egui::Button::new("检查资源"))
                    .clicked()
                {
                    self.launch(LauncherAction::CheckAssets);
                }
                if ui
                    .add_sized([120.0, 32.0], egui::Button::new("场景编辑器"))
                    .clicked()
                {
                    self.launch(LauncherAction::SceneEditor);
                }
                ui.add_space(8.0);
            });

            if let Some(exit) = &self.last_exit {
                ui.add_space(12.0);
                ui.vertical_centered(|ui| {
                    ui.colored_label(egui::Color32::LIGHT_BLUE, exit);
                });
            }

            ui.add_space(12.0);
            ui.separator();
            ui.colored_label(
                egui::Color32::GRAY,
                "需要正版游戏数据：将原版资源放入数据目录后启动。数据文件不随本项目分发。",
            );
        });

        // 设置变更即持久化，下次启动恢复（参考 SDLPAL palcfg 行为）。
        self.sync_settings_from_input();
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(
            storage,
            SETTINGS_KEY,
            &self.settings.to_persisted(self.launched),
        );
    }
}

fn music_arg(backend: MusicBackend) -> &'static str {
    match backend {
        MusicBackend::Midi => "midi",
        MusicBackend::Rix => "rix",
    }
}

fn action_label(action: LauncherAction) -> &'static str {
    match action {
        LauncherAction::Run => "游戏",
        LauncherAction::CheckAssets => "资源检查",
        LauncherAction::SceneEditor => "场景编辑器",
    }
}

/// Whether a data file exists under any ASCII-case spelling.
///
/// DOS releases ship upper-case names (`PAT.MKF`); Win95/98 SDL PAL packages
/// ship lower-case (`pat.mkf`). Matches ignoring case, mirroring the loader.
fn data_file_exists_ci(path: &Path, name: &str) -> bool {
    if path.join(name).is_file() {
        return true;
    }
    let Ok(entries) = std::fs::read_dir(path) else {
        return false;
    };
    entries.flatten().any(|entry| {
        entry
            .file_name()
            .to_str()
            .is_some_and(|existing| existing.eq_ignore_ascii_case(name))
            && entry.path().is_file()
    })
}

fn validate_data_dir(path: &Path) -> DataDirValidation {
    let mut missing_required = Vec::new();
    let mut missing_optional = Vec::new();
    if !path.is_dir() {
        missing_required.extend(REQUIRED_FILES.iter().map(|name| name.to_string()));
        for group in REQUIRED_GROUPS {
            missing_required.push(group.join("/").to_string());
        }
        return DataDirValidation {
            path: path.to_owned(),
            missing_required,
            missing_optional,
            sound_font_warning: false,
        };
    }
    for name in REQUIRED_FILES {
        if !data_file_exists_ci(path, name) {
            missing_required.push((*name).to_owned());
        }
    }
    // 组校验：至少一个候选存在即满足；全缺才报缺失。
    for group in REQUIRED_GROUPS {
        if !group.iter().any(|name| data_file_exists_ci(path, name)) {
            missing_required.push(group.join("/").to_string());
        }
    }
    for name in OPTIONAL_FILES {
        if !data_file_exists_ci(path, name) {
            missing_optional.push((*name).to_owned());
        }
    }
    let sound_font_warning =
        !data_file_exists_ci(path, "TimGM6mb.sf2") && !data_file_exists_ci(path, "MIDI.MKF");
    DataDirValidation {
        path: path.to_owned(),
        missing_required,
        missing_optional,
        sound_font_warning,
    }
}

fn configure_egui(context: &egui::Context) {
    context.set_theme(egui::Theme::Dark);
    context.set_visuals(egui::Visuals::dark());
    install_chinese_font(context);
    let mut style = (*context.style()).clone();
    style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    style.spacing.button_padding = egui::vec2(10.0, 5.0);
    context.set_style(style);
}

fn install_chinese_font(context: &egui::Context) {
    for source in system_font::chinese_font_candidates() {
        let Ok(bytes) = std::fs::read(&source.path) else {
            continue;
        };
        let mut definitions = egui::FontDefinitions::default();
        let mut data = egui::FontData::from_owned(bytes);
        data.index = source.collection_index;
        let font_name = "rust-pal-launcher-chinese".to_owned();
        definitions.font_data.insert(font_name.clone(), data);
        definitions
            .families
            .entry(egui::FontFamily::Proportional)
            .or_default()
            .push(font_name.clone());
        definitions
            .families
            .entry(egui::FontFamily::Monospace)
            .or_default()
            .push(font_name);
        context.set_fonts(definitions);
        return;
    }
    eprintln!("warning: launcher could not find a system Chinese font");
}

/// 打开启动器窗口；阻塞直到窗口关闭。
///
/// `initial_data_dir` 来自命令行 `--data-dir`，非空时覆盖持久化设置，
/// 让 GUI 与 CLI 使用同一数据目录。
pub fn run_launcher_window(initial_data_dir: Option<&str>) -> eframe::Result<()> {
    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id("rust-pal-launcher")
            .with_inner_size([560.0, 420.0])
            .with_min_inner_size([460.0, 360.0])
            .with_resizable(false),
        ..Default::default()
    };
    let initial_data_dir = initial_data_dir.map(str::to_owned);
    eframe::run_native(
        "Rust-PAL 启动器",
        native_options,
        Box::new(move |cc| Ok(Box::new(LauncherApp::new(cc, initial_data_dir.clone())))),
    )
}

/// 读取启动器持久化状态，判断是否已完成首次配置。
///
/// 参考 SDLPAL：首次启动（或崩溃后用户选择）自动弹出配置窗口，之后不再打扰。
/// 平台不支持持久化存储时返回 `true`，避免无存储环境反复弹窗。
pub fn launcher_has_been_configured() -> bool {
    let Some(data_dir) = eframe::storage_dir("rust-pal-launcher") else {
        return true;
    };
    let Ok(bytes) = std::fs::read(data_dir.join("epi_storage.ron")) else {
        return false;
    };
    let Ok(text) = String::from_utf8(bytes) else {
        return false;
    };
    ron::from_str::<PersistedSettings>(&text)
        .map(|persisted| persisted.launched)
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_data_dir_reports_missing_directory_as_all_missing() {
        let validation = validate_data_dir(Path::new("/definitely/missing/dir"));
        // 缺失目录时：所有必需文件 + 所有必需组都报缺失。
        assert_eq!(
            validation.missing_required.len(),
            REQUIRED_FILES.len() + REQUIRED_GROUPS.len()
        );
        assert!(!validation.is_complete());
    }

    #[test]
    fn music_arg_matches_cli_backend_names() {
        assert_eq!(music_arg(MusicBackend::Midi), "midi");
        assert_eq!(music_arg(MusicBackend::Rix), "rix");
    }
}
