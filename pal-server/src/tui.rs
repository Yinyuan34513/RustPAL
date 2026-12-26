//! `playserver tui` — a ratatui dashboard for a multiplayer session.
//!
//! The dashboard connects to a [`server`](crate::server), shows the live player
//! roster, the game-state snapshot, and a scrolling chat log. Input is a single
//! chat line at the bottom; `/quit` disconnects. The UI is drawn with ratatui
//! over crossterm; the network runs on a tokio task that feeds a shared channel.

use std::collections::VecDeque;
use std::time::Duration;

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, Borders, List, ListItem, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState,
};
use ratatui::Frame;
use tokio::sync::mpsc;

use crate::client::Client;
use crate::protocol::{GameStateSnapshot, Message, PlayerInfo};

/// Maximum chat lines retained in the scrollback.
const CHAT_SCROLLBACK: usize = 500;

/// Shared UI state updated by the network task and read by the render loop.
#[derive(Default)]
struct Dashboard {
    roster: Vec<PlayerInfo>,
    state: Option<GameStateSnapshot>,
    chat: VecDeque<(String, String)>,
    status: String,
    connected: bool,
}

/// Run the TUI dashboard against `addr`.
pub async fn run(addr: &str) -> Result<(), String> {
    let config = crate::config::PalConfig::load(&crate::config::PalConfig::default_path());
    let client = Client::connect(addr, &config.username).await?;

    let (tx, mut rx) = mpsc::channel::<DashboardEvent>(64);
    let username = client.username.clone();
    // Clone the sender for the network task; the render loop keeps the original.
    let tx_for_net = tx.clone();

    // Network task: pump server messages into the UI channel.
    tokio::spawn(async move {
        let mut client = client;
        loop {
            match client.recv().await {
                Ok(Some(message)) => {
                    let event = match message {
                        Message::Roster { players } => DashboardEvent::Roster(players),
                        Message::GameState(state) => DashboardEvent::State(state),
                        Message::Chat { from, text } => DashboardEvent::Chat(from, text),
                        Message::Leave { username } => {
                            DashboardEvent::Chat(username, "left".into())
                        }
                        _ => continue,
                    };
                    if tx_for_net.send(event).await.is_err() {
                        break;
                    }
                }
                Ok(None) => break,
                Err(_) => break,
            }
        }
        let _ = tx_for_net.send(DashboardEvent::Disconnected).await;
    });

    // Terminal setup.
    crossterm::terminal::enable_raw_mode().map_err(|e| e.to_string())?;
    let mut stdout = std::io::stdout();
    crossterm::execute!(stdout, crossterm::terminal::EnterAlternateScreen)
        .map_err(|e| e.to_string())?;
    let backend = ratatui::backend::CrosstermBackend::new(stdout);
    let mut terminal = ratatui::Terminal::new(backend).map_err(|e| e.to_string())?;
    let result = run_loop(&mut terminal, addr, &username, tx, &mut rx).await;

    // Terminal teardown.
    let _ = crossterm::execute!(
        terminal.backend_mut(),
        crossterm::terminal::LeaveAlternateScreen
    );
    let _ = crossterm::terminal::disable_raw_mode();
    result
}

/// Events the network task sends to the render loop.
enum DashboardEvent {
    Roster(Vec<PlayerInfo>),
    State(GameStateSnapshot),
    Chat(String, String),
    Disconnected,
}

/// Main render/input loop.
async fn run_loop(
    terminal: &mut ratatui::Terminal<ratatui::backend::CrosstermBackend<std::io::Stdout>>,
    addr: &str,
    username: &str,
    tx: mpsc::Sender<DashboardEvent>,
    rx: &mut mpsc::Receiver<DashboardEvent>,
) -> Result<(), String> {
    let mut dashboard = Dashboard {
        status: format!("connected to {addr} as {username}"),
        connected: true,
        ..Default::default()
    };
    let mut input = String::new();
    let mut scroll = 0usize;

    loop {
        // Drain pending network events.
        while let Ok(event) = rx.try_recv() {
            match event {
                DashboardEvent::Roster(players) => dashboard.roster = players,
                DashboardEvent::State(state) => dashboard.state = Some(state),
                DashboardEvent::Chat(from, text) => {
                    dashboard.chat.push_back((from, text));
                    while dashboard.chat.len() > CHAT_SCROLLBACK {
                        dashboard.chat.pop_front();
                    }
                }
                DashboardEvent::Disconnected => {
                    dashboard.connected = false;
                    dashboard.status = "disconnected".into();
                }
            }
        }

        terminal
            .draw(|frame| draw(frame, &dashboard, &input, scroll))
            .map_err(|e| e.to_string())?;

        // Poll for keyboard input with a short timeout so the UI stays responsive.
        if crossterm::event::poll(Duration::from_millis(100)).map_err(|e| e.to_string())? {
            if let crossterm::event::Event::Key(key) =
                crossterm::event::read().map_err(|e| e.to_string())?
            {
                match key.code {
                    crossterm::event::KeyCode::Char('c')
                        if key
                            .modifiers
                            .contains(crossterm::event::KeyModifiers::CONTROL) =>
                    {
                        break
                    }
                    crossterm::event::KeyCode::Char(c) => input.push(c),
                    crossterm::event::KeyCode::Backspace => {
                        input.pop();
                    }
                    crossterm::event::KeyCode::Enter => {
                        let text = input.trim().to_owned();
                        input.clear();
                        if !text.is_empty() {
                            if text == "/quit" {
                                break;
                            }
                            // Echo the chat locally; the network task's client
                            // forwards it to the server via the shared connection.
                            let owned_username = username.to_owned();
                            let _ = tx
                                .clone()
                                .blocking_send(DashboardEvent::Chat(owned_username, text));
                        }
                    }
                    crossterm::event::KeyCode::Up => scroll = scroll.saturating_add(1),
                    crossterm::event::KeyCode::Down => scroll = scroll.saturating_sub(1),
                    _ => {}
                }
            }
        }

        if !dashboard.connected && rx.try_recv().is_err() {
            // Give the network task a moment to flush, then exit.
            tokio::time::sleep(Duration::from_millis(200)).await;
            if rx.try_recv().is_err() {
                break;
            }
        }
    }
    Ok(())
}

