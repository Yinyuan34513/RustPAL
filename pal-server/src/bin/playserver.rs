//! `playserver` — multiplayer client CLI with `serve`/`tui`/`config` subcommands.
//!
//! Usage:
//!   playserver serve [addr]        # run the session server (alias of pal-server serve)
//!   playserver tui [addr]          # connect to a server and show the TUI dashboard
//!   playserver config set <name>   # set the username in rustpal.config
//!   playserver config show         # print the current config
//!   playserver                     # interactive default: join a server and chat

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(|s| s.as_str()) {
        Some("serve") => {
            let addr = args
                .get(1)
                .cloned()
                .unwrap_or_else(|| pal_server::server::DEFAULT_BIND.into());
            run_serve(&addr);
        }
        Some("tui") => {
            let addr = args
                .get(1)
                .cloned()
                .unwrap_or_else(|| pal_server::client::DEFAULT_SERVER.into());
            run_tui(&addr);
        }
        Some("config") => run_config(&args[1..]),
        _ => {
            let addr = args
                .first()
                .cloned()
                .unwrap_or_else(|| pal_server::client::DEFAULT_SERVER.into());
            run_interactive(&addr);
        }
    }
}

fn run_serve(addr: &str) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    if let Err(error) = runtime.block_on(pal_server::server::run(addr)) {
        eprintln!("pal-server failed: {error}");
        std::process::exit(1);
    }
}

fn run_tui(addr: &str) {
    #[cfg(feature = "tui")]
    {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        if let Err(error) = runtime.block_on(pal_server::tui::run(addr)) {
            eprintln!("playserver tui failed: {error}");
            std::process::exit(1);
        }
    }
    #[cfg(not(feature = "tui"))]
    {
        let _ = addr;
        eprintln!("playserver tui requires building with --features tui");
        std::process::exit(1);
    }
}

fn run_config(args: &[String]) {
    let path = pal_server::config::PalConfig::default_path();
    match args.first().map(|s| s.as_str()) {
        Some("set") => {
            let Some(username) = args.get(1) else {
                eprintln!("usage: playserver config set <username>");
                std::process::exit(1);
            };
            let mut config = pal_server::config::PalConfig::load(&path);
            config.username = username.clone();
            if let Err(error) = config.save(&path) {
                eprintln!("failed to save config: {error}");
                std::process::exit(1);
            }
            println!("set username = {username} ({})", path.display());
        }
        Some("show") | None => {
            let config = pal_server::config::PalConfig::load(&path);
            println!("username = {}", config.username);
            println!("path    = {}", path.display());
        }
        Some(other) => {
            eprintln!("unknown config command: {other}");
            std::process::exit(1);
        }
    }
}

fn run_interactive(addr: &str) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    if let Err(error) = runtime.block_on(pal_server::client::run_interactive(addr)) {
        eprintln!("playserver failed: {error}");
        std::process::exit(1);
    }
}
