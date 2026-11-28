//! Reads the Claude ↔ Gemini collaboration engine (`collab-engine/server.js`).
//!
//! The engine is a separate Node process. It publishes its port and request
//! token in `%APPDATA%\ClaudeCodeUsageMonitor\collab\connection.json` and
//! serves its state at `GET /api/state` on 127.0.0.1. The widget and the
//! dashboard (a separate `--studio` process) both read it through this module.
//!
//! Nothing here may block the widget's UI thread: requests run on their own
//! threads with a short timeout, and an engine that is off, slow or answers
//! garbage is reported as off rather than as an error.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Deserialize;

/// Request timeout used by the taskbar watcher. The engine answers from memory,
/// so anything slower means it is wedged or gone.
pub const WATCH_TIMEOUT: Duration = Duration::from_millis(800);
const WATCH_INTERVAL_IDLE: Duration = Duration::from_secs(5);
const WATCH_INTERVAL_BUSY: Duration = Duration::from_secs(3);

pub fn data_dir() -> PathBuf {
    crate::app_settings::app_data_directory().join("collab")
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Connection {
    pub port: u16,
    pub token: String,
    #[serde(default)]
    pub pid: u32,
}

pub fn read_connection() -> Option<Connection> {
    let text = std::fs::read_to_string(data_dir().join("connection.json")).ok()?;
    parse_connection(&text)
}

fn parse_connection(text: &str) -> Option<Connection> {
    let connection: Connection = serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
    (connection.port != 0).then_some(connection)
}

/* ---------------- /api/state ---------------- */

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct EngineState {
    pub now: f64,
    pub settings: Settings,
    pub workspace: Workspace,
    pub usage: Usage,
    pub agents: Vec<Agent>,
    pub next: Next,
    pub running: Option<Job>,
    pub queue: Vec<Job>,
    pub jobs: Vec<Job>,
    pub gemini: GeminiActivity,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub mode: String,
    pub models: Models,
    pub workspace: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Models {
    pub claude: String,
    pub gemini: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Workspace {
    pub path: String,
    pub name: String,
    pub ok: bool,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Usage {
    pub fresh: bool,
    pub claude: AgentUsage,
    pub gemini: AgentUsage,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct AgentUsage {
    pub headroom: Option<f64>,
    pub session: Option<UsageWindow>,
    pub weekly: Option<UsageWindow>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct UsageWindow {
    pub used: f64,
    #[serde(rename = "resetsAt")]
    pub resets_at: f64,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Agent {
    pub id: String,
    pub name: String,
    pub bin: bool,
    pub model: String,
    pub problem: String,
    /// Running a job for this center.
    pub busy: bool,
    /// Running work started outside this center (Gemini only).
    pub external: bool,
    pub today: Today,
    pub headroom: Option<f64>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Today {
    pub tokens: f64,
    pub runs: f64,
    pub cost: f64,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Next {
    pub agent: String,
    pub reason: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Job {
    pub id: String,
    pub at: f64,
    pub prompt: String,
    pub target: String,
    pub from: String,
    pub status: String,
    pub agent: String,
    pub model: String,
    pub reason: String,
    pub reply: String,
    pub error: String,
    pub weighted: f64,
    pub cost: f64,
    pub files: Vec<String>,
    pub started: f64,
    pub ended: f64,
    pub handoff: String,
    pub thread: String,
    pub depth: u32,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct GeminiActivity {
    /// Antigravity CLI processes running a prompt; -1 when the count failed.
    pub running: i64,
    pub brain: Option<Brain>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Brain {
    pub id: String,
    pub mtime: f64,
    pub feed: Vec<FeedItem>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct FeedItem {
    pub at: f64,
    pub kind: String,
    pub text: String,
}

impl EngineState {
    pub fn agent(&self, id: &str) -> Option<&Agent> {
        self.agents.iter().find(|agent| agent.id == id)
    }

    /// The job the conversation view should open on: the running one, else
    /// the newest finished one. Its whole thread is shown.
    pub fn focus_thread(&self) -> Option<&str> {
        self.running
            .as_ref()
            .or_else(|| self.jobs.iter().max_by(|a, b| a.at.total_cmp(&b.at)))
            .map(|job| {
                if job.thread.is_empty() {
                    job.id.as_str()
                } else {
                    job.thread.as_str()
                }
            })
    }

    /// Every known job in `thread`, oldest first. Running and queued jobs are
    /// included, with their live state taking precedence over the history copy.
    pub fn thread_jobs(&self, thread: &str) -> Vec<&Job> {
        let mut seen = std::collections::HashSet::new();
        let mut jobs: Vec<&Job> = self
            .running
            .iter()
            .chain(self.queue.iter())
            .chain(self.jobs.iter().rev())
            .filter(|job| job.thread == thread || (job.thread.is_empty() && job.id == thread))
            .filter(|job| seen.insert(job.id.as_str()))
            .collect();
        jobs.sort_by(|a, b| a.at.total_cmp(&b.at));
        jobs
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum CollabStatus {
    /// No connection file: the engine is not running.
    Off,
    /// A connection file exists but the engine did not answer. Usually a file
    /// left behind by a forced shutdown.
    Unreachable,
    Connected(Box<EngineState>),
}

fn http_agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .build()
        .into()
}

pub fn fetch_state(connection: &Connection, timeout: Duration) -> Option<EngineState> {
    let url = format!("http://127.0.0.1:{}/api/state", connection.port);
    let mut response = http_agent(timeout).get(&url).call().ok()?;
    if response.status().as_u16() != 200 {
        return None;
    }
    response
        .body_mut()
        .with_config()
        .limit(16 * 1024 * 1024)
        .read_json()
        .ok()
}

pub fn read_status(timeout: Duration) -> CollabStatus {
    match read_connection() {
        None => CollabStatus::Off,
        Some(connection) => match fetch_state(&connection, timeout) {
            Some(state) => CollabStatus::Connected(Box::new(state)),
            None => CollabStatus::Unreachable,
        },
    }
}

/* ---------------- taskbar indicator ---------------- */

/// The few facts the taskbar widget shows. Kept `Copy` so it can ride on
/// `ThemeRuntime`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CollabIndicator {
    pub connected: bool,
    pub claude_busy: bool,
    pub gemini_busy: bool,
    pub queue: u32,
    /// When the running job started, Unix milliseconds; 0 when unknown.
    pub started_unix_ms: f64,
}

impl CollabIndicator {
    pub fn from_status(status: &CollabStatus) -> Self {
        let CollabStatus::Connected(state) = status else {
            return Self::default();
        };
        // Work started outside the center still lights the taskbar: it is real
        // work spending the same quota.
        let busy = |id: &str| state.agent(id).is_some_and(|agent| agent.busy || agent.external);
        Self {
            connected: true,
            claude_busy: busy("claude"),
            gemini_busy: busy("gemini"),
            queue: state.queue.len().min(u32::MAX as usize) as u32,
            started_unix_ms: state
                .running
                .as_ref()
                .map(|job| job.started)
                .filter(|started| *started > 0.0)
                .unwrap_or(0.0),
        }
    }

    pub fn running(self) -> bool {
        self.claude_busy || self.gemini_busy
    }

    /// Seconds the running job has taken so far.
    pub fn elapsed_secs(self, now_unix_ms: f64) -> f64 {
        if self.started_unix_ms > 0.0 && self.running() {
            ((now_unix_ms - self.started_unix_ms) / 1000.0).max(0.0).floor()
        } else {
            0.0
        }
    }
}

static INDICATOR: Mutex<CollabIndicator> = Mutex::new(CollabIndicator {
    connected: false,
    claude_busy: false,
    gemini_busy: false,
    queue: 0,
    started_unix_ms: 0.0,
});

pub fn indicator() -> CollabIndicator {
    *INDICATOR.lock().unwrap_or_else(|error| error.into_inner())
}

/// Store a new reading; true when the taskbar should redraw.
fn store_indicator(next: CollabIndicator) -> bool {
    let mut current = INDICATOR.lock().unwrap_or_else(|error| error.into_inner());
    let changed = *current != next;
    *current = next;
    changed
}

pub fn now_unix_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

/// Watch the engine for the taskbar widget. `on_change` runs on the watcher
/// thread whenever what the widget shows changes; it should only post a
/// message to the UI thread.
pub fn spawn_widget_watcher(on_change: impl Fn() + Send + 'static) {
    std::thread::Builder::new()
        .name("collab-watch".into())
        .spawn(move || loop {
            let next = CollabIndicator::from_status(&read_status(WATCH_TIMEOUT));
            if store_indicator(next) {
                on_change();
            }
            std::thread::sleep(if next.running() {
                WATCH_INTERVAL_BUSY
            } else {
                WATCH_INTERVAL_IDLE
            });
        })
        .ok();
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATE: &str = r#"{
        "version": 1, "now": 1795850000000,
        "settings": {"mode": "auto", "models": {"claude": "", "gemini": "gemini-4-neon-high"}, "workspace": "C:\\p"},
        "workspace": {"path": "C:\\p", "name": "p", "ok": true},
        "usage": {"fresh": true, "at": 1, "claude": {"headroom": 22, "session": {"used": 78, "resetsAt": 1795860000000}, "weekly": {"used": 12.5, "resetsAt": 0}},
                  "gemini": {"headroom": null, "session": null, "weekly": null}},
        "agents": [
            {"id": "claude", "name": "Claude", "bin": true, "model": "", "problem": "", "busy": false, "today": {"tokens": 1000, "runs": 2, "cost": 0.1}, "headroom": 22, "canContinue": true},
            {"id": "gemini", "name": "Gemini", "bin": true, "model": "gemini-4-neon-high", "problem": "", "busy": false, "external": true, "today": {"tokens": 5, "runs": 1, "cost": 0}, "headroom": null}
        ],
        "next": {"agent": "gemini", "reason": "r", "basis": "usage"},
        "running": {"id": "j2", "at": 20, "prompt": "b", "status": "running", "agent": "gemini", "started": 1795849990000, "thread": "j1", "files": []},
        "queue": [{"id": "j3", "at": 30, "prompt": "c", "status": "queued", "thread": "j3"}],
        "jobs": [
            {"id": "j0", "at": 5, "prompt": "old", "status": "done", "agent": "claude"},
            {"id": "j1", "at": 10, "prompt": "a", "status": "done", "agent": "claude", "handoff": "gemini", "thread": "j1"},
            {"id": "j2", "at": 20, "prompt": "b", "status": "queued", "thread": "j1"}
        ],
        "gemini": {"running": 1, "brain": {"id": "x", "mtime": 1, "feed": [{"at": 1, "kind": "tool", "text": "파일 읽기"}]}},
        "unknown": {"ignored": true}
    }"#;

    #[test]
    fn parses_engine_state_and_ignores_unknown_fields() {
        let state: EngineState = serde_json::from_str(STATE).unwrap();
        assert!(state.workspace.ok);
        assert_eq!(state.usage.claude.headroom, Some(22.0));
        assert_eq!(state.usage.claude.session.as_ref().unwrap().used, 78.0);
        assert!(state.usage.gemini.session.is_none());
        assert_eq!(state.agent("gemini").unwrap().model, "gemini-4-neon-high");
        assert_eq!(state.gemini.brain.as_ref().unwrap().feed.len(), 1);
    }

    #[test]
    fn missing_fields_fall_back_to_defaults() {
        let state: EngineState = serde_json::from_str("{}").unwrap();
        assert!(state.agents.is_empty() && state.running.is_none() && !state.workspace.ok);
    }

    #[test]
    fn thread_view_merges_live_jobs_over_history() {
        let state: EngineState = serde_json::from_str(STATE).unwrap();
        assert_eq!(state.focus_thread(), Some("j1"));
        let jobs = state.thread_jobs("j1");
        assert_eq!(jobs.iter().map(|job| job.id.as_str()).collect::<Vec<_>>(), ["j1", "j2"]);
        assert_eq!(jobs[1].status, "running", "the live copy wins over the stale history line");
        // Jobs written before threads existed are their own thread.
        assert_eq!(state.thread_jobs("j0").len(), 1);
    }

    #[test]
    fn indicator_reports_who_is_working() {
        let state: EngineState = serde_json::from_str(STATE).unwrap();
        let indicator = CollabIndicator::from_status(&CollabStatus::Connected(Box::new(state)));
        assert!(indicator.connected && indicator.gemini_busy && !indicator.claude_busy);
        assert_eq!(indicator.queue, 1);
        assert_eq!(indicator.elapsed_secs(1795850000000.0), 10.0);
        for status in [CollabStatus::Off, CollabStatus::Unreachable] {
            let off = CollabIndicator::from_status(&status);
            assert!(!off.connected && !off.running());
            assert_eq!(off.elapsed_secs(1795850000000.0), 0.0);
        }
    }

    #[test]
    fn connection_file_parsing() {
        assert_eq!(
            parse_connection("\u{feff}{\"version\":1,\"port\":8787,\"token\":\"ab\",\"pid\":4}"),
            Some(Connection { port: 8787, token: "ab".into(), pid: 4 })
        );
        assert_eq!(parse_connection("{\"port\":0,\"token\":\"ab\"}"), None);
        assert_eq!(parse_connection("not json"), None);
    }

    #[test]
    fn unreachable_engine_is_reported_without_blocking() {
        // Port 9 (discard) on loopback is closed on a normal machine.
        let started = std::time::Instant::now();
        let connection = Connection { port: 9, token: String::new(), pid: 0 };
        assert!(fetch_state(&connection, Duration::from_millis(300)).is_none());
        assert!(started.elapsed() < Duration::from_secs(3));
    }
}