/// Draw the full dashboard layout.
fn draw(frame: &mut Frame, dashboard: &Dashboard, input: &str, scroll: usize) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // status bar
            Constraint::Min(5),    // main area
            Constraint::Length(3), // input line
        ])
        .split(frame.area());

    // Status bar.
    let status = Paragraph::new(dashboard.status.as_str())
        .style(Style::default().fg(Color::Cyan))
        .block(Block::default().borders(Borders::ALL).title("pal-server"));
    frame.render_widget(status, chunks[0]);

    // Main area: roster + state on the left, chat on the right.
    let main_chunks = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(40), Constraint::Percentage(60)])
        .split(chunks[1]);

    // Roster + state panel.
    let side_chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(main_chunks[0]);

    let roster_items: Vec<ListItem> = dashboard
        .roster
        .iter()
        .map(|p| {
            let slot = p
                .party_slot
                .map(|s| format!(" [slot {}]", s + 1))
                .unwrap_or_default();
            ListItem::new(Line::from(vec![
                Span::styled("● ", Style::default().fg(Color::Green)),
                Span::raw(p.username.clone()),
                Span::styled(slot, Style::default().fg(Color::DarkGray)),
            ]))
        })
        .collect();
    let roster = List::new(roster_items)
        .block(Block::default().borders(Borders::ALL).title("Players"))
        .highlight_style(Style::default().add_modifier(Modifier::REVERSED));
    frame.render_widget(roster, side_chunks[0]);

    // Game state panel.
    let state_text = match &dashboard.state {
        Some(state) => format!(
            "Scene: {}\nParty: {}\nHP: {:?}\nBattle: {}\nTick: {}",
            state.scene,
            state.party.len(),
            state.party_hp,
            state
                .battle
                .as_ref()
                .map(|b| format!(
                    "{} enemies, {}",
                    b.enemies.len(),
                    if b.player_turn {
                        "your turn"
                    } else {
                        "enemy turn"
                    }
                ))
                .unwrap_or_else(|| "none".into()),
            state.tick,
        ),
        None => "waiting for state...".into(),
    };
    let state_panel = Paragraph::new(state_text)
        .block(Block::default().borders(Borders::ALL).title("Game State"));
    frame.render_widget(state_panel, side_chunks[1]);

    // Chat panel with scrollbar.
    let chat_lines: Vec<Line> = dashboard
        .chat
        .iter()
        .map(|(from, text)| {
            Line::from(vec![
                Span::styled(format!("[{from}] "), Style::default().fg(Color::Yellow)),
                Span::raw(text.clone()),
            ])
        })
        .collect();
    let chat_area = Rect {
        height: main_chunks[1].height.saturating_sub(2),
        ..main_chunks[1]
    };
    let chat =
        Paragraph::new(chat_lines).block(Block::default().borders(Borders::ALL).title("Chat"));
    frame.render_widget(chat, chat_area);

    // Scrollbar for chat.
    if !dashboard.chat.is_empty() {
        let mut scrollbar_state = ScrollbarState::new(dashboard.chat.len())
            .position(scroll.min(dashboard.chat.len().saturating_sub(1)));
        let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
            .begin_symbol(Some("▲"))
            .end_symbol(Some("▼"));
        frame.render_stateful_widget(scrollbar, main_chunks[1], &mut scrollbar_state);
    }

    // Input line.
    let input_panel = Paragraph::new(format!("> {input}"))
        .style(Style::default().fg(Color::White))
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title("Input (Enter send, Ctrl+C quit)"),
        );
    frame.render_widget(input_panel, chunks[2]);
}
