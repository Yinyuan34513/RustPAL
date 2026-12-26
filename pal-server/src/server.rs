//! Authoritative multiplayer game-session server.
//!
//! The server owns one [`Session`] shared across all connected clients. Each
//! client is a tokio task that reads framed [`Message`](crate::protocol::Message)s
//! and either updates the session or broadcasts the result to every peer. The
//! session is the single source of truth for party/map/battle state; clients
//! receive [`GameStateSnapshot`](crate::protocol::GameStateSnapshot)s and chat,
//! and never mutate state directly.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;

use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, Mutex};

use crate::protocol::{
    self, BattleSnapshot, GameStateSnapshot, Message, PlayerInfo, MAX_FRAME_LEN,
};

/// Default listen address for `pal-server serve`.
pub const DEFAULT_BIND: &str = "0.0.0.0:7800";

/// A connected player: identity plus its broadcast sender.
struct Player {
    username: String,
    party_slot: Option<u8>,
    tx: broadcast::Sender<Message>,
}

/// Shared authoritative session state.
#[derive(Default)]
pub struct Session {
    players: HashMap<String, Player>,
    /// Current game-state snapshot, updated by the host client.
    state: GameStateSnapshot,
    tick: u64,
    /// Username of the current game host, when a host has claimed the session.
    host: Option<String>,
}

impl Session {
    fn roster(&self) -> Vec<PlayerInfo> {
        let mut players: Vec<_> = self
            .players
            .values()
            .map(|p| PlayerInfo {
                username: p.username.clone(),
                party_slot: p.party_slot,
            })
            .collect();
        players.sort_by(|a, b| a.username.cmp(&b.username));
        players
    }

    fn broadcast_roster(&self) {
        let roster = Message::Roster {
            players: self.roster(),
        };
        for player in self.players.values() {
            let _ = player.tx.send(roster.clone());
        }
    }

    fn broadcast_chat(&self, from: &str, text: &str) {
        let message = Message::Chat {
            from: from.into(),
            text: text.into(),
        };
        for player in self.players.values() {
            let _ = player.tx.send(message.clone());
        }
    }

    fn broadcast_state(&mut self) {
        self.tick = self.tick.wrapping_add(1);
        self.state.tick = self.tick;
        let message = Message::GameState(self.state.clone());
        for player in self.players.values() {
            let _ = player.tx.send(message.clone());
        }
    }

    /// Send a message to one specific player by username.
    fn send_to(&self, username: &str, message: &Message) -> bool {
        self.players
            .get(username)
            .is_some_and(|p| p.tx.send(message.clone()).is_ok())
    }

    /// Broadcast to every player except one (used to relay host->clients).
    fn broadcast_except(&self, except: &str, message: &Message) {
        for (name, player) in &self.players {
            if name != except {
                let _ = player.tx.send(message.clone());
            }
        }
    }

    /// Confirm a player's session role (host or client) and the current host.
    fn send_session_role(&self, username: &str, is_host: bool) {
        let message = Message::SessionRole {
            is_host,
            host: self.host.clone(),
        };
        let _ = self.send_to(username, &message);
    }
}

/// Run the session server, binding `addr` and accepting connections until the
/// process exits.
pub async fn run(addr: &str) -> Result<(), String> {
    let listener = TcpListener::bind(addr).await.map_err(|e| {
        if e.kind() == std::io::ErrorKind::AddrInUse {
            format!(
                "address {addr} already in use; another pal-server is running. \
                 Stop it first (or pass a different port, e.g. `pal-server serve 0.0.0.0:7801`)"
            )
        } else {
            e.to_string()
        }
    })?;
    let actual = listener.local_addr().map_err(|e| e.to_string())?;
    eprintln!("pal-server listening on {actual}");
    let session = Arc::new(Mutex::new(Session::default()));
    let (tx, rx) = broadcast::channel::<Message>(256);

    loop {
        let (stream, peer) = listener.accept().await.map_err(|e| e.to_string())?;
        let session = Arc::clone(&session);
        let tx = tx.clone();
        let mut rx = rx.resubscribe();
        tokio::spawn(async move {
            if let Err(error) = handle_client(stream, peer, session, tx, &mut rx).await {
                eprintln!("client {peer} disconnected: {error}");
            }
        });
    }
}

