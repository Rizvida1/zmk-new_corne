//! Microsoft Teams (new Teams) local "third-party app API".
//!
//! Teams runs a WebSocket server on 127.0.0.1:8124 when
//! Settings > Privacy > Third-party app API is turned on. Nothing leaves the PC.
//! The first time you are in a meeting, Teams asks to allow "zmk-hid-host";
//! after that the token in teams-token.txt reconnects without asking.

use std::io::ErrorKind;
use std::net::{SocketAddr, TcpStream};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use tungstenite::{Message, WebSocket};

use crate::config::app_dir;
use crate::status::{self, TeamsState};

static ACTIONS: OnceLock<Mutex<Option<Sender<String>>>> = OnceLock::new();

fn token_path() -> std::path::PathBuf {
    app_dir().join("teams-token.txt")
}

/// Asks Teams to run an action such as "toggle-mute". False if not connected.
pub fn send_action(action: &str) -> bool {
    if let Some(sender) = ACTIONS.get().and_then(|m| m.lock().ok()).and_then(|g| g.clone()) {
        return sender.send(action.to_string()).is_ok();
    }
    false
}

pub fn is_connected() -> bool {
    status::with(|s| s.teams.is_some())
}

fn set_api_state(text: &str) {
    status::with(|s| s.teams_api = text.to_string());
}

fn run_session(actions: &Receiver<String>) -> Result<(), String> {
    let token = std::fs::read_to_string(token_path()).unwrap_or_default().trim().to_string();
    let url = format!(
        "ws://127.0.0.1:8124?token={}&protocol-version=2.0.0&manufacturer=zmk&device=corne&app=zmk-hid-host&app-version=1.0",
        token
    );
    let addr: SocketAddr = "127.0.0.1:8124".parse().unwrap();
    let stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).map_err(|e| format!("not reachable ({})", e.kind()))?;
    let (mut ws, _) = tungstenite::client(url.as_str(), stream).map_err(|e| format!("handshake failed: {}", e))?;
    ws.get_ref().set_read_timeout(Some(Duration::from_millis(300))).ok();
    tracing::info!("Teams: connected to local API");
    set_api_state(if token.is_empty() { "connected, not paired yet" } else { "connected" });
    status::with(|s| s.teams = Some(TeamsState { in_meeting: false, muted: false }));

    let mut request_id = 1u32;
    let mut pair_requested = false;

    loop {
        while let Ok(action) = actions.try_recv() {
            send(&mut ws, &action, &mut request_id)?;
        }

        match ws.read() {
            Ok(Message::Text(text)) => {
                let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) else { continue };
                tracing::debug!("Teams: {}", text);

                if let Some(new_token) = json.get("tokenRefresh").and_then(|t| t.as_str()) {
                    let _ = std::fs::write(token_path(), new_token);
                    tracing::info!("Teams: paired, token saved");
                    set_api_state("connected");
                }

                if let Some(update) = json.get("meetingUpdate") {
                    let state = &update["meetingState"];
                    let teams = TeamsState {
                        in_meeting: state["isInMeeting"].as_bool().unwrap_or(false),
                        muted: state["isMuted"].as_bool().unwrap_or(false),
                    };
                    status::with(|s| {
                        if s.teams != Some(teams) {
                            tracing::info!("Teams: in meeting {}, muted {}", teams.in_meeting, teams.muted);
                        }
                        s.teams = Some(teams);
                    });

                    // Pairing is only possible during a meeting. Ask once per connection.
                    let can_pair = update["meetingPermissions"]["canPair"].as_bool().unwrap_or(false);
                    let paired = std::fs::metadata(token_path()).map(|m| m.len() > 0).unwrap_or(false);
                    if can_pair && !paired && !pair_requested {
                        pair_requested = true;
                        tracing::info!("Teams: asking to pair - click Allow in Teams");
                        send(&mut ws, "pair", &mut request_id)?;
                    }
                }
            }
            Ok(Message::Close(_)) => return Err("closed by Teams".into()),
            Ok(_) => {}
            Err(tungstenite::Error::Io(e)) if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::TimedOut => {}
            Err(e) => return Err(format!("{}", e)),
        }
    }
}

fn send(ws: &mut WebSocket<TcpStream>, action: &str, request_id: &mut u32) -> Result<(), String> {
    let msg = serde_json::json!({ "action": action, "parameters": {}, "requestId": *request_id });
    *request_id += 1;
    ws.send(Message::Text(msg.to_string().into())).map_err(|e| format!("send failed: {}", e))
}

pub fn spawn() {
    let (sender, receiver) = channel::<String>();
    let _ = ACTIONS.set(Mutex::new(Some(sender)));
    std::thread::spawn(move || {
        let mut last_error = String::new();
        loop {
            if let Err(e) = run_session(&receiver) {
                if e != last_error {
                    tracing::info!("Teams: {}", e);
                    last_error = e.clone();
                }
                set_api_state(&format!("off ({})", e));
            }
            status::with(|s| s.teams = None);
            // Drop actions queued while disconnected.
            while receiver.try_recv().is_ok() {}
            std::thread::sleep(Duration::from_secs(15));
        }
    });
}
