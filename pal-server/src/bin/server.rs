//! `pal-server` — runs the authoritative multiplayer game-session server.
//!
//! Usage:
//!   pal-server serve [addr]     # listen on addr (default 0.0.0.0:7800)
//!   pal-server                  # same as `serve` with the default address

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let addr = match args.first() {
        Some(arg) if arg == "serve" => args
            .get(1)
            .cloned()
            .unwrap_or_else(|| pal_server::server::DEFAULT_BIND.into()),
        Some(arg) if !arg.starts_with('-') => arg.clone(),
        _ => pal_server::server::DEFAULT_BIND.into(),
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    if let Err(error) = runtime.block_on(pal_server::server::run(&addr)) {
        eprintln!("pal-server failed: {error}");
        std::process::exit(1);
    }
}
