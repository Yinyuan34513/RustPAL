//! 仙剑奇侠传 Rust 版 - 多人联机会话服务器与 TUI 客户端。
//!
//! This crate provides the multiplayer networking stack:
//! - [`protocol`]: the TCP binary wire protocol (length-prefixed JSON frames).
//! - [`server`]: the authoritative game-session server (tokio TCP).
//! - [`client`]: the client connection used by the `playserver` TUI.
//! - [`config`]: the `rustpal.config` file (username, etc.).
//!
//! Two binaries are built from this crate: `pal-server` (runs the session
//! server) and `playserver` (client CLI with `serve`/`tui` subcommands).

pub mod client;
pub mod config;
pub mod protocol;
pub mod server;

#[cfg(feature = "tui")]
pub mod tui;
