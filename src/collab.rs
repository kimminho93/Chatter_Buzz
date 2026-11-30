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

use std::collections::BTreeMap;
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
    #[serde(rename = "engineBuild")]
    pub engine_build: String,
    pub now: f64,
    pub settings: Settings,
    pub workspace: Workspace,
    pub history: Option<History>,
    pub usage: Usage,
    pub agents: Vec<Agent>,
    pub next: Next,
    pub roles: Option<Roles>,
    pub running: Option<Job>,
    pub queue: Vec<Job>,
    pub jobs: Vec<Job>,
    pub gemini: GeminiActivity,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct HistorySummaryLast {
    pub prompt: String,
    pub verdict: String,
    pub status: String,
    pub at: f64,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct HistorySummary {
    pub count: u32,
    pub last: HistorySummaryLast,
    pub since: f64,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct History {
    pub summary: Option<HistorySummary>,
    pub file: String,
    pub gitignored: Option<bool>,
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
    /// Models of any other agent, keyed by agent id.
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl Models {
    #[cfg(test)]
    pub fn get(&self, id: &str) -> &str {
        match id {
            "claude" => &self.claude,
            "gemini" => &self.gemini,
            _ => self
                .extra
                .get(id)
                .and_then(serde_json::Value::as_str)
                .unwrap_or(""),
        }
    }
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
    /// Every other field: usage of further agents (Codex, Cursor, …) keyed by
    /// agent id, plus bookkeeping such as `at`. Kept raw so an unexpected
    /// field never makes the whole state unreadable.
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl Usage {
    /// Usage of any agent by id; `None` when the engine sent nothing for it.
    pub fn get(&self, id: &str) -> Option<AgentUsage> {
        match id {
            "claude" => Some(self.claude.clone()),
            "gemini" => Some(self.gemini.clone()),
            _ => self
                .extra
                .get(id)
                .filter(|value| value.is_object())
                .and_then(|value| serde_json::from_value(value.clone()).ok()),
        }
    }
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

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(default)]
pub struct Agent {
    pub id: String,
    pub name: String,
    /// The engine can run this agent (CLI runner exists). Older engines only
    /// sent runnable agents and no such field, hence the `true` default.
    pub supported: bool,
    pub bin: bool,
    pub model: String,
    pub problem: String,
    /// Running a job for this center.
    pub busy: bool,
    /// Running work started outside this center (Gemini only).
    pub external: bool,
    pub today: Today,
    pub headroom: Option<f64>,
    #[serde(rename = "canContinueSolo")]
    pub can_continue_solo: bool,
    #[serde(rename = "canContinueCollab")]
    pub can_continue_collab: bool,
}

impl Default for Agent {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            supported: true,
            bin: false,
            model: String::new(),
            problem: String::new(),
            busy: false,
            external: false,
            today: Today::default(),
            headroom: None,
            can_continue_solo: false,
            can_continue_collab: false,
        }
    }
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
pub struct Roles {
    pub director: Option<String>,
    pub worker: String,
    pub solo: bool,
    pub reason: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Job {
    pub id: String,
    pub at: f64,
    pub prompt: String,
    pub target: String,
    pub scope: String,
    pub worker: String,
    pub from: String,
    pub status: String,
    pub role: String,
    pub phase: String,
    pub round: u32,
    pub verdict: String,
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
    pub past: bool,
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

    /// Every known job grouped by thread, oldest thread first and oldest job
    /// first within each thread. Running and queued jobs are included, with
    /// their live state taking precedence over the history copy.
    pub fn threads(&self) -> Vec<(String, Vec<&Job>)> {
        let mut seen = std::collections::HashSet::new();
        let mut jobs: Vec<&Job> = self
            .running
            .iter()
            .chain(self.queue.iter())
            .chain(self.jobs.iter().rev())
            .filter(|job| seen.insert(job.id.as_str()))
            .collect();
        jobs.sort_by(|a, b| a.at.total_cmp(&b.at));
        let mut groups: Vec<(String, Vec<&Job>)> = Vec::new();
        let mut index: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
        for job in jobs {
            let tid = if job.thread.is_empty() {
                job.id.as_str()
            } else {
                job.thread.as_str()
            };
            if let Some(&pos) = index.get(tid) {
                groups[pos].1.push(job);
            } else {
                index.insert(tid, groups.len());
                groups.push((tid.to_owned(), vec![job]));
            }
        }
        groups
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

#[allow(
    clippy::disallowed_methods,
    reason = "loopback-only HTTP client for the local collaboration engine"
)]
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

/* ---------------- control (dashboard) ---------------- */

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct ModelList {
    pub claude: Vec<ModelInfo>,
    pub gemini: Vec<ModelInfo>,
    pub error: String,
    /// Model lists of any other agent, keyed by agent id.
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl ModelList {
    pub fn get(&self, id: &str) -> Vec<ModelInfo> {
        match id {
            "claude" => self.claude.clone(),
            "gemini" => self.gemini.clone(),
            _ => self
                .extra
                .get(id)
                .filter(|value| value.is_array())
                .and_then(|value| serde_json::from_value(value.clone()).ok())
                .unwrap_or_default(),
        }
    }
}

pub fn fetch_models(connection: &Connection, timeout: Duration) -> Option<ModelList> {
    let url = format!("http://127.0.0.1:{}/api/models", connection.port);
    let mut response = http_agent(timeout).get(&url).call().ok()?;
    if response.status().as_u16() != 200 {
        return None;
    }
    response.body_mut().read_json().ok()
}

/// Why a control request failed, in words the dashboard can show as is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ControlError {
    /// The engine is off or did not answer.
    Unreachable,
    /// The engine refused the request and said why (already in Korean).
    Rejected(String),
}

/// Send an authenticated request to the running engine.
pub fn post(
    path: &str,
    body: &serde_json::Value,
    timeout: Duration,
) -> Result<serde_json::Value, ControlError> {
    let connection = read_connection().ok_or(ControlError::Unreachable)?;
    post_to(&connection, path, body, timeout)
}

fn post_to(
    connection: &Connection,
    path: &str,
    body: &serde_json::Value,
    timeout: Duration,
) -> Result<serde_json::Value, ControlError> {
    let url = format!("http://127.0.0.1:{}{path}", connection.port);
    let mut response = http_agent(timeout)
        .post(&url)
        .header("X-Collab-Token", &connection.token)
        .send_json(body)
        .map_err(|_| ControlError::Unreachable)?;
    let status = response.status().as_u16();
    let value: serde_json::Value = response
        .body_mut()
        .read_json()
        .unwrap_or(serde_json::Value::Null);
    if status == 200 {
        return Ok(value);
    }
    let reason = value
        .get("error")
        .and_then(|error| error.as_str())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("HTTP {status}"));
    Err(ControlError::Rejected(reason))
}

/* ---------------- starting the engine ---------------- */

/// The engine ships inside the executable so the widget can start the exact
/// version it was built with, wherever the repository lives.
const ENGINE_SERVER: &str = include_str!("../collab-engine/server.js");
const ENGINE_PAGE: &str = include_str!("../collab-engine/page.html");
const FIRST_PORT: u16 = 8787;
const LAST_PORT: u16 = 8799;

fn fnv1a_32(bytes: &[u8]) -> String {
    let mut hash: u32 = 0x811c_9dc5;
    for &byte in bytes {
        hash ^= u32::from(byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    format!("{hash:08x}")
}

/// 내장된 `server.js` 바이트의 FNV-1a 32비트 식별값(8자리 소문자 16진수).
pub fn bundled_engine_build() -> String {
    fnv1a_32(ENGINE_SERVER.as_bytes())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StartError {
    /// Node.js is not installed or not on PATH.
    NodeMissing,
    /// Every port from 8787 to 8799 is taken.
    NoFreePort,
    /// Writing the engine files or launching the process failed.
    Failed(String),
}

/// How the Node.js installation flow was started when `node` could not be found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeInstallLaunch {
    /// Launched `winget install OpenJS.NodeJS.LTS` in a console window.
    Winget,
    /// Opened the official Node.js download page in the default browser.
    Browser,
}

const NODE_DOWNLOAD_URL: &str = "https://nodejs.org/en/download";
const NODE_WINGET_ID: &str = "OpenJS.NodeJS.LTS";

fn standard_node_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    for var in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(root) = std::env::var_os(var) {
            candidates.push(PathBuf::from(root).join("nodejs").join("node.exe"));
        }
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        candidates.push(
            PathBuf::from(local)
                .join("Programs")
                .join("nodejs")
                .join("node.exe"),
        );
    }
    candidates
}

fn command_succeeds(program: &str, arg: &str) -> bool {
    let mut command = std::process::Command::new(program);
    command
        .arg(arg)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command.status().is_ok_and(|status| status.success())
}

/// Locate `node` on `PATH` first, then fall back to standard Windows install
/// folders so a freshly installed Node.js works without restarting the app.
pub fn find_node_executable() -> Option<PathBuf> {
    if command_succeeds("node", "--version") {
        return Some(PathBuf::from("node"));
    }
    standard_node_candidates()
        .into_iter()
        .find(|path| path.is_file())
}

fn node_winget_install_command() -> String {
    format!(
        "winget install --id {NODE_WINGET_ID} --exact --source winget --accept-package-agreements --accept-source-agreements"
    )
}

/// Start installing Node.js when it is missing: prefer WinGet in a visible
/// console window, and fall back to opening the official download page.
pub fn launch_node_installer() -> Result<NodeInstallLaunch, String> {
    if command_succeeds("winget", "--version") {
        let mut command = std::process::Command::new("powershell.exe");
        command
            .arg("-NoLogo")
            .arg("-NoExit")
            .arg("-Command")
            .arg(node_winget_install_command());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
            command.creation_flags(CREATE_NEW_CONSOLE);
        }
        if command.spawn().is_ok() {
            return Ok(NodeInstallLaunch::Winget);
        }
    }

    if crate::native_interop::open_web_url(None, NODE_DOWNLOAD_URL) {
        return Ok(NodeInstallLaunch::Browser);
    }

    Err("Unable to launch Node.js installation.".to_owned())
}

/// 협업·단일 사용에서 직접 실행할 수 있는 AI CLI 도구.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CliTool {
    Claude,
    Codex,
    Gemini,
}

impl CliTool {
    pub fn from_agent_id(id: &str) -> Option<Self> {
        match id {
            "claude" => Some(Self::Claude),
            "codex" => Some(Self::Codex),
            "gemini" => Some(Self::Gemini),
            _ => None,
        }
    }

    pub fn from_provider(provider: crate::providers::ProviderId) -> Option<Self> {
        match provider {
            crate::providers::ProviderId::Claude => Some(Self::Claude),
            crate::providers::ProviderId::Codex => Some(Self::Codex),
            crate::providers::ProviderId::Antigravity => Some(Self::Gemini),
            _ => None,
        }
    }
}

/// CLI 설치·로그인 실행 결과.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CliLaunchKind {
    /// 이미 설치된 CLI의 로그인 콘솔 창을 열었음.
    LoginConsole,
    /// 미설치 CLI의 자동 설치 + 로그인 콘솔 창을 열었음.
    InstallAndLoginConsole,
    /// 공식 설치 안내 페이지를 브라우저로 열었음.
    DownloadPage,
}