/// Handle one client connection: read frames, mutate or broadcast the session.
async fn handle_client(
    stream: TcpStream,
    peer: SocketAddr,
    session: Arc<Mutex<Session>>,
    _tx: broadcast::Sender<Message>,
    _rx: &mut broadcast::Receiver<Message>,
) -> Result<(), String> {
    let (mut reader, mut writer) = tokio::io::split(stream);
    // Initial handshake: wait for the first Join frame to claim a username.
    let username = loop {
        let payload = match protocol::read_frame(&mut reader).await? {
            Some(payload) => payload,
            None => return Err("closed before join".into()),
        };
        if payload.len() > MAX_FRAME_LEN {
            return Err("frame too large".into());
        }
        match protocol::decode_payload(&payload)? {
            Message::Join { username } if !username.trim().is_empty() => break username,
            Message::Ping => {
                protocol::write_frame(&mut writer, &Message::Pong).await?;
            }
            other => {
                protocol::write_frame(&mut writer, &other).await?;
            }
        }
    };

    // Register the player and start its broadcast pump.
    let (player_tx, mut player_rx) = broadcast::channel::<Message>(256);
    {
        let mut session = session.lock().await;
        if session.players.contains_key(&username) {
            return Err(format!(
                "username '{username}' already taken; set a unique name with `playserver config set <name>`"
            ));
        }
        let slot = next_party_slot(&session);
        session.players.insert(
            username.clone(),
            Player {
                username: username.clone(),
                party_slot: slot,
                tx: player_tx,
            },
        );
        session.broadcast_roster();
        session.broadcast_state();
    }
    eprintln!("player {username} ({peer}) joined");

    // Pump: forward session broadcasts to this client, and handle client input.
    // Clone the Arc and username so the spawn block can use them independently
    // while the cleanup block below still needs the originals.
    let session_for_pump = Arc::clone(&session);
    let username_for_pump = username.clone();
    let writer_for_pump = writer;
    let join = tokio::spawn(async move {
        let mut writer = writer_for_pump;
        loop {
            tokio::select! {
                received = player_rx.recv() => {
                    match received {
                        Ok(message) => {
                            if protocol::write_frame(&mut writer, &message).await.is_err() {
                                break;
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    }
                }
                payload = protocol::read_frame(&mut reader) => {
                    match payload {
                        Ok(Some(payload)) => {
                            let message = match protocol::decode_payload(&payload) {
                                Ok(message) => message,
                                Err(error) => return Err(error),
                            };
                            handle_input(&session_for_pump, &username_for_pump, &message).await?;
                        }
                        Ok(None) => break,
                        Err(error) => return Err(error),
                    }
                }
            }
        }
        Ok(())
    });

    let result = join.await.map_err(|e| e.to_string())?;
    // Cleanup: remove the player and notify peers. If the departing player was
    // the host, clear the host so the next HostJoin can claim the session.
    {
        let mut session = session.lock().await;
        session.players.remove(&username);
        if session.host.as_deref() == Some(username.as_str()) {
            session.host = None;
        }
        session.broadcast_roster();
    }
    eprintln!("player {username} ({peer}) left");
    let _ = result;
    Ok(())
}

/// Apply one client message to the session or broadcast it.
async fn handle_input(
    session: &Arc<Mutex<Session>>,
    username: &str,
    message: &Message,
) -> Result<(), String> {
    match message {
        Message::Chat { text, .. } => {
            session.lock().await.broadcast_chat(username, text);
        }
        Message::SyncRequest { .. } => {
            // A client asks for the current snapshot; send it directly via the
            // roster broadcast (cheap enough for the roster-sized peer count).
            session.lock().await.broadcast_state();
        }
        Message::GameState(snapshot) => {
            // The host client pushes an authoritative snapshot.
            let mut session = session.lock().await;
            session.state = snapshot.clone();
            session.broadcast_state();
        }
        Message::HostJoin { .. } => {
            // Claim the host role; if already hosted by someone else, reject.
            let mut session = session.lock().await;
            match &session.host {
                Some(host) if host != username => {
                    let role = Message::SessionRole {
                        is_host: false,
                        host: Some(host.clone()),
                    };
                    let _ = session.send_to(username, &role);
                }
                _ => {
                    session.host = Some(username.into());
                    session.send_session_role(username, true);
                    session.broadcast_roster();
                }
            }
        }
        Message::ClientJoin { .. } => {
            // Join as a client; confirm role and current host.
            let session = session.lock().await;
            session.send_session_role(username, false);
        }
        Message::StateSync { host, bytes } => {
            // Relay the host's encoded GameSnapshot to every non-host client.
            let session = session.lock().await;
            if session.host.as_deref() == Some(host.as_str()) {
                session.broadcast_except(
                    host,
                    &Message::StateSync {
                        host: host.clone(),
                        bytes: bytes.clone(),
                    },
                );
            }
        }
        Message::ActionForward { from, action } => {
            // Forward a client's input action to the host.
            let session = session.lock().await;
            if let Some(host) = session.host.clone() {
                let _ = session.send_to(
                    &host,
                    &Message::ActionForward {
                        from: from.clone(),
                        action: action.clone(),
                    },
                );
            }
        }
        Message::Ping => {}
        _ => {}
    }
    Ok(())
}

/// Pick the lowest unused party slot (0..3), or `None` when full.
fn next_party_slot(session: &Session) -> Option<u8> {
    (0..4u8).find(|slot| {
        !session
            .players
            .values()
            .any(|p| p.party_slot == Some(*slot))
    })
}

/// Build an empty snapshot for a fresh session (scene 1, no battle).
pub fn initial_state() -> GameStateSnapshot {
    GameStateSnapshot {
        scene: 1,
        party: vec![],
        party_hp: vec![],
        battle: None,
        tick: 0,
    }
}

/// Convenience: a battle snapshot with no enemies and the players' turn.
#[allow(dead_code)]
fn placeholder_battle() -> BattleSnapshot {
    BattleSnapshot {
        enemies: vec![],
        player_turn: true,
    }
}
