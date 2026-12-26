//! Multiplayer client connection and interactive console.
//!
//! [`Client`] wraps a TCP connection to a [`server`](crate::server) and exposes
//! async `send`/`recv` helpers over the [`protocol`](crate::protocol) frames.
//! [`run_interactive`] drives a plain stdin/stdout chat console; the `playserver
//! tui` dashboard builds on the same [`Client`].

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::TcpStream;

use crate::protocol::{self, Message};

/// Default server address when none is given on the command line.
pub const DEFAULT_SERVER: &str = "127.0.0.1:7800";

/// A connected multiplayer client.
pub struct Client {
    reader: tokio::io::ReadHalf<TcpStream>,
    writer: tokio::io::WriteHalf<TcpStream>,
    pub username: String,
}

impl Client {
    /// Connect to `addr`, send [`Message::Join`], and return the client.
    pub async fn connect(addr: &str, username: &str) -> Result<Self, String> {
        let stream = TcpStream::connect(addr).await.map_err(|e| e.to_string())?;
        let (reader, writer) = tokio::io::split(stream);
        let mut client = Self {
            reader,
            writer,
            username: username.into(),
        };
        client
            .send(&Message::Join {
                username: username.into(),
            })
            .await?;
        Ok(client)
    }

    /// Claim the host role for a new game session.
    pub async fn host_join(&mut self) -> Result<(), String> {
        self.send(&Message::HostJoin {
            username: self.username.clone(),
        })
        .await
    }

    /// Join an existing hosted game session as a client.
    pub async fn client_join(&mut self) -> Result<(), String> {
        self.send(&Message::ClientJoin {
            username: self.username.clone(),
        })
        .await
    }

    /// Push an encoded `GameSnapshot` to sync the authoritative state to peers.
    pub async fn state_sync(&mut self, bytes: Vec<u8>) -> Result<(), String> {
        self.send(&Message::StateSync {
            host: self.username.clone(),
            bytes,
        })
        .await
    }

    /// Forward a player input action to the host.
    pub async fn action_forward(&mut self, action: Vec<u8>) -> Result<(), String> {
        self.send(&Message::ActionForward {
            from: self.username.clone(),
            action,
        })
        .await
    }

    /// Send one framed message.
    pub async fn send(&mut self, message: &Message) -> Result<(), String> {
        protocol::write_frame(&mut self.writer, message).await
    }

    /// Receive the next framed message, or `None` at clean end-of-stream.
    pub async fn recv(&mut self) -> Result<Option<Message>, String> {
        let payload = match protocol::read_frame(&mut self.reader).await? {
            Some(payload) => payload,
            None => return Ok(None),
        };
        Ok(Some(protocol::decode_payload(&payload)?))
    }
}

/// Result of joining a game session: whether this client is the host and who
/// the current host is.
#[derive(Debug, Clone, PartialEq)]
pub struct GameSessionInfo {
    pub is_host: bool,
    pub host: Option<String>,
}

/// Connect to `addr` and join a game session, returning the client and its
/// confirmed role. Sends [`Message::HostJoin`] when `host` is true, otherwise
/// [`Message::ClientJoin`], then waits for the server's [`Message::SessionRole`]
/// confirmation (with a short timeout so a missing server does not hang).
pub async fn join_game_session(
    addr: &str,
    username: &str,
    host: bool,
) -> Result<(Client, GameSessionInfo), String> {
    let mut client = Client::connect(addr, username).await?;
    if host {
        client.host_join().await?;
    } else {
        client.client_join().await?;
    }
    // Wait for the SessionRole confirmation.
    let deadline = tokio::time::Instant::now() + tokio::time::Duration::from_secs(5);
    loop {
        if tokio::time::Instant::now() >= deadline {
            return Err("timed out waiting for session role".into());
        }
        match client.recv().await? {
            Some(Message::SessionRole { is_host, host }) => {
                return Ok((client, GameSessionInfo { is_host, host }));
            }
            Some(_) => continue,
            None => return Err("server closed before session role".into()),
        }
    }
}

/// Run a plain stdin/stdout interactive chat console against `addr`.
///
/// Type a line and press Enter to chat; `/quit` or EOF disconnects. Server
/// messages (roster, chat, state) print as they arrive. When the server is not
/// reachable, prints a hint to start `pal-server serve` first and exits cleanly
/// rather than surfacing a raw OS error.
pub async fn run_interactive(addr: &str) -> Result<(), String> {
    let config = crate::config::PalConfig::load(&crate::config::PalConfig::default_path());
    let mut client = match Client::connect(addr, &config.username).await {
        Ok(client) => client,
        Err(error) => {
            eprintln!("could not connect to {addr}: {error}");
            eprintln!("hint: start a server first with `pal-server serve`,");
            eprintln!("      then run `playserver` again to join.");
            eprintln!("      set a unique username with `playserver config set <name>`");
            eprintln!("      if another player already uses yours.");
            return Ok(());
        }
    };
    println!("connected to {addr} as {}", client.username);
    println!("type a message and press Enter; /quit to disconnect");

    let mut stdin = BufReader::new(tokio::io::stdin());
    let mut line = String::new();
    loop {
        tokio::select! {
            received = client.recv() => {
                match received {
                    Ok(Some(Message::Chat { from, text })) => println!("[{from}] {text}"),
                    Ok(Some(Message::Roster { players })) => {
                        let names: Vec<_> = players.iter().map(|p| p.username.as_str()).collect();
                        println!("players: {}", names.join(", "));
                    }
                    Ok(Some(Message::GameState(state))) => {
                        println!("[state] scene {} tick {}", state.scene, state.tick);
                    }
                    Ok(Some(_)) => {}
                    Ok(None) => {
                        println!("disconnected");
                        break;
                    }
                    Err(error) => return Err(error),
                }
            }
            read = stdin.read_line(&mut line) => {
                if read.unwrap_or(0) == 0 {
                    break;
                }
                let text = line.trim().to_owned();
                line.clear();
                if text.is_empty() {
                    continue;
                }
                if text == "/quit" {
                    break;
                }
                client
                    .send(&Message::Chat {
                        from: client.username.clone(),
                        text,
                    })
                    .await?;
            }
        }
    }
    Ok(())
}