const ANTIGRAVITY_DOWNLOAD_URL: &str = "https://antigravity.google/";

fn find_on_path(names: &[&str]) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        for name in names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn find_npm_executable() -> Option<PathBuf> {
    if let Some(found) = find_on_path(&["npm.cmd", "npm.exe", "npm"]) {
        return Some(found);
    }
    for var in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(root) = std::env::var_os(var) {
            let candidate = PathBuf::from(root).join("nodejs").join("npm.cmd");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let candidate = PathBuf::from(local)
            .join("Programs")
            .join("nodejs")
            .join("npm.cmd");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// 프로세스를 띄우지 않고 PATH와 표준 설치 경로만으로 AI CLI 실행 파일을 찾는다.
pub fn find_cli_executable(tool: CliTool) -> Option<PathBuf> {
    match tool {
        CliTool::Claude => {
            if let Some(env_bin) = std::env::var_os("CLAUDE_BIN") {
                let path = PathBuf::from(env_bin);
                if path.is_file() {
                    return Some(path);
                }
            }
            if let Some(found) = find_on_path(&["claude.exe", "claude.cmd", "claude"]) {
                return Some(found);
            }
            if let Some(home) = std::env::var_os("USERPROFILE") {
                let candidate = PathBuf::from(home)
                    .join(".local")
                    .join("bin")
                    .join("claude.exe");
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
            None
        }
        CliTool::Codex => {
            if let Some(env_bin) = std::env::var_os("CODEX_BIN") {
                let path = PathBuf::from(env_bin);
                if path.is_file() {
                    return Some(path);
                }
            }
            if let Some(found) = find_on_path(&["codex.cmd", "codex.exe", "codex"]) {
                return Some(found);
            }
            if let Some(appdata) = std::env::var_os("APPDATA") {
                for name in ["codex.cmd", "codex.exe"] {
                    let candidate = PathBuf::from(&appdata).join("npm").join(name);
                    if candidate.is_file() {
                        return Some(candidate);
                    }
                }
            }
            if let Some(home) = std::env::var_os("USERPROFILE") {
                let candidate = PathBuf::from(home)
                    .join(".local")
                    .join("bin")
                    .join("codex.exe");
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
            None
        }
        CliTool::Gemini => {
            if let Some(found) = find_on_path(&["agy.exe", "agy.cmd", "agy"]) {
                return Some(found);
            }
            if let Some(local) = std::env::var_os("LOCALAPPDATA") {
                let candidate = PathBuf::from(local).join("agy").join("bin").join("agy.exe");
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
            if let Some(home) = std::env::var_os("USERPROFILE") {
                let candidate = PathBuf::from(home)
                    .join(".gemini")
                    .join("bin")
                    .join("agy.exe");
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
            None
        }
    }
}

fn ps_single_quoted(path: &std::path::Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', "''"))
}

fn cli_login_script(tool: CliTool, exe: &std::path::Path) -> String {
    let quoted = ps_single_quoted(exe);
    match tool {
        CliTool::Claude => {
            format!("Write-Host 'Claude Code가 열리면 /login 을 입력해 로그인하세요.'; & {quoted}")
        }
        CliTool::Codex => {
            format!("Write-Host '브라우저에서 OpenAI(ChatGPT) 계정으로 로그인하세요.'; & {quoted} login")
        }
        CliTool::Gemini => {
            format!("Write-Host 'Antigravity(Gemini) 로그인을 진행합니다.'; & {quoted} auth login")
        }
    }
}

fn cli_install_script(tool: CliTool, npm: Option<&std::path::Path>) -> Option<String> {
    match tool {
        CliTool::Claude => Some(
            "Write-Host 'Claude Code를 설치합니다...'; irm https://claude.ai/install.ps1 | iex; $env:PATH = \"$env:USERPROFILE\\.local\\bin;$env:PATH\"; Write-Host '설치가 끝나면 /login 을 입력해 로그인하세요.'; claude".to_owned(),
        ),
        CliTool::Codex => {
            if let Some(npm_path) = npm {
                let quoted = ps_single_quoted(npm_path);
                Some(format!(
                    "Write-Host 'OpenAI Codex CLI를 설치합니다...'; & {quoted} install -g @openai/codex; $env:PATH = \"$env:APPDATA\\npm;$env:PATH\"; Write-Host '설치가 완료되었습니다. 브라우저에서 로그인하세요.'; codex login"
                ))
            } else {
                Some(format!(
                    "Write-Host 'Node.js LTS와 OpenAI Codex CLI를 순서대로 설치합니다...'; {}; $env:PATH = \"$env:ProgramFiles\\nodejs;$env:APPDATA\\npm;$env:PATH\"; npm install -g @openai/codex; codex login",
                    node_winget_install_command()
                ))
            }
        }
        CliTool::Gemini => None,
    }
}

fn spawn_powershell_console(script: &str) -> Result<(), String> {
    let mut command = std::process::Command::new("powershell.exe");
    command
        .arg("-NoLogo")
        .arg("-NoExit")
        .arg("-Command")
        .arg(script);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
        command.creation_flags(CREATE_NEW_CONSOLE);
    }
    command
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("Unable to open console: {error}"))
}

/// AI CLI가 설치되어 있으면 로그인 콘솔을, 미설치 상태면 자동 설치 + 로그인 콘솔(또는 다운로드 페이지)을 연다.
pub fn launch_cli_setup_or_login(tool: CliTool) -> Result<CliLaunchKind, String> {
    if let Some(exe) = find_cli_executable(tool) {
        spawn_powershell_console(&cli_login_script(tool, &exe))?;
        return Ok(CliLaunchKind::LoginConsole);
    }
    let npm = find_npm_executable();
    if let Some(script) = cli_install_script(tool, npm.as_deref()) {
        spawn_powershell_console(&script)?;
        return Ok(CliLaunchKind::InstallAndLoginConsole);
    }
    if crate::native_interop::open_web_url(None, ANTIGRAVITY_DOWNLOAD_URL) {
        return Ok(CliLaunchKind::DownloadPage);
    }
    Err("Unable to launch CLI installation.".to_owned())
}

fn engine_dir() -> PathBuf {
    data_dir().join("engine")
}

/// Write the bundled engine to `%APPDATA%\…\collab\engine\`, rewriting a file
/// only when it differs. Returns the path of `server.js`.
pub fn install_engine() -> std::io::Result<PathBuf> {
    let dir = engine_dir();
    std::fs::create_dir_all(&dir)?;
    for (name, content) in [("server.js", ENGINE_SERVER), ("page.html", ENGINE_PAGE)] {
        let path = dir.join(name);
        if std::fs::read_to_string(&path).ok().as_deref() != Some(content) {
            std::fs::write(&path, content)?;
        }
    }
    Ok(dir.join("server.js"))
}

fn free_port() -> Option<u16> {
    (FIRST_PORT..=LAST_PORT).find(|port| std::net::TcpListener::bind(("127.0.0.1", *port)).is_ok())
}

/// Start the engine in the background with no console window. It keeps
/// running after the dashboard closes; `/api/shutdown` stops it.
pub fn start_engine() -> Result<(), StartError> {
    let node = find_node_executable().ok_or(StartError::NodeMissing)?;
    let server = install_engine().map_err(|error| StartError::Failed(error.to_string()))?;
    let port = free_port().ok_or(StartError::NoFreePort)?;
    let log = std::fs::File::create(data_dir().join("engine.log"))
        .map_err(|error| StartError::Failed(error.to_string()))?;
    let log_err = log
        .try_clone()
        .map_err(|error| StartError::Failed(error.to_string()))?;
    let mut command = std::process::Command::new(node);
    command
        .arg(&server)
        .env("COLLAB_PORT", port.to_string())
        .current_dir(engine_dir())
        .stdin(std::process::Stdio::null())
        .stdout(log)
        .stderr(log_err);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // A hidden console of its own, so Ctrl+C in some other console never reaches it.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        command.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
    }
    match command.spawn() {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Err(StartError::NodeMissing),
        Err(error) => Err(StartError::Failed(error.to_string())),
    }
}

/* ---------------- taskbar indicator ---------------- */

/// Map a collaboration engine agent id to the taskbar widget's provider key.
pub fn provider_key_for_agent(agent: &str) -> Option<&'static str> {
    match agent.trim().to_ascii_lowercase().as_str() {
        "claude" => Some("claude"),
        "gemini" => Some("antigravity"),
        "codex" => Some("codex"),
        "cursor" => Some("cursor"),
        "grok" => Some("grok"),
        "copilot" => Some("copilot"),
        "opencode" => Some("opencode"),
        _ => None,
    }
}

/// The few facts the taskbar widget shows. Kept `Copy` so it can ride on
/// `ThemeRuntime`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CollabIndicator {
    pub connected: bool,
    pub claude_busy: bool,
    pub gemini_busy: bool,
    /// Widget provider key of the AI currently working, if any.
    pub working: Option<&'static str>,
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
        let busy = |id: &str| {
            state
                .agent(id)
                .is_some_and(|agent| agent.busy || agent.external)
        };
        let working = state
            .running
            .as_ref()
            .and_then(|job| provider_key_for_agent(&job.agent))
            .or_else(|| {
                state
                    .agents
                    .iter()
                    .filter(|agent| agent.busy)
                    .find_map(|agent| provider_key_for_agent(&agent.id))
            })
            .or_else(|| {
                state
                    .agents
                    .iter()
                    .filter(|agent| agent.external)
                    .find_map(|agent| provider_key_for_agent(&agent.id))
            });
        Self {
            connected: true,
            claude_busy: busy("claude"),
            gemini_busy: busy("gemini"),
            working,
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
        self.connected && (self.working.is_some() || self.claude_busy || self.gemini_busy)
    }

    /// Seconds the running job has taken so far.
    pub fn elapsed_secs(self, now_unix_ms: f64) -> f64 {
        if self.started_unix_ms > 0.0 && self.running() {
            ((now_unix_ms - self.started_unix_ms) / 1000.0)
                .max(0.0)
                .floor()
        } else {
            0.0
        }
    }
}

static INDICATOR: Mutex<CollabIndicator> = Mutex::new(CollabIndicator {
    connected: false,
    claude_busy: false,
    gemini_busy: false,
    working: None,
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
        "history": {
            "summary": {"count": 2, "last": {"prompt": "done", "verdict": "pass", "status": "done", "at": 1795840000000}, "since": 1795830000000},
            "file": ".collab/history.jsonl",
            "gitignored": false
        },
        "usage": {"fresh": true, "at": 1, "claude": {"headroom": 22, "session": {"used": 78, "resetsAt": 1795860000000}, "weekly": {"used": 12.5, "resetsAt": 0}},
                  "gemini": {"headroom": null, "session": null, "weekly": null}},
        "agents": [
            {"id": "claude", "name": "Claude", "bin": true, "model": "", "problem": "", "busy": false, "today": {"tokens": 1000, "runs": 2, "cost": 0.1}, "headroom": 22, "canContinue": true},
            {"id": "gemini", "name": "Gemini", "bin": true, "model": "gemini-4-neon-high", "problem": "", "busy": false, "external": true, "today": {"tokens": 5, "runs": 1, "cost": 0}, "headroom": null}
        ],
        "next": {"agent": "gemini", "reason": "r", "basis": "usage"},
        "roles": {"director": "claude", "worker": "gemini", "solo": false, "reason": "Claude 22% · Gemini 80% 남음 → Gemini가 작업, Claude가 지시"},
        "running": {"id": "j2", "at": 20, "prompt": "b", "from": "claude", "status": "running", "role": "worker", "phase": "work", "round": 1, "verdict": "", "agent": "gemini", "started": 1795849990000, "thread": "j1", "files": []},
        "queue": [{"id": "j3", "at": 30, "prompt": "c", "status": "queued", "thread": "j3"}],
        "jobs": [
            {"id": "j0", "at": 5, "prompt": "old", "status": "done", "agent": "claude", "past": true},
            {"id": "j4", "at": 8, "prompt": "done", "from": "gemini", "status": "done", "role": "director", "phase": "review", "round": 0, "verdict": "pass", "agent": "claude", "thread": "j4", "past": true},
            {"id": "j1", "at": 10, "prompt": "a", "from": "user", "status": "done", "role": "director", "phase": "plan", "round": 0, "verdict": "", "agent": "claude", "handoff": "gemini", "thread": "j1", "past": false},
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
        assert!(
            state.agents.is_empty()
                && state.running.is_none()
                && state.roles.is_none()
                && state.history.is_none()
                && !state.workspace.ok
        );
    }

    #[test]
    fn parses_agents_beyond_claude_and_gemini() {
        let state: EngineState = serde_json::from_str(
            r#"{
                "settings": {"mode": "auto", "models": {"claude": "", "gemini": "g", "codex": "gpt-x"}},
                "usage": {"fresh": true, "at": 1795850000000,
                          "claude": {"headroom": 40},
                          "gemini": {"headroom": 60},
                          "codex": {"headroom": 70, "session": {"used": 30, "resetsAt": 0}, "weekly": null},
                          "cursor": {"headroom": null, "session": null, "weekly": null}},
                "agents": [
                    {"id": "claude", "name": "Claude", "supported": true, "bin": true},
                    {"id": "codex", "name": "Codex", "supported": false, "problem": "협업 CLI 미지원", "headroom": 70}
                ]
            }"#,
        )
        .unwrap();
        let codex = state.usage.get("codex").unwrap();
        assert_eq!(codex.headroom, Some(70.0));
        assert_eq!(codex.session.as_ref().unwrap().used, 30.0);
        assert_eq!(state.usage.get("cursor").unwrap().headroom, None);
        assert_eq!(state.usage.get("claude").unwrap().headroom, Some(40.0));
        assert!(state.usage.get("grok").is_none());
        // Bookkeeping fields are kept but never read as an agent.
        assert!(state.usage.get("at").is_none());
        assert_eq!(state.settings.models.get("codex"), "gpt-x");
        assert_eq!(state.settings.models.get("gemini"), "g");
        assert!(state.agent("claude").unwrap().supported);
        let codex_agent = state.agent("codex").unwrap();
        assert!(!codex_agent.supported);
        assert_eq!(codex_agent.problem, "협업 CLI 미지원");

        // Engines from before this field only listed runnable agents.
        let old: EngineState = serde_json::from_str(STATE).unwrap();
        assert!(old.agents.iter().all(|agent| agent.supported));

        let models: ModelList = serde_json::from_str(
            r#"{"claude": [{"id": "", "name": "d"}], "gemini": [], "error": "", "codex": [{"id": "gpt-x", "name": "GPT X"}]}"#,
        )
        .unwrap();
        assert_eq!(models.get("codex")[0].id, "gpt-x");
        assert_eq!(models.get("claude").len(), 1);
        assert!(models.get("cursor").is_empty());
    }

    #[test]
    fn parses_history_and_past_flags() {
        let state: EngineState = serde_json::from_str(STATE).unwrap();
        let history = state.history.as_ref().unwrap();
        assert_eq!(history.file, ".collab/history.jsonl");
        assert_eq!(history.gitignored, Some(false));
        let summary = history.summary.as_ref().unwrap();
        assert_eq!(summary.count, 2);
        assert_eq!(summary.since, 1795830000000.0);
        assert_eq!(summary.last.prompt, "done");
        assert_eq!(summary.last.verdict, "pass");
        assert_eq!(summary.last.status, "done");
        assert_eq!(summary.last.at, 1795840000000.0);

        assert!(state.jobs.iter().find(|job| job.id == "j0").unwrap().past);
        assert!(state.jobs.iter().find(|job| job.id == "j4").unwrap().past);
        assert!(!state.jobs.iter().find(|job| job.id == "j1").unwrap().past);
        assert!(!state.jobs.iter().find(|job| job.id == "j2").unwrap().past);

        let gitignored_null: EngineState = serde_json::from_str(
            r#"{"history": {"summary": null, "file": ".collab/history.jsonl", "gitignored": null}}"#,
        )
        .unwrap();
        let h_null = gitignored_null.history.as_ref().unwrap();
        assert!(h_null.summary.is_none());
        assert_eq!(h_null.gitignored, None);

        let gitignored_false: EngineState = serde_json::from_str(
            r#"{"history": {"summary": null, "file": ".collab/history.jsonl", "gitignored": false}}"#,
        )
        .unwrap();
        assert_eq!(
            gitignored_false.history.as_ref().unwrap().gitignored,
            Some(false)
        );

        let gitignored_true: EngineState = serde_json::from_str(
            r#"{"history": {"summary": null, "file": ".collab/history.jsonl", "gitignored": true}}"#,
        )
        .unwrap();
        assert_eq!(
            gitignored_true.history.as_ref().unwrap().gitignored,
            Some(true)
        );

        let no_history: EngineState = serde_json::from_str(r#"{"history": null}"#).unwrap();
        assert!(no_history.history.is_none());
    }

    #[test]
    fn parses_roles_and_job_phase_fields() {
        let state: EngineState = serde_json::from_str(STATE).unwrap();
        let roles = state.roles.as_ref().unwrap();
        assert_eq!(roles.director.as_deref(), Some("claude"));
        assert_eq!(roles.worker, "gemini");
        assert!(!roles.solo);
        assert!(roles.reason.contains("Gemini가 작업"));

        let running = state.running.as_ref().unwrap();
        assert_eq!(running.role, "worker");
        assert_eq!(running.phase, "work");
        assert_eq!(running.round, 1);
        assert!(running.verdict.is_empty());

        let review = state.jobs.iter().find(|job| job.id == "j4").unwrap();
        assert_eq!(review.role, "director");
        assert_eq!(review.phase, "review");
        assert_eq!(review.round, 0);
        assert_eq!(review.verdict, "pass");

        let legacy = state.jobs.iter().find(|job| job.id == "j0").unwrap();
        assert!(
            legacy.role.is_empty()
                && legacy.phase.is_empty()
                && legacy.round == 0
                && legacy.verdict.is_empty()
        );

        let solo: EngineState = serde_json::from_str(
            r#"{"roles": {"director": null, "worker": "gemini", "solo": true, "reason": "Claude 사용 불가 → Gemini 단독"}}"#,
        )
        .unwrap();
        let solo_roles = solo.roles.as_ref().unwrap();
        assert!(solo_roles.director.is_none());
        assert_eq!(solo_roles.worker, "gemini");
        assert!(solo_roles.solo);

        let manual: EngineState = serde_json::from_str(r#"{"roles": null}"#).unwrap();
        assert!(manual.roles.is_none());
    }

    #[test]
    fn threads_group_chronologically_and_merge_live_jobs_over_history() {
        let state: EngineState = serde_json::from_str(STATE).unwrap();
        let threads = state.threads();
        let ids: Vec<&str> = threads.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, ["j0", "j4", "j1", "j3"]);

        // Jobs written before threads existed are their own thread.
        assert_eq!(threads[0].1.len(), 1);
        assert_eq!(threads[0].1[0].id, "j0");

        // Multi-step thread is ordered by `at`, and the live running copy wins over the stale history copy.
        let j1_jobs = &threads[2].1;
        assert_eq!(
            j1_jobs
                .iter()
                .map(|job| job.id.as_str())
                .collect::<Vec<_>>(),
            ["j1", "j2"]
        );
        assert_eq!(
            j1_jobs[1].status, "running",
            "the live copy wins over the stale history line"
        );

        // Queued job is included in its own thread.
        assert_eq!(threads[3].1.len(), 1);
        assert_eq!(threads[3].1[0].status, "queued");
    }

    #[test]
    fn provider_key_for_agent_maps_known_agents() {
        for (agent, expected) in [
            ("claude", Some("claude")),
            ("gemini", Some("antigravity")),
            ("codex", Some("codex")),
            ("cursor", Some("cursor")),
            ("grok", Some("grok")),
            ("copilot", Some("copilot")),
            ("opencode", Some("opencode")),
            ("Claude", Some("claude")),
            ("antigravity", None),
            ("unknown", None),
            ("", None),
        ] {
            assert_eq!(provider_key_for_agent(agent), expected, "{agent}");
        }
    }

    #[test]
    fn indicator_working_prefers_running_then_busy_then_external_and_none_when_off() {
        // Running job beats both busy and external agents.
        let running_wins: EngineState = serde_json::from_str(
            r#"{
                "agents": [
                    {"id": "gemini", "busy": false, "external": true},
                    {"id": "codex", "busy": true, "external": false}
                ],
                "running": {"id": "j1", "agent": "claude", "started": 1000}
            }"#,
        )
        .unwrap();
        let indicator =
            CollabIndicator::from_status(&CollabStatus::Connected(Box::new(running_wins)));
        assert_eq!(indicator.working, Some("claude"));
        assert!(indicator.running());

        // Busy agent beats external agent when no running job is set.
        let busy_wins: EngineState = serde_json::from_str(
            r#"{
                "agents": [
                    {"id": "gemini", "busy": false, "external": true},
                    {"id": "codex", "busy": true, "external": false}
                ]
            }"#,
        )
        .unwrap();
        let indicator = CollabIndicator::from_status(&CollabStatus::Connected(Box::new(busy_wins)));
        assert_eq!(indicator.working, Some("codex"));
        assert!(indicator.running());

        // External agent is used when nothing is running or busy.
        let external_only: EngineState = serde_json::from_str(
            r#"{
                "agents": [
                    {"id": "claude", "busy": false, "external": false},
                    {"id": "gemini", "busy": false, "external": true}
                ]
            }"#,
        )
        .unwrap();
        let indicator =
            CollabIndicator::from_status(&CollabStatus::Connected(Box::new(external_only)));
        assert_eq!(indicator.working, Some("antigravity"));
        assert!(indicator.running());

        // Connected with nobody working is idle.
        let idle = CollabIndicator::from_status(&CollabStatus::Connected(Box::default()));
        assert!(idle.connected);
        assert_eq!(idle.working, None);
        assert!(!idle.running());

        // Off or unreachable reports None.
        for status in [CollabStatus::Off, CollabStatus::Unreachable] {
            let off = CollabIndicator::from_status(&status);
            assert!(!off.connected);
            assert_eq!(off.working, None);
            assert!(!off.running());
        }
    }

    #[test]
    fn indicator_reports_who_is_working() {
        let state: EngineState = serde_json::from_str(STATE).unwrap();
        let indicator = CollabIndicator::from_status(&CollabStatus::Connected(Box::new(state)));
        assert!(indicator.connected && indicator.gemini_busy && !indicator.claude_busy);
        assert_eq!(indicator.working, Some("antigravity"));
        assert_eq!(indicator.queue, 1);
        assert_eq!(indicator.elapsed_secs(1795850000000.0), 10.0);
        for status in [CollabStatus::Off, CollabStatus::Unreachable] {
            let off = CollabIndicator::from_status(&status);
            assert!(!off.connected && !off.running());
            assert_eq!(off.working, None);
            assert_eq!(off.elapsed_secs(1795850000000.0), 0.0);
        }
    }

    #[test]
    fn fnv1a_32_matches_known_vectors() {
        assert_eq!(fnv1a_32(b""), "811c9dc5");
        assert_eq!(fnv1a_32(b"a"), "e40c292c");
        let build = bundled_engine_build();
        assert_eq!(build.len(), 8);
        assert!(build
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
    }

    #[test]
    fn connection_file_parsing() {
        assert_eq!(
            parse_connection("\u{feff}{\"version\":1,\"port\":8787,\"token\":\"ab\",\"pid\":4}"),
            Some(Connection {
                port: 8787,
                token: "ab".into(),
                pid: 4
            })
        );
        assert_eq!(parse_connection("{\"port\":0,\"token\":\"ab\"}"), None);
        assert_eq!(parse_connection("not json"), None);
    }

    /// Drives a real engine (the bundled copy, in a temporary data folder) through
    /// the same calls the dashboard buttons make. Skipped when Node.js is missing.
    #[test]
    fn dashboard_controls_work_against_a_real_engine() {
        if std::process::Command::new("node")
            .arg("--version")
            .output()
            .is_err()
        {
            eprintln!("node not found; skipping");
            return;
        }
        let root = std::env::temp_dir().join(format!("ccum-collab-test-{}", std::process::id()));
        let data = root.join("data");
        let workspace = root.join("work");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(root.join("server.js"), ENGINE_SERVER).unwrap();
        std::fs::write(root.join("page.html"), ENGINE_PAGE).unwrap();
        let port = free_port().expect("a free port");
        let mut engine = std::process::Command::new("node")
            .arg(root.join("server.js"))
            .env("COLLAB_PORT", port.to_string())
            .env("COLLAB_DATA_DIR", &data)
            .env("COLLAB_WORKSPACE", "")
            // Never read the real user's widget settings/usage: missing files mean Claude+Gemini.
            .env("COLLAB_APP_SETTINGS", data.join("app-settings.json"))
            .env("COLLAB_USAGE_CACHE", data.join("usage-cache.json"))
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let mut connection = None;
        for _ in 0..100 {
            std::thread::sleep(Duration::from_millis(100));
            connection = std::fs::read_to_string(data.join("connection.json"))
                .ok()
                .and_then(|text| parse_connection(&text));
            if connection.is_some() {
                break;
            }
        }
        let connection = connection.expect("engine wrote connection.json");
        let timeout = Duration::from_secs(5);

        // Mode and model changes, as the segmented control and model picker send them.
        let saved = post_to(
            &connection,
            "/api/settings",
            &serde_json::json!({ "mode": "gemini" }),
            timeout,
        )
        .unwrap();
        assert_eq!(saved["mode"], "gemini");
        let saved = post_to(
            &connection,
            "/api/settings",
            &serde_json::json!({ "models": { "claude": "claude-haiku-5-5" } }),
            timeout,
        )
        .unwrap();
        assert_eq!(saved["models"]["claude"], "claude-haiku-5-5");
        // Folder picker result.
        let folder = workspace.display().to_string();
        let saved = post_to(
            &connection,
            "/api/settings",
            &serde_json::json!({ "workspace": folder }),
            timeout,
        )
        .unwrap();
        assert!(saved["workspace"]
            .as_str()
            .is_some_and(|path| !path.is_empty()));
        // A refused change comes back with the engine's own reason.
        let refused = post_to(
            &connection,
            "/api/settings",
            &serde_json::json!({ "workspace": "relative" }),
            timeout,
        );
        assert!(matches!(refused, Err(ControlError::Rejected(reason)) if !reason.is_empty()));
        // A request without the token is refused by the engine.
        let stranger = Connection {
            token: "0".repeat(32),
            ..connection.clone()
        };
        assert!(matches!(
            post_to(&stranger, "/api/stop", &serde_json::json!({}), timeout),
            Err(ControlError::Rejected(_))
        ));
        // The state reflects the changes.
        let state = fetch_state(&connection, timeout).expect("state");
        assert_eq!(state.engine_build, bundled_engine_build());
        assert_eq!(state.settings.mode, "gemini");
        assert!(state.workspace.ok);
        assert_eq!(state.agent("claude").unwrap().model, "claude-haiku-5-5");
        // Stop with nothing running is harmless.
        let stopped = post_to(&connection, "/api/stop", &serde_json::json!({}), timeout).unwrap();
        assert_eq!(stopped["stopped"], false);
        // Turn off removes the connection file.
        post_to(
            &connection,
            "/api/shutdown",
            &serde_json::json!({}),
            timeout,
        )
        .unwrap();
        for _ in 0..50 {
            if !data.join("connection.json").exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(!data.join("connection.json").exists());
        let _ = engine.wait();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn unreachable_engine_is_reported_without_blocking() {
        // Port 9 (discard) on loopback is closed on a normal machine.
        let started = std::time::Instant::now();
        let connection = Connection {
            port: 9,
            token: String::new(),
            pid: 0,
        };
        assert!(fetch_state(&connection, Duration::from_millis(300)).is_none());
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn node_installer_targets_lts_package_and_standard_windows_paths() {
        let command = node_winget_install_command();
        assert!(command.contains("OpenJS.NodeJS.LTS"));
        assert!(command.contains("--accept-package-agreements"));
        assert!(command.contains("--accept-source-agreements"));

        let candidates = standard_node_candidates();
        assert!(candidates
            .iter()
            .any(|path| path.ends_with("nodejs\\node.exe")));
    }

    #[test]
    fn cli_login_and_install_commands_are_well_formed() {
        let codex_login =
            cli_login_script(CliTool::Codex, std::path::Path::new(r"C:\a'b\codex.cmd"));
        assert!(codex_login.contains("'C:\\a''b\\codex.cmd' login"));

        let codex_install = cli_install_script(
            CliTool::Codex,
            Some(std::path::Path::new(r"C:\Program Files\nodejs\npm.cmd")),
        )
        .expect("codex install script");
        assert!(codex_install.contains("install -g @openai/codex"));
        assert!(codex_install.contains("codex login"));

        let codex_install_no_npm = cli_install_script(CliTool::Codex, None).expect("winget script");
        assert!(codex_install_no_npm.contains("OpenJS.NodeJS.LTS"));
        assert!(codex_install_no_npm.contains("@openai/codex"));

        let claude_install = cli_install_script(CliTool::Claude, None).expect("claude script");
        assert!(claude_install.contains("claude.ai/install.ps1"));
        assert!(cli_install_script(CliTool::Gemini, None).is_none());
    }
}
