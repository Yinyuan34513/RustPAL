//! TCP binary wire protocol for PAL multiplayer.
//!
//! Every message is a length-prefixed frame: a 4-byte little-endian payload
//! length followed by a `serde_json`-encoded [`Message`]. The length prefix
//! lets the receiver delimit frames on the byte stream without scanning for
//! separators, and JSON payloads keep the protocol debuggable while the design
//! is settling; the transport is still a plain TCP socket.
//!
//! Frame layout (little-endian):
//!
//! ```text
//! +----------------+---------------------+
//! | payload_len: u32 | payload: [u8; len] |
//! +----------------+---------------------+
//! ```

use serde::{Deserialize, Serialize};

/// Maximum accepted payload size (1 MiB) to bound memory on hostile input.
pub const MAX_FRAME_LEN: usize = 1024 * 1024;

/// A single protocol message exchanged between client and server.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Message {
    /// Client -> server: announce a joining player with a display name.
    Join { username: String },
    /// Server -> client: roster confirmation after a join.
    Roster { players: Vec<PlayerInfo> },
    /// Server -> client: a player left.
    Leave { username: String },
    /// Server -> client: an authoritative game-state snapshot.
    GameState(GameStateSnapshot),
    /// Either direction: a chat line.
    Chat { from: String, text: String },
    /// Client -> server: a state-sync request from a specific player.
    SyncRequest { username: String },
    /// Client -> server: request to become the host of a new game session.
    HostJoin { username: String },
    /// Client -> server: request to join an existing hosted game session.
    ClientJoin { username: String },
    /// Server -> client: confirm the caller's role (host or client) and the
    /// current host's username, so the client knows whether to wait for a
    /// host or start hosting.
    SessionRole { is_host: bool, host: Option<String> },
    /// Host -> server: a full `GameSnapshot` (encoded engine state) to sync to
    /// all clients. The server relays it verbatim; clients apply it via
    /// `GameState::restore_snapshot`.
    StateSync { host: String, bytes: Vec<u8> },
    /// Client -> server: a player input action to forward to the host. The
    /// host applies it to its authoritative `GameState`.
    ActionForward { from: String, action: Vec<u8> },
    /// Server -> client: keep-alive / liveness probe.
    Ping,
    /// Server -> client: keep-alive response.
    Pong,
}

/// Public view of a connected player, broadcast in the roster.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlayerInfo {
    pub username: String,
    /// Party role index this player controls, when assigned.
    pub party_slot: Option<u8>,
}

/// Authoritative game-state snapshot the server broadcasts to clients.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct GameStateSnapshot {
    /// Current scene/map number (1-based, matching `Map::load`).
    pub scene: u16,
    /// Party member role indices currently active.
    pub party: Vec<u16>,
    /// Party HP per active slot, parallel to `party`.
    pub party_hp: Vec<u16>,
    /// Active battle, when one is running.
    pub battle: Option<BattleSnapshot>,
    /// Monotonic server tick for ordering snapshots.
    pub tick: u64,
}

/// Minimal battle view carried in a [`GameStateSnapshot`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BattleSnapshot {
    /// Enemy role/object indices currently alive.
    pub enemies: Vec<u16>,
    /// Whether it is the players' input turn.
    pub player_turn: bool,
}

/// Encode a [`Message`] into a length-prefixed frame.
pub fn encode(message: &Message) -> Vec<u8> {
    let payload = serde_json::to_vec(message).expect("Message always serializes");
    let mut frame = Vec::with_capacity(4 + payload.len());
    frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    frame.extend_from_slice(&payload);
    frame
}

/// Decode one [`Message`] from a complete frame payload (without the length prefix).
pub fn decode_payload(payload: &[u8]) -> Result<Message, String> {
    serde_json::from_slice(payload).map_err(|error| error.to_string())
}

/// Read one length-prefixed frame from a byte source, returning the payload.
///
/// Returns `Ok(None)` on a clean end-of-stream between frames. Errors on a
/// truncated header, an oversized length, or a payload shorter than declared.
pub async fn read_frame<R: tokio::io::AsyncReadExt + Unpin>(
    reader: &mut R,
) -> Result<Option<Vec<u8>>, String> {
    let mut len_bytes = [0u8; 4];
    match reader.read_exact(&mut len_bytes).await {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error.to_string()),
    }
    let len = u32::from_le_bytes(len_bytes) as usize;
    if len > MAX_FRAME_LEN {
        return Err(format!("frame too large: {len} bytes"));
    }
    let mut payload = vec![0u8; len];
    reader
        .read_exact(&mut payload)
        .await
        .map_err(|e| e.to_string())?;
    Ok(Some(payload))
}

/// Write one length-prefixed frame to a byte sink.
pub async fn write_frame<W: tokio::io::AsyncWriteExt + Unpin>(
    writer: &mut W,
    message: &Message,
) -> Result<(), String> {
    let frame = encode(message);
    writer.write_all(&frame).await.map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_every_message_variant() {
        let messages = vec![
            Message::Join {
                username: "lixiaoyao".into(),
            },
            Message::Roster {
                players: vec![PlayerInfo {
                    username: "lixiaoyao".into(),
                    party_slot: Some(0),
                }],
            },
            Message::Leave {
                username: "lixiaoyao".into(),
            },
            Message::Chat {
                from: "ali".into(),
                text: "hello".into(),
            },
            Message::GameState(GameStateSnapshot {
                scene: 3,
                party: vec![0, 1],
                party_hp: vec![100, 80],
                battle: Some(BattleSnapshot {
                    enemies: vec![5, 6],
                    player_turn: true,
                }),
                tick: 7,
            }),
            Message::SyncRequest {
                username: "ali".into(),
            },
            Message::HostJoin {
                username: "host".into(),
            },
            Message::ClientJoin {
                username: "client".into(),
            },
            Message::SessionRole {
                is_host: true,
                host: Some("host".into()),
            },
            Message::StateSync {
                host: "host".into(),
                bytes: vec![1, 2, 3, 4],
            },
            Message::ActionForward {
                from: "client".into(),
                action: vec![9, 8, 7],
            },
            Message::Ping,
            Message::Pong,
        ];
        for message in messages {
            let frame = encode(&message);
            let (len_bytes, payload) = frame.split_at(4);
            let len = u32::from_le_bytes(len_bytes.try_into().unwrap()) as usize;
            assert_eq!(len, payload.len());
            assert_eq!(decode_payload(payload).unwrap(), message);
        }
    }

    #[tokio::test]
    async fn frame_io_roundtrips_over_a_socketpair() {
        let (mut client, mut server) = tokio::io::duplex(64);
        let message = Message::Chat {
            from: "ali".into(),
            text: "hi".into(),
        };
        write_frame(&mut client, &message).await.unwrap();
        let payload = read_frame(&mut server).await.unwrap().unwrap();
        assert_eq!(decode_payload(&payload).unwrap(), message);
    }

    #[tokio::test]
    async fn read_frame_returns_none_at_clean_eof() {
        let (client, mut server) = tokio::io::duplex(64);
        drop(client);
        assert!(read_frame(&mut server).await.unwrap().is_none());
    }
}
