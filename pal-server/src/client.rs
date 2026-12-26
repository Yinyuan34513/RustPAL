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

/// Run a plain stdin/stdout interactive chat console against `addr`.
///
/// Type a line and press Enter to chat; `/quit` or EOF disconnects. Server
/// messages (roster, chat, state) print as they arrive.
pub async fn run_interactive(addr: &str) -> Result<(), String> {
    let config = crate::config::PalConfig::load(&crate::config::PalConfig::default_path());
    let mut client = Client::connect(addr, &config.username).await?;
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
