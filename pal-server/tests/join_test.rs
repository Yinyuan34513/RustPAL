//! Integration test: join_game_session against a live pal-server.
use std::net::SocketAddr;
use tokio::net::TcpListener;

#[tokio::test]
async fn join_game_session_times_out_when_server_sends_roster_first() {
    // Bind a port, spawn a minimal server that accepts + sends Join/Join ack,
    // then call join_game_session and observe whether it times out.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = listener.local_addr().unwrap();
    // Spawn the real pal-server session logic is complex; instead simulate the
    // exact message order the real server sends: Roster, GameState, then SessionRole.
    tokio::spawn(async move {
        if let Ok((mut stream, _)) = listener.accept().await {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            // Read the Join frame
            let mut len = [0u8; 4];
            let _ = stream.read_exact(&mut len).await;
            let n = u32::from_le_bytes(len) as usize;
            let mut payload = vec![0u8; n];
            let _ = stream.read_exact(&mut payload).await;
            // Send Roster first (like the real server does on join)
            let roster = pal_server::protocol::encode(&pal_server::protocol::Message::Roster {
                players: vec![],
            });
            let _ = stream.write_all(&roster).await;
            // Send GameState
            let state = pal_server::protocol::encode(&pal_server::protocol::Message::GameState(
                pal_server::protocol::GameStateSnapshot::default(),
            ));
            let _ = stream.write_all(&state).await;
            // Finally SessionRole
            let role = pal_server::protocol::encode(&pal_server::protocol::Message::SessionRole {
                is_host: true,
                host: Some("testjoin".into()),
            });
            let _ = stream.write_all(&role).await;
            // Keep alive briefly
            tokio::time::sleep(tokio::time::Duration::from_secs(2)).await;
        }
    });
    // join_game_session should drain Roster/GameState and find SessionRole.
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        pal_server::client::join_game_session(&addr.to_string(), "testjoin", true),
    )
    .await;
    match result {
        Ok(Ok((_, info))) => {
            assert!(info.is_host);
            println!("PASS: got SessionRole is_host={}", info.is_host);
        }
        Ok(Err(e)) => {
            println!("FAIL (err): {e}");
            panic!("join_game_session failed: {e}");
        }
        Err(_) => {
            println!("FAIL: timed out");
            panic!("join_game_session timed out");
        }
    }
}
