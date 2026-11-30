//! Collaboration page (Option A): compact top header with folder picker,
//! live status and AI usage pills (opening a popover for detailed usage,
//! models, and health), full-width scrollable conversation history across
//! threads with collapsible past project history, and a bottom-pinned composer.
//!
//! Engine state is fetched on a worker thread once a second while the page is
//! open, and every control request runs on its own worker thread, so a slow or
//! missing engine never stalls the dashboard.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};

use super::*;
use crate::collab::{
    CollabStatus, ControlError, EngineState, HistorySummary, HistorySummaryLast, Job, ModelList,
    NodeInstallLaunch, StartError,
};
use crate::ui::theme::{danger, success};

const REFRESH_EVERY: Duration = Duration::from_secs(1);
const FETCH_TIMEOUT: Duration = Duration::from_millis(1500);
const CONTROL_TIMEOUT: Duration = Duration::from_secs(5);
const MODELS_TIMEOUT: Duration = Duration::from_secs(40);
const START_GRACE: Duration = Duration::from_secs(12);
const NOTICE_FOR: Duration = Duration::from_secs(6);
const REPLY_PREVIEW_CHARS: usize = 600;
const FILE_CHIP_MAX_CHARS: usize = 48;
const FILE_CHIP_COLLAPSED_LIMIT: usize = 6;
const POPOVER_WIDTH: f32 = 344.0;

fn claude_color() -> egui::Color32 {
    egui::Color32::from_rgb(238, 142, 107)
}
fn gemini_color() -> egui::Color32 {
    egui::Color32::from_rgb(106, 156, 247)
}
/// Every agent the collaboration page knows, in the widget's provider order.
/// The ids match `AGENT_DEFS` in `collab-engine/server.js`.
const KNOWN_AGENTS: [&str; 7] = [
    "claude", "codex", "gemini", "opencode", "cursor", "grok", "copilot",
];
/// Agents the engine can actually run when it does not say otherwise.
const RUNNABLE_BY_DEFAULT: [&str; 3] = ["claude", "codex", "gemini"];

fn agent_color(id: &str) -> egui::Color32 {
    match id {
        "claude" => claude_color(),
        "gemini" => gemini_color(),
        "codex" => egui::Color32::from_rgb(116, 199, 160),
        "opencode" => egui::Color32::from_rgb(196, 160, 245),
        "cursor" => egui::Color32::from_rgb(214, 218, 226),
        "grok" => egui::Color32::from_rgb(240, 196, 92),
        "copilot" => egui::Color32::from_rgb(94, 200, 220),
        _ => muted(),
    }
}
fn agent_name(id: &str) -> &'static str {
    match id {
        "claude" => "Claude",
        "gemini" => "Gemini",
        "codex" => "Codex",
        "opencode" => "OpenCode",
        "cursor" => "Cursor",
        "grok" => "Grok",
        "copilot" => "Copilot",
        _ => "?",
    }
}

/// Collaboration agent ids for the providers switched on in Settings, so a
/// provider turned on there shows up on both tabs without a restart.
fn collab_agent_ids(settings: &crate::app_settings::SettingsFile) -> Vec<String> {
    use crate::providers::ProviderId;
    let ids: Vec<String> = ProviderId::ALL
        .into_iter()
        .filter_map(|provider| {
            let (id, enabled) = match provider {
                ProviderId::Claude => ("claude", settings.provider_enabled(provider)),
                // Collaboration runs the Gemini pool of Antigravity only.
                ProviderId::Antigravity => ("gemini", settings.antigravity_gemini_enabled()),
                ProviderId::Codex => ("codex", settings.provider_enabled(provider)),
                ProviderId::OpenCode => ("opencode", settings.provider_enabled(provider)),
                ProviderId::Cursor => ("cursor", settings.provider_enabled(provider)),
                ProviderId::Grok => ("grok", settings.provider_enabled(provider)),
                ProviderId::Copilot => ("copilot", settings.provider_enabled(provider)),
            };
            enabled.then(|| id.to_owned())
        })
        .collect();
    if ids.is_empty() {
        RUNNABLE_BY_DEFAULT
            .iter()
            .map(|id| (*id).to_owned())
            .collect()
    } else {
        ids
    }
}

/// Whether the engine can run this agent. Engines that predate the
/// `supported` flag only know Claude and Gemini.
fn agent_runnable(state: &EngineState, id: &str) -> bool {
    state
        .agent(id)
        .map_or(RUNNABLE_BY_DEFAULT.contains(&id), |agent| agent.supported)
}

/// Agents shown on the page: those switched on in Settings, in that order.
/// Before the first render (`view.agents` empty) the engine's own list is used.
fn shown_agents(view: &CollabView, state: &EngineState) -> Vec<String> {
    if !view.agents.is_empty() {
        return view.agents.clone();
    }
    let from_engine: Vec<String> = state
        .agents
        .iter()
        .filter(|agent| KNOWN_AGENTS.contains(&agent.id.as_str()))
        .map(|agent| agent.id.clone())
        .collect();
    if from_engine.is_empty() {
        RUNNABLE_BY_DEFAULT
            .iter()
            .map(|id| (*id).to_owned())
            .collect()
    } else {
        from_engine
    }
}

fn runnable_agents(view: &CollabView, state: &EngineState) -> Vec<String> {
    shown_agents(view, state)
        .into_iter()
        .filter(|id| agent_runnable(state, id))
        .collect()
}

/// Keep the solo target and pinned worker valid for the current agent list.
fn sync_agent_picks(view: &mut CollabView, state: &EngineState) {
    let shown = shown_agents(view, state);
    let runnable = runnable_agents(view, state);
    if view.solo_target != "auto" && !shown.contains(&view.solo_target) {
        view.solo_target = "auto".into();
    }
    if view.worker_pick != "auto" && !runnable.contains(&view.worker_pick) {
        view.worker_pick = "auto".into();
    }
}
fn card_fill() -> egui::Color32 {
    egui::Color32::from_rgb(38, 41, 47)
}
fn bubble_fill() -> egui::Color32 {
    egui::Color32::from_rgb(48, 52, 59)
}
fn control_fill() -> egui::Color32 {
    egui::Color32::from_rgb(56, 60, 68)
}
fn border_subtle() -> egui::Color32 {
    egui::Color32::from_rgb(47, 51, 59)
}
fn border_strong() -> egui::Color32 {
    egui::Color32::from_rgb(60, 65, 76)
}
fn strong_text() -> egui::Color32 {
    egui::Color32::from_rgb(242, 244, 246)
}
fn primary_fill() -> egui::Color32 {
    egui::Color32::from_rgb(242, 244, 246)
}
fn primary_text() -> egui::Color32 {
    egui::Color32::from_rgb(25, 31, 40)
}

#[derive(Clone)]
struct Notice {
    text: String,
    error: bool,
    at: Instant,
}

pub(super) struct CollabView {
    status: Arc<Mutex<Option<CollabStatus>>>,
    fetching: Arc<AtomicBool>,
    refresh_now: Arc<AtomicBool>,
    last_request: Option<Instant>,
    expanded: HashSet<String>,
    models: Arc<Mutex<Option<ModelList>>>,
    models_for_pid: Option<u32>,
    notice: Arc<Mutex<Option<Notice>>>,
    acting: Arc<AtomicBool>,
    starting_since: Option<Instant>,
    cancel_starting: Arc<AtomicBool>,
    auto_restart_tried: bool,
    draft: String,
    confirm_stop: bool,
    popover_open: bool,
    past_open: bool,
    /// 같은 프레임의 다중 패스에서 토글이 두 번 실행되어 상쇄되는 것을 막기 위한 마지막 클릭 시각.
    last_past_toggle_time: Option<f64>,
    last_workspace: String,
    dismissed_gitignore: HashSet<String>,
    composer_height: f32,
    ime_composing: bool,
    solo: bool,
    solo_target: String,
    worker_pick: String,
    /// Agent ids switched on in Settings, refreshed every frame.
    agents: Vec<String>,
}

impl CollabView {
    pub(super) fn new() -> Self {
        Self {
            status: Arc::new(Mutex::new(None)),
            fetching: Arc::new(AtomicBool::new(false)),
            refresh_now: Arc::new(AtomicBool::new(false)),
            last_request: None,
            expanded: HashSet::new(),
            models: Arc::new(Mutex::new(None)),
            models_for_pid: None,
            notice: Arc::new(Mutex::new(None)),
            acting: Arc::new(AtomicBool::new(false)),
            starting_since: None,
            cancel_starting: Arc::new(AtomicBool::new(false)),
            auto_restart_tried: false,
            draft: String::new(),
            confirm_stop: false,
            popover_open: false,
            past_open: false,
            last_past_toggle_time: None,
            last_workspace: String::new(),
            dismissed_gitignore: HashSet::new(),
            composer_height: 116.0,
            ime_composing: false,
            solo: false,
            solo_target: "auto".into(),
            worker_pick: "auto".into(),
            agents: Vec::new(),
        }
    }

    fn refresh(&mut self, context: &egui::Context) {
        let forced = self.refresh_now.swap(false, Ordering::AcqRel);
        let due = forced
            || self
                .last_request
                .is_none_or(|at| at.elapsed() >= REFRESH_EVERY);
        if !due || self.fetching.swap(true, Ordering::AcqRel) {
            return;
        }
        self.last_request = Some(Instant::now());
        let status = Arc::clone(&self.status);
        let fetching = Arc::clone(&self.fetching);
        let context = context.clone();
        let spawned = std::thread::Builder::new()
            .name("collab-dashboard".into())
            .spawn(move || {
                let next = crate::collab::read_status(FETCH_TIMEOUT);
                *status.lock().unwrap_or_else(|error| error.into_inner()) = Some(next);
                fetching.store(false, Ordering::Release);
                context.request_repaint();
            });
        if spawned.is_err() {
            self.fetching.store(false, Ordering::Release);
        }
    }

    /// Fetch the model lists once per engine run; `agy models` takes seconds.
    fn ensure_models(&mut self, context: &egui::Context) {
        let pid = crate::collab::read_connection().map(|connection| connection.pid);
        if pid.is_none() || pid == self.models_for_pid {
            return;
        }
        self.models_for_pid = pid;
        let models = Arc::clone(&self.models);
        let context = context.clone();
        let _ = std::thread::Builder::new()
            .name("collab-models".into())
            .spawn(move || {
                let list = crate::collab::read_connection().and_then(|connection| {
                    crate::collab::fetch_models(&connection, MODELS_TIMEOUT)
                });
                *models.lock().unwrap_or_else(|error| error.into_inner()) = list;
                context.request_repaint();
            });
    }

    fn snapshot(&self) -> Option<CollabStatus> {
        self.status
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    fn model_list(&self) -> Option<ModelList> {
        self.models
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    fn current_notice(&self) -> Option<Notice> {
        let mut notice = self
            .notice
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if notice
            .as_ref()
            .is_some_and(|notice| notice.at.elapsed() > NOTICE_FOR)
        {
            *notice = None;
        }
        notice.clone()
    }

    fn is_acting(&self) -> bool {
        self.acting.load(Ordering::Acquire)
    }

    /// Run a control request off the UI thread. `Ok(Some(text))` and errors
    /// are shown as a notice; the page then refreshes at once.
    fn act(
        &self,
        context: &egui::Context,
        job: impl FnOnce() -> Result<Option<String>, String> + Send + 'static,
    ) {
        if self.acting.swap(true, Ordering::AcqRel) {
            return;
        }
        let acting = Arc::clone(&self.acting);
        let notice = Arc::clone(&self.notice);
        let refresh_now = Arc::clone(&self.refresh_now);
        let context = context.clone();
        let spawned = std::thread::Builder::new()
            .name("collab-action".into())
            .spawn(move || {
                let result = job();
                let next = match result {
                    Ok(Some(text)) => Some(Notice {
                        text,
                        error: false,
                        at: Instant::now(),
                    }),
                    Ok(None) => None,
                    Err(text) => Some(Notice {
                        text,
                        error: true,
                        at: Instant::now(),
                    }),
                };
                if next.is_some() {
                    *notice.lock().unwrap_or_else(|error| error.into_inner()) = next;
                }
                acting.store(false, Ordering::Release);
                refresh_now.store(true, Ordering::Release);
                context.request_repaint();
            });
        if spawned.is_err() {
            self.acting.store(false, Ordering::Release);
        }
    }

    #[cfg(test)]
    pub(super) fn set_test_connected(&mut self, state: EngineState) {
        *self
            .status
            .lock()
            .unwrap_or_else(|error| error.into_inner()) =
            Some(CollabStatus::Connected(Box::new(state)));
        // 테스트 실행 중 백그라운드 폴링이 주입한 상태를 덮어쓰지 않도록 막는다.
        self.last_request = Some(Instant::now());
        self.auto_restart_tried = true;
    }

    #[cfg(test)]
    pub(super) fn is_past_open(&self) -> bool {
        self.past_open
    }
}

fn control_error(language: LanguageId, error: ControlError) -> String {
    match error {
        ControlError::Unreachable => language
            .text("Couldn't reach the collaboration center")
            .to_owned(),
        ControlError::Rejected(reason) => reason,
    }
}

/* ---------------- formatting & state helpers ---------------- */

fn duration_text(language: LanguageId, secs: f64) -> String {
    let strings = language.strings();
    let secs = secs.max(0.0) as u64;
    let (d, h, m, s) = (secs / 86_400, secs / 3_600 % 24, secs / 60 % 60, secs % 60);
    if d > 0 {
        format!("{d}{} {h}{}", strings.day_suffix, strings.hour_suffix)
    } else if h > 0 {
        format!("{h}{} {m}{}", strings.hour_suffix, strings.minute_suffix)
    } else if m > 0 {
        format!("{m}{} {s}{}", strings.minute_suffix, strings.second_suffix)
    } else {
        format!("{s}{}", strings.second_suffix)
    }
}

fn ago_text(language: LanguageId, at_ms: f64, now_ms: f64) -> String {
    if at_ms <= 0.0 {
        return String::new();
    }
    let secs = ((now_ms - at_ms) / 1000.0).max(0.0);
    if secs < 60.0 {
        return language.text("just now").to_owned();
    }
    let strings = language.strings();
    let amount = if secs < 3_600.0 {
        format!("{}{}", (secs / 60.0) as u64, strings.minute_suffix)
    } else if secs < 86_400.0 {
        format!("{}{}", (secs / 3_600.0) as u64, strings.hour_suffix)
    } else {
        format!("{}{}", (secs / 86_400.0) as u64, strings.day_suffix)
    };
    language.text("{time} ago").replace("{time}", &amount)
}

fn tokens_text(tokens: f64) -> String {
    if tokens >= 1_000_000.0 {
        format!("{:.1}M", tokens / 1_000_000.0)
    } else if tokens >= 1_000.0 {
        format!("{:.1}K", tokens / 1_000.0)
    } else {
        format!("{}", tokens.max(0.0) as u64)
    }
}

fn status_label(language: LanguageId, status: &str) -> (&'static str, egui::Color32) {
    match status {
        "running" => (language.text("Working"), gemini_color()),
        "queued" => (language.text("Waiting"), muted()),
        "done" => (language.text("Done"), success()),
        "stopped" => (language.text("Stopped"), muted()),
        _ => (language.text("Failed"), danger()),
    }
}

fn role_badge(language: LanguageId, state: &EngineState, id: &str) -> Option<&'static str> {
    let auto = state.settings.mode.is_empty() || state.settings.mode == "auto";
    if !auto {
        return None;
    }
    let roles = state.roles.as_ref()?;
    if roles.solo {
        (roles.worker == id).then_some(language.text("Working alone"))
    } else if roles.director.as_deref() == Some(id) {
        Some(language.text("Director"))
    } else if roles.worker == id {
        Some(language.text("Worker"))
    } else {
        None
    }
}

fn phase_label(language: LanguageId, job: &Job) -> Option<&'static str> {
    match job.phase.as_str() {
        "plan" => Some(language.text("Plan")),
        "work" if job.round > 0 => Some(language.text("Revision")),
        "work" => Some(language.text("Work")),
        "review" => Some(language.text("Review")),
        _ => None,
    }
}

fn phase_color(job: &Job) -> egui::Color32 {
    match job.phase.as_str() {
        "plan" => egui::Color32::from_rgb(200, 165, 255),
        "work" if job.round > 0 => egui::Color32::from_rgb(253, 186, 116),
        "work" => egui::Color32::from_rgb(156, 194, 255),
        "review" => egui::Color32::from_rgb(203, 213, 225),
        _ => muted(),
    }
}

fn verdict_label(language: LanguageId, job: &Job) -> Option<(&'static str, egui::Color32)> {
    if job.phase != "review" {
        return None;
    }
    match job.verdict.as_str() {
        "pass" => Some((language.text("Passed"), success())),
        "revise" => Some((language.text("Needs changes"), danger())),
        _ => None,
    }
}

fn preview(text: &str, limit: usize) -> (String, bool) {
    let trimmed = text.trim();
    if trimmed.chars().count() <= limit {
        return (trimmed.to_owned(), false);
    }
    let mut cut: String = trimmed.chars().take(limit).collect();
    cut.push('…');
    (cut, true)
}

fn truncate_name(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut cut: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

/// 긴 파일 경로는 앞부분을 `…`로 줄여 뒤쪽 파일 이름이 남게 한다.
fn truncate_path_prefix(path: &str, max_chars: usize) -> String {
    let count = path.chars().count();
    if count <= max_chars {
        return path.to_owned();
    }
    let keep = max_chars.saturating_sub(1);
    let tail: String = path.chars().skip(count - keep).collect();
    format!("…{tail}")
}

fn agent_remaining_percent(state: &EngineState, id: &str) -> Option<u32> {
    let agent = state.agent(id);
    let usage = state.usage.get(id).unwrap_or_default();
    agent
        .and_then(|item| item.headroom)
        .or(usage.headroom)
        .or_else(|| usage.session.as_ref().map(|session| 100.0 - session.used))
        .map(|pct| pct.clamp(0.0, 100.0).round() as u32)
}

/// Request body for `/api/ask`. The target is always explicit so the engine's
/// saved `mode` setting never decides which tab a conversation belongs to.
fn ask_body(view: &CollabView, prompt: String) -> serde_json::Value {
    if view.solo {
        // The engine checks the target and explains when it cannot run it.
        let target = if view.solo_target.is_empty() || view.solo_target == "auto" {
            "solo-auto"
        } else {
            view.solo_target.as_str()
        };
        serde_json::json!({ "prompt": prompt, "target": target, "cont": true })
    } else if view.worker_pick == "auto" {
        serde_json::json!({ "prompt": prompt, "target": "auto" })
    } else {
        serde_json::json!({ "prompt": prompt, "target": "auto", "worker": view.worker_pick })
    }
}

/// Role hint for a worker the user pinned; `None` while the pick is automatic
/// or no other runnable agent could direct.
fn worker_pick_hint(language: LanguageId, pick: &str, runnable: &[String]) -> Option<String> {
    if pick == "auto" || !runnable.iter().any(|id| id == pick) {
        return None;
    }
    let director = runnable.iter().find(|id| id.as_str() != pick)?;
    Some(
        language
            .text("{worker} works, {director} directs")
            .replace("{worker}", agent_name(pick))
            .replace("{director}", agent_name(director)),
    )
}

// The collaboration tab always sends `target: "auto"`, so the saved engine
// mode no longer hides this hint.
fn short_role_hint(language: LanguageId, state: &EngineState) -> Option<String> {
    let roles = state.roles.as_ref()?;
    if roles.worker.is_empty() {
        return None;
    }
    if roles.solo {
        Some(
            language
                .text("{worker} working alone")
                .replace("{worker}", agent_name(&roles.worker)),
        )
    } else {
        roles.director.as_deref().map(|director| {
            language
                .text("{worker} works, {director} directs")
                .replace("{worker}", agent_name(&roles.worker))
                .replace("{director}", agent_name(director))
        })
    }
}

fn history_outcome_label(
    language: LanguageId,
    last: &HistorySummaryLast,
) -> (&'static str, egui::Color32) {
    match last.verdict.as_str() {
        "pass" => (language.text("Review passed"), success()),
        "revise" => (language.text("Needs changes"), danger()),
        _ => match last.status.as_str() {
            "stopped" => (language.text("Stopped"), muted()),
            "failed" => (language.text("Failed"), danger()),
            _ => (language.text("Done"), success()),
        },
    }
}

fn past_summary_subtitle(language: LanguageId, summary: &HistorySummary, now: f64) -> String {
    let single_line = summary.last.prompt.replace(['\r', '\n'], " ");
    let (prompt, _) = preview(&single_line, 40);
    let (outcome, _) = history_outcome_label(language, &summary.last);
    let ago = ago_text(language, summary.last.at, now);
    if ago.is_empty() {
        language
            .text("Last task: \"{prompt}\" · {outcome}")
            .replace("{prompt}", &prompt)
            .replace("{outcome}", outcome)
    } else {
        language
            .text("Last task: \"{prompt}\" · {outcome} · {time}")
            .replace("{prompt}", &prompt)
            .replace("{outcome}", outcome)
            .replace("{time}", &ago)
    }
}

fn history_divider_text(language: LanguageId, summary: &HistorySummary, now: f64) -> String {
    let (outcome, _) = history_outcome_label(language, &summary.last);
    let count = summary.count.to_string();
    let ago = ago_text(language, summary.last.at, now);
    if ago.is_empty() {
        language
            .text("Past work · {count} requests · Last: {outcome}")
            .replace("{count}", &count)
            .replace("{outcome}", outcome)
    } else {
        language
            .text("Work up to {time} · {count} requests · Last: {outcome}")
            .replace("{time}", &ago)
            .replace("{count}", &count)
            .replace("{outcome}", outcome)
    }
}

fn strip_triangle_suffix(label: &str) -> &str {
    label.trim_end_matches([' ', '▾', '▴'])
}

#[derive(Debug, PartialEq)]
struct SplitThreads<'a> {
    past: Vec<Vec<&'a Job>>,
    current: Vec<Vec<&'a Job>>,
}

/// Partition chronological threads into past-session threads (every job in the
/// thread has `past == true`) and current-session threads (any job has
/// `past == false`).
fn split_past_threads<'a>(threads: Vec<(String, Vec<&'a Job>)>) -> SplitThreads<'a> {
    let mut past = Vec::new();
    let mut current = Vec::new();
    for (_, jobs) in threads {
        if jobs.is_empty() {
            continue;
        }
        if jobs.iter().all(|job| job.past) {
            past.push(jobs);
        } else {
            current.push(jobs);
        }
    }
    SplitThreads { past, current }
}

/// Returns the summary for the collapsed past-history card: prefers the
/// engine's `history.summary`, falling back to a summary derived from
/// `past_threads` so past threads never appear uncollapsed without a header.
fn effective_history_summary(
    state: &EngineState,
    past_threads: &[Vec<&Job>],
) -> Option<HistorySummary> {
    if let Some(summary) = state
        .history
        .as_ref()
        .and_then(|history| history.summary.as_ref())
    {
        let mut out = summary.clone();
        if out.count == 0 && !past_threads.is_empty() {
            out.count = past_threads.len() as u32;
        }
        return Some(out);
    }
    let last_thread = past_threads.last()?;
    let root = last_thread
        .iter()
        .copied()
        .find(|job| job.from == "user")
        .or_else(|| last_thread.first().copied())?;
    let last_job = last_thread.last().copied()?;
    let last_review = last_thread
        .iter()
        .rev()
        .copied()
        .find(|job| job.phase == "review");
    let since = past_threads
        .first()
        .and_then(|jobs| jobs.first())
        .map_or(0.0, |job| job.at);
    Some(HistorySummary {
        count: past_threads.len() as u32,
        last: HistorySummaryLast {
            prompt: root.prompt.clone(),
            verdict: last_review
                .map(|job| job.verdict.clone())
                .unwrap_or_default(),
            status: last_job.status.clone(),
            at: if last_job.ended > 0.0 {
                last_job.ended
            } else {
                last_job.at
            },
        },
        since,
    })
}

#[derive(Debug, PartialEq)]
enum ConversationSection<'a> {
    PastSummary(HistorySummary),
    PastThread(Vec<&'a Job>),
    Divider(HistorySummary),
    CurrentThread(Vec<&'a Job>),
}

/// Ordered conversation sections: past summary card -> (when `past_open`)
/// dimmed past threads -> divider -> current-session threads.
fn plan_conversation(state: &EngineState, past_open: bool) -> (Vec<ConversationSection<'_>>, bool) {
    let split = split_past_threads(state.threads());
    let has_past_threads = !split.past.is_empty();
    let summary = effective_history_summary(state, &split.past);
    let mut sections = Vec::new();
    if let Some(summary) = summary {
        sections.push(ConversationSection::PastSummary(summary.clone()));
        if past_open {
            for jobs in split.past {
                sections.push(ConversationSection::PastThread(jobs));
            }
        }
        sections.push(ConversationSection::Divider(summary));
    }
    for jobs in split.current {
        sections.push(ConversationSection::CurrentThread(jobs));
    }
    (sections, has_past_threads)
}

/* ---------------- drawing helpers ---------------- */

fn card<R>(
    ui: &mut egui::Ui,
    border: egui::Color32,
    margin: egui::Margin,
    radius: u8,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    egui::Frame::new()
        .fill(card_fill())
        .stroke(egui::Stroke::new(1.0, border))
        .corner_radius(egui::CornerRadius::same(radius))
        .inner_margin(margin)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

fn chip(ui: &mut egui::Ui, text: &str, color: egui::Color32) {
    egui::Frame::new()
        .fill(color.gamma_multiply(0.16))
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(egui::Margin::symmetric(8, 2))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(text).size(11.5).strong().color(color));
        });
}

fn dot(ui: &mut egui::Ui, color: egui::Color32, size: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), size / 2.0, color);
}

fn muted_label(ui: &mut egui::Ui, text: impl Into<String>, size: f32) {
    ui.add(egui::Label::new(egui::RichText::new(text.into()).size(size).color(muted())).wrap());
}

fn key_value(ui: &mut egui::Ui, key: &str, value: &str, value_color: egui::Color32) {
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(key).size(12.0).color(muted()));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add(
                egui::Label::new(egui::RichText::new(value).size(12.0).color(value_color))
                    .truncate(),
            );
        });
    });
}

/// A filled button. `primary` is the one main action on a card or composer.
fn button(ui: &mut egui::Ui, text: &str, primary: bool, enabled: bool) -> bool {
    let (fill, color) = if primary {
        (primary_fill(), primary_text())
    } else {
        (control_fill(), strong_text())
    };
    ui.add_enabled(
        enabled,
        egui::Button::new(egui::RichText::new(text).size(13.0).strong().color(color))
            .fill(fill)
            .stroke(egui::Stroke::NONE)
            .corner_radius(egui::CornerRadius::same(10))
            .min_size(egui::vec2(0.0, 32.0)),
    )
    .on_hover_cursor(egui::CursorIcon::PointingHand)
    .clicked()
}

fn danger_button(ui: &mut egui::Ui, text: &str) -> bool {
    ui.add(
        egui::Button::new(
            egui::RichText::new(text)
                .size(12.0)
                .strong()
                .color(egui::Color32::WHITE),
        )
        .fill(danger())
        .stroke(egui::Stroke::NONE)
        .corner_radius(egui::CornerRadius::same(8))
        .min_size(egui::vec2(0.0, 26.0)),
    )
    .on_hover_cursor(egui::CursorIcon::PointingHand)
    .clicked()
}

fn ghost_button(ui: &mut egui::Ui, text: &str, enabled: bool) -> bool {
    ui.add_enabled(
        enabled,
        egui::Button::new(egui::RichText::new(text).size(12.0).color(strong_text()))
            .fill(bubble_fill())
            .stroke(egui::Stroke::new(1.0, border_strong()))
            .corner_radius(egui::CornerRadius::same(8))
            .min_size(egui::vec2(0.0, 26.0)),
    )
    .on_hover_cursor(egui::CursorIcon::PointingHand)
    .clicked()
}

fn text_button(ui: &mut egui::Ui, text: &str) -> bool {
    ui.add(egui::Button::new(egui::RichText::new(text).size(12.5).color(muted())).frame(false))
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

struct TrailingIconButton {
    font_size: f32,
    strong: bool,
    text_color: egui::Color32,
    fill: egui::Color32,
    hover_fill: egui::Color32,
    border: egui::Color32,
    hover_border: egui::Color32,
    height: f32,
}

/// Atomic button painting `[text] [lucide icon]` left-to-right regardless of
/// parent layout direction (safe inside `right_to_left` rows too).
fn trailing_icon_button(
    ui: &mut egui::Ui,
    text: &str,
    icon: LucideIcon,
    style: TrailingIconButton,
    enabled: bool,
) -> egui::Response {
    let text_color = if enabled {
        style.text_color
    } else {
        style.text_color.gamma_multiply(0.5)
    };
    let mut rich = egui::RichText::new(text)
        .size(style.font_size)
        .color(text_color);
    if style.strong {
        rich = rich.strong();
    }
    let galley = egui::WidgetText::from(rich).into_galley(
        ui,
        Some(egui::TextWrapMode::Extend),
        f32::INFINITY,
        egui::TextStyle::Button,
    );
    let pad_x = 10.0;
    let gap = 5.0;
    let icon_size = 13.0;
    let width = (pad_x * 2.0 + galley.size().x + gap + icon_size).ceil();
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, style.height), sense);
    let hovered = enabled && response.hovered();
    let fill = if hovered {
        style.hover_fill
    } else {
        style.fill
    };
    let border = if hovered {
        style.hover_border
    } else {
        style.border
    };
    ui.painter().rect(
        rect,
        egui::CornerRadius::same(8),
        fill,
        egui::Stroke::new(1.0, border),
        egui::StrokeKind::Inside,
    );
    let text_pos = egui::pos2(rect.left() + pad_x, rect.center().y - galley.size().y / 2.0);
    ui.painter().galley(text_pos, galley, text_color);
    let icon_rect = egui::Rect::from_center_size(
        egui::pos2(rect.right() - pad_x - icon_size / 2.0, rect.center().y),
        egui::vec2(icon_size, icon_size),
    );
    crate::ui::components::icon::paint_centered_icon(
        ui,
        icon_rect,
        icon,
        icon_size,
        if enabled {
            muted()
        } else {
            muted().gamma_multiply(0.5)
        },
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, text));
    if enabled {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    }
}

/// Compact segmented control for execution mode. Returns the option the user picked.
fn segmented<'a>(
    ui: &mut egui::Ui,
    options: &[(&'a str, &str)],
    selected: &str,
    enabled: bool,
) -> Option<&'a str> {
    let mut picked = None;
    egui::Frame::new()
        .fill(egui::Color32::from_rgb(30, 32, 37))
        .stroke(egui::Stroke::new(1.0, border_subtle()))
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(egui::Margin::same(2))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for (value, label) in options {
                    let on = *value == selected;
                    let response = ui.add_enabled(
                        enabled,
                        egui::Button::new(
                            egui::RichText::new(*label)
                                .size(12.0)
                                .strong()
                                .color(if on { strong_text() } else { muted() }),
                        )
                        .fill(if on {
                            control_fill()
                        } else {
                            egui::Color32::TRANSPARENT
                        })
                        .stroke(egui::Stroke::NONE)
                        .corner_radius(egui::CornerRadius::same(6))
                        .min_size(egui::vec2(64.0, 26.0)),
                    );
                    if response
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                        && !on
                    {
                        picked = Some(*value);
                    }
                }
            });
        });
    picked
}

fn paint_power_icon(painter: &egui::Painter, rect: egui::Rect) {
    let c = rect.center();
    let stroke = egui::Stroke::new(1.8, muted());
    painter.line_segment(
        [egui::pos2(c.x, c.y - 9.0), egui::pos2(c.x, c.y - 1.5)],
        stroke,
    );
    let r = 7.5;
    let steps = 20;
    let mut points = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let angle = (-48.0_f32 + (i as f32 / steps as f32) * 276.0).to_radians();
        points.push(egui::pos2(
            c.x + r * angle.cos(),
            c.y + 0.5 + r * angle.sin(),
        ));
    }
    for pair in points.windows(2) {
        painter.line_segment([pair[0], pair[1]], stroke);
    }
}

fn paint_folder_icon(painter: &egui::Painter, rect: egui::Rect) {
    let c = rect.center();
    let stroke = egui::Stroke::new(1.8, gemini_color());
    let points = [
        egui::pos2(c.x - 9.0, c.y - 6.5),
        egui::pos2(c.x - 2.0, c.y - 6.5),
        egui::pos2(c.x, c.y - 4.0),
        egui::pos2(c.x + 9.0, c.y - 4.0),
        egui::pos2(c.x + 9.0, c.y + 6.5),
        egui::pos2(c.x - 9.0, c.y + 6.5),
        egui::pos2(c.x - 9.0, c.y - 6.5),
    ];
    for pair in points.windows(2) {
        painter.line_segment([pair[0], pair[1]], stroke);
    }
}

fn centered_state(
    ui: &mut egui::Ui,
    icon: Option<fn(&egui::Painter, egui::Rect)>,
    title: &str,
    description: &str,
    action: Option<(&str, bool)>,
) -> bool {
    let mut clicked = false;
    let avail = ui.available_size();
    let content_h = if icon.is_some() { 54.0 } else { 0.0 }
        + 28.0
        + 40.0
        + if action.is_some() { 44.0 } else { 0.0 };
    let top_pad = ((avail.y - content_h) * 0.44).max(24.0);
    ui.allocate_ui_with_layout(
        egui::vec2(avail.x, avail.y.max(content_h + 48.0)),
        egui::Layout::top_down(egui::Align::Center),
        |ui| {
            ui.add_space(top_pad);
            ui.spacing_mut().item_spacing.y = 8.0;
            if let Some(paint_icon) = icon {
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(44.0, 44.0), egui::Sense::hover());
                ui.painter().circle_filled(rect.center(), 22.0, card_fill());
                ui.painter().circle_stroke(
                    rect.center(),
                    22.0,
                    egui::Stroke::new(1.0, border_subtle()),
                );
                paint_icon(ui.painter(), rect);
                ui.add_space(4.0);
            }
            ui.label(
                egui::RichText::new(title)
                    .size(18.0)
                    .strong()
                    .color(strong_text()),
            );
            if !description.is_empty() {
                let desc_w = (avail.x - 48.0).clamp(180.0, 340.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(desc_w, 0.0),
                    egui::Layout::top_down(egui::Align::Center),
                    |ui| {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(description).size(13.0).color(muted()),
                            )
                            .wrap(),
                        );
                    },
                );
            }
            if let Some((label, enabled)) = action {
                ui.add_space(8.0);
                clicked = button(ui, label, true, enabled);
            }
        },
    );
    clicked
}

fn show_notice_banner(ui: &mut egui::Ui, notice: &Notice) {
    let color = if notice.error { danger() } else { success() };
    egui::Frame::new()
        .fill(color.gamma_multiply(0.14))
        .inner_margin(egui::Margin::symmetric(16, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add(
                egui::Label::new(egui::RichText::new(&notice.text).size(13.0).color(color)).wrap(),
            );
        });
}

/* ---------------- page ---------------- */

impl StudioApp {
    pub(super) fn collab_page(&mut self, ui: &mut egui::Ui) {
        self.collab.solo = false;
        self.render_collab_page(ui);
    }

    pub(super) fn solo_page(&mut self, ui: &mut egui::Ui) {
        self.collab.solo = true;
        self.render_collab_page(ui);
    }

    fn render_collab_page(&mut self, ui: &mut egui::Ui) {
        let language = self.language();
        let owner = self.owner;
        let agents = collab_agent_ids(&self.settings);
        let view = &mut self.collab;
        view.agents = agents;
        view.refresh(ui.ctx());
        ui.ctx().request_repaint_after(REFRESH_EVERY);
        let status = view.snapshot();
        if matches!(status, Some(CollabStatus::Connected(_))) {
            view.starting_since = None;
            view.ensure_models(ui.ctx());
        } else {
            view.popover_open = false;
        }
        let notice = view.current_notice();
        ui.spacing_mut().item_spacing.y = 0.0;
        match status {
            None => {
                if let Some(notice) = notice.as_ref() {
                    show_notice_banner(ui, notice);
                }
                centered_state(
                    ui,
                    None,
                    language.text("Checking the collaboration center…"),
                    "",
                    None,
                );
            }
            Some(CollabStatus::Off | CollabStatus::Unreachable) => {
                if let Some(notice) = notice.as_ref() {
                    show_notice_banner(ui, notice);
                }
                collab_off(ui, language, view);
            }
            Some(CollabStatus::Connected(state)) => {
                collab_connected(ui, language, owner, view, &state, notice.as_ref());
            }
        }
    }
}

fn finish_start_engine(
    language: LanguageId,
    cancel_starting: &AtomicBool,
    result: Result<(), StartError>,
) -> Result<Option<String>, String> {
    match result {
        Ok(()) => Ok(None),
        Err(StartError::NodeMissing) => {
            cancel_starting.store(true, Ordering::Release);
            match crate::collab::launch_node_installer() {
                Ok(NodeInstallLaunch::Winget) => Ok(Some(
                    language
                        .text("Node.js was not found. Starting Node.js installation via WinGet… Once it finishes, try again.")
                        .to_owned(),
                )),
                Ok(NodeInstallLaunch::Browser) => Ok(Some(
                    language
                        .text("Node.js is required. Opening nodejs.org so you can install it, then try again.")
                        .to_owned(),
                )),
                Err(_) => Err(language
                    .text("Node.js is required. Install it from nodejs.org and try again.")
                    .to_owned()),
            }
        }
        Err(StartError::NoFreePort) => {
            cancel_starting.store(true, Ordering::Release);
            Err(language
                .text("Ports 8787 to 8799 are all in use.")
                .to_owned())
        }
        Err(StartError::Failed(reason)) => {
            cancel_starting.store(true, Ordering::Release);
            Err(reason)
        }
    }
}

fn collab_off(ui: &mut egui::Ui, language: LanguageId, view: &mut CollabView) {
    if view.cancel_starting.swap(false, Ordering::AcqRel) {
        view.starting_since = None;
    }
    let starting = view
        .starting_since
        .is_some_and(|at| at.elapsed() < START_GRACE);
    if view.starting_since.is_some() && !starting {
        view.starting_since = None;
        *view
            .notice
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(Notice {
            text: language
                .text("The collaboration center didn't start. See engine.log in the collab folder.")
                .to_owned(),
            error: true,
            at: Instant::now(),
        });
    }
    let label = if starting {
        language.text("Starting…")
    } else {
        language.text("Start the collaboration center")
    };
    if centered_state(
        ui,
        Some(paint_power_icon),
        language.text("The collaboration center is off"),
        language.text("Turn it on to give Claude and Gemini work from here."),
        Some((label, !starting && !view.is_acting())),
    ) {
        view.cancel_starting.store(false, Ordering::Release);
        view.starting_since = Some(Instant::now());
        let language_for_job = language;
        let cancel_starting = Arc::clone(&view.cancel_starting);
        view.act(ui.ctx(), move || {
            finish_start_engine(
                language_for_job,
                &cancel_starting,
                crate::collab::start_engine(),
            )
        });
    }
}

fn collab_connected(
    ui: &mut egui::Ui,
    language: LanguageId,
    owner: isize,
    view: &mut CollabView,
    state: &EngineState,
    notice: Option<&Notice>,
) {
    if state.running.is_none() {
        view.confirm_stop = false;
    }
    sync_agent_picks(view, state);

    let outdated_engine = state.engine_build != crate::collab::bundled_engine_build();
    let busy = state.running.is_some() || !state.queue.is_empty();
    if outdated_engine && !busy && !view.auto_restart_tried && !view.is_acting() {
        view.auto_restart_tried = true;
        view.cancel_starting.store(false, Ordering::Release);
        view.starting_since = Some(Instant::now());
        let cancel_starting = Arc::clone(&view.cancel_starting);
        view.act(ui.ctx(), move || {
            crate::collab::post("/api/shutdown", &serde_json::json!({}), CONTROL_TIMEOUT).map_err(
                |error| {
                    cancel_starting.store(true, Ordering::Release);
                    control_error(language, error)
                },
            )?;
            std::thread::sleep(Duration::from_millis(250));
            finish_start_engine(language, &cancel_starting, crate::collab::start_engine())
        });
    }

    // (1) Thin top header bar
    let (header_rect, pills_rect, pill_clicked) = collab_header(ui, language, owner, view, state);
    if pill_clicked {
        view.popover_open = !view.popover_open;
    }

    if let Some(notice) = notice {
        show_notice_banner(ui, notice);
    }
    if outdated_engine && busy {
        let banner = Notice {
            text: language
                .text("The collaboration center is an older version. It restarts when the current work finishes.")
                .to_owned(),
            error: false,
            at: Instant::now(),
        };
        show_notice_banner(ui, &banner);
    }

    if !state.workspace.ok {
        if centered_state(
            ui,
            Some(paint_folder_icon),
            language.text("Which folder should they work in?"),
            language.text("Pick a folder to load its previous work history too."),
            Some((language.text("Choose work folder"), !view.is_acting())),
        ) {
            pick_folder(ui, language, owner, view);
        }
    } else {
        let total_h = ui.available_height();
        let width = ui.available_width();
        let reserved = view.composer_height.clamp(88.0, (total_h * 0.45).max(88.0));
        let chat_h = (total_h - reserved).max(80.0);

        // (2) Scrollable conversation area
        let filtered_state = filter_state_for_tab(state, view.solo);
        ui.allocate_ui_with_layout(
            egui::vec2(width, chat_h),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_width(width);
                ui.set_min_height(chat_h);
                ui.set_max_height(chat_h);
                collab_conversation(ui, language, view, &filtered_state);
            },
        );

        // (3) Bottom-pinned composer
        let composer_resp = ui
            .scope(|ui| {
                collab_composer(ui, language, view, state);
            })
            .response;
        let measured = composer_resp.rect.height();
        if measured > 10.0 && (measured - view.composer_height).abs() > 0.5 {
            view.composer_height = measured;
            ui.ctx().request_repaint();
        }
    }

    // Popover anchored below the right side of the header
    if view.popover_open {
        collab_popover(
            ui,
            language,
            view,
            state,
            header_rect,
            pills_rect,
            pill_clicked,
        );
    }
}

fn filter_state_for_tab(state: &EngineState, solo: bool) -> EngineState {
    let allowed_threads: HashSet<String> = state
        .threads()
        .into_iter()
        .filter_map(|(thread_id, jobs)| {
            let first = jobs.first()?;
            let matches = if solo {
                first.scope == "solo" || (!first.target.is_empty() && first.target != "auto")
            } else {
                first.target == "auto" && first.scope != "solo"
            };
            matches.then_some(thread_id)
        })
        .collect();
    let keep = |job: &Job| {
        let tid = if job.thread.is_empty() {
            job.id.as_str()
        } else {
            job.thread.as_str()
        };
        allowed_threads.contains(tid)
    };
    let mut filtered = state.clone();
    filtered.jobs.retain(&keep);
    filtered.queue.retain(&keep);
    if filtered.running.as_ref().is_some_and(|job| !keep(job)) {
        filtered.running = None;
    }
    filtered
}

fn pick_folder(ui: &egui::Ui, language: LanguageId, owner: isize, view: &CollabView) {
    if let Some(folder) = choose_folder(owner, language.text("Choose a work folder")) {
        let body = serde_json::json!({ "workspace": folder.display().to_string() });
        view.act(ui.ctx(), move || {
            crate::collab::post("/api/settings", &body, CONTROL_TIMEOUT)
                .map(|_| None)
                .map_err(|error| control_error(language, error))
        });
    }
}

/* ---------------- (1) header & popover ---------------- */

fn usage_pill(
    ui: &mut egui::Ui,
    id: &str,
    dot_color: egui::Color32,
    percent: Option<u32>,
    open: bool,
    tooltip: &str,
) -> egui::Response {
    let name = agent_name(id);
    let name_galley = egui::WidgetText::from(
        egui::RichText::new(name)
            .size(12.0)
            .strong()
            .color(strong_text()),
    )
    .into_galley(
        ui,
        Some(egui::TextWrapMode::Extend),
        f32::INFINITY,
        egui::TextStyle::Body,
    );
    let pct_galley = percent.map(|pct| {
        egui::WidgetText::from(
            egui::RichText::new(format!("{pct}%"))
                .size(12.0)
                .color(muted()),
        )
        .into_galley(
            ui,
            Some(egui::TextWrapMode::Extend),
            f32::INFINITY,
            egui::TextStyle::Body,
        )
    });

    let pad_x = 10.0;
    let gap = 6.0;
    let dot_size = 7.0;
    let content_w = dot_size
        + gap
        + name_galley.size().x
        + pct_galley
            .as_ref()
            .map_or(0.0, |galley| gap + galley.size().x);
    let pill_w = (pad_x * 2.0 + content_w).ceil();
    let pill_h = (name_galley.size().y.max(14.0) + 10.0).ceil();

    let (rect, response) = ui.allocate_exact_size(egui::vec2(pill_w, pill_h), egui::Sense::click());
    let response = response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(tooltip);

    let active = open || response.hovered();
    let fill = if active { bubble_fill() } else { card_fill() };
    let stroke_color = if open {
        gemini_color()
    } else if response.hovered() {
        border_strong()
    } else {
        border_subtle()
    };
    ui.painter().rect(
        rect,
        egui::CornerRadius::same(14),
        fill,
        egui::Stroke::new(1.0, stroke_color),
        egui::StrokeKind::Inside,
    );

    // Paint dot -> name -> percent left-to-right regardless of parent layout direction.
    let cy = rect.center().y;
    let mut x = rect.left() + pad_x;
    ui.painter().circle_filled(
        egui::pos2(x + dot_size / 2.0, cy),
        dot_size / 2.0,
        dot_color,
    );
    x += dot_size + gap;
    let name_w = name_galley.size().x;
    ui.painter().galley(
        egui::pos2(x, cy - name_galley.size().y / 2.0),
        name_galley,
        strong_text(),
    );
    x += name_w + gap;
    if let Some(galley) = pct_galley {
        ui.painter()
            .galley(egui::pos2(x, cy - galley.size().y / 2.0), galley, muted());
    }

    response
}

fn collab_header(
    ui: &mut egui::Ui,
    language: LanguageId,
    owner: isize,
    view: &mut CollabView,
    state: &EngineState,
) -> (egui::Rect, egui::Rect, bool) {
    let now = if state.now > 0.0 {
        state.now
    } else {
        crate::collab::now_unix_ms()
    };
    let busy = state
        .running
        .as_ref()
        .map(|job| job.agent.as_str())
        .filter(|id| !id.is_empty())
        .or_else(|| {
            state
                .agents
                .iter()
                .find(|agent| agent.busy)
                .map(|agent| agent.id.as_str())
        });
    let elsewhere = state
        .agents
        .iter()
        .find(|agent| agent.external)
        .map(|agent| agent.id.as_str());

    let mut pills_rect = egui::Rect::NOTHING;
    let mut pill_clicked = false;

    let frame_resp = egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(16, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_min_height(32.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;

                // Folder selector button
                let raw_name = if state.workspace.ok {
                    if !state.workspace.name.is_empty() {
                        state.workspace.name.as_str()
                    } else {
                        state.workspace.path.as_str()
                    }
                } else {
                    language.text("No work folder")
                };
                let folder_label = truncate_name(raw_name, 26);
                let folder_tooltip = if state.workspace.ok {
                    format!(
                        "{}\n{}",
                        language.text("Change work folder (new session)"),
                        state.workspace.path
                    )
                } else {
                    language.text("Change work folder (new session)").to_owned()
                };
                let folder_resp = trailing_icon_button(
                    ui,
                    &folder_label,
                    LucideIcon::ChevronDown,
                    TrailingIconButton {
                        font_size: 12.5,
                        strong: true,
                        text_color: if state.workspace.ok { strong_text() } else { muted() },
                        fill: card_fill(),
                        hover_fill: bubble_fill(),
                        border: border_subtle(),
                        hover_border: border_strong(),
                        height: 28.0,
                    },
                    !view.is_acting(),
                )
                .on_hover_text(folder_tooltip);
                if folder_resp.clicked() {
                    pick_folder(ui, language, owner, view);
                }

                // Live status indicator
                if let Some(agent) = busy {
                    dot(ui, agent_color(agent), 7.0);
                    ui.label(
                        egui::RichText::new(
                            language
                                .text("{agent} is working")
                                .replace("{agent}", agent_name(agent)),
                        )
                        .size(12.0)
                        .strong()
                        .color(strong_text()),
                    );
                    if let Some(job) = state.running.as_ref().filter(|job| job.started > 0.0) {
                        let elapsed = duration_text(language, (now - job.started) / 1000.0);
                        ui.label(
                            egui::RichText::new(format!(
                                "· {}",
                                language.text("{time} so far").replace("{time}", &elapsed)
                            ))
                            .size(12.0)
                            .color(muted()),
                        );
                    }
                } else if let Some(agent) = elsewhere {
                    dot(ui, agent_color(agent), 7.0);
                    ui.label(
                        egui::RichText::new(
                            language
                                .text("{agent} is working elsewhere")
                                .replace("{agent}", agent_name(agent)),
                        )
                        .size(12.0)
                        .color(strong_text()),
                    );
                } else {
                    dot(ui, success(), 7.0);
                    ui.label(
                        egui::RichText::new(language.text("Nothing is running"))
                            .size(12.0)
                            .color(muted()),
                    );
                }

                // Queue count chip
                if !state.queue.is_empty() {
                    chip(
                        ui,
                        &language
                            .text("{count} waiting")
                            .replace("{count}", &state.queue.len().to_string()),
                        muted(),
                    );
                }

                // Two-step stop control (only while running)
                if state.running.is_some() {
                    if view.confirm_stop {
                        if danger_button(ui, language.text("Yes, stop")) {
                            view.confirm_stop = false;
                            view.act(ui.ctx(), move || {
                                crate::collab::post(
                                    "/api/stop",
                                    &serde_json::json!({}),
                                    CONTROL_TIMEOUT,
                                )
                                .map(|_| {
                                    Some(
                                        language
                                            .text("Stopped the job. Files changed so far stay as they are.")
                                            .to_owned(),
                                    )
                                })
                                .map_err(|error| control_error(language, error))
                            });
                        }
                        if ghost_button(ui, language.text("Cancel"), true) {
                            view.confirm_stop = false;
                        }
                    } else if ui
                        .add_enabled(
                            !view.is_acting(),
                            egui::Button::new(
                                egui::RichText::new(language.text("Stop"))
                                    .size(12.0)
                                    .strong()
                                    .color(danger()),
                            )
                            .fill(danger().gamma_multiply(0.16))
                            .stroke(egui::Stroke::new(1.0, danger().gamma_multiply(0.35)))
                            .corner_radius(egui::CornerRadius::same(8))
                            .min_size(egui::vec2(0.0, 26.0)),
                        )
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        view.confirm_stop = true;
                    }
                }

                // Right side: AI usage pills (reversed inside right_to_left so Claude sits left of Gemini)
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let tooltip = language.text("View AI status, usage, and models");
                    for id in shown_agents(view, state).iter().rev() {
                        let id = id.as_str();
                        // "Not supported yet" is not a fault, so it keeps the agent's colour.
                        let has_problem = agent_runnable(state, id)
                            && state.agent(id).is_some_and(|agent| !agent.problem.is_empty());
                        let color = if has_problem { danger() } else { agent_color(id) };
                        let pct = agent_remaining_percent(state, id);
                        let resp = usage_pill(ui, id, color, pct, view.popover_open, tooltip);
                        pills_rect = if pills_rect == egui::Rect::NOTHING {
                            resp.rect
                        } else {
                            pills_rect.union(resp.rect)
                        };
                        if resp.clicked() {
                            pill_clicked = true;
                        }
                    }
                });
            });
        });

    let header_rect = frame_resp.response.rect;
    ui.painter().line_segment(
        [header_rect.left_bottom(), header_rect.right_bottom()],
        egui::Stroke::new(1.0, border_subtle()),
    );
    (header_rect, pills_rect, pill_clicked)
}

fn usage_bar_row(ui: &mut egui::Ui, label: &str, pct_left: Option<f64>, color: egui::Color32) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.allocate_ui_with_layout(
            egui::vec2(42.0, 16.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.label(egui::RichText::new(label).size(11.5).color(muted()));
            },
        );
        let value_w = 36.0;
        let bar_w = (ui.available_width() - value_w - 8.0).max(40.0);
        let (track_rect, _) = ui.allocate_exact_size(egui::vec2(bar_w, 6.0), egui::Sense::hover());
        ui.painter()
            .rect_filled(track_rect, 3.0, egui::Color32::from_rgb(53, 57, 68));
        if let Some(pct) = pct_left {
            let frac = (pct / 100.0).clamp(0.0, 1.0) as f32;
            if frac > 0.0 {
                let fill_w = (track_rect.width() * frac).max(4.0).min(track_rect.width());
                let fill_rect = egui::Rect::from_min_size(track_rect.min, egui::vec2(fill_w, 6.0));
                ui.painter().rect_filled(fill_rect, 3.0, color);
            }
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let text = match pct_left {
                Some(pct) => format!("{}%", pct.clamp(0.0, 100.0).round()),
                None => "—".to_owned(),
            };
            ui.label(
                egui::RichText::new(text)
                    .size(11.5)
                    .strong()
                    .color(if pct_left.is_some() {
                        strong_text()
                    } else {
                        muted()
                    }),
            );
        });
    });
}

fn collab_popover(
    ui: &mut egui::Ui,
    language: LanguageId,
    view: &mut CollabView,
    state: &EngineState,
    header_rect: egui::Rect,
    pills_rect: egui::Rect,
    pill_clicked: bool,
) {
    let models = view.model_list();
    let pop_pos = egui::pos2(
        (header_rect.right() - POPOVER_WIDTH - 12.0).max(header_rect.left() + 8.0),
        header_rect.bottom() + 4.0,
    );
    let area_resp = egui::Area::new(egui::Id::unique("collab-status-popover"))
        .order(egui::Order::Foreground)
        .fixed_pos(pop_pos)
        .show(ui.ctx(), |ui| {
            let mut close_clicked = false;
            let mut any_combo_open = false;
            egui::Frame::new()
                .fill(egui::Color32::from_rgb(36, 39, 45))
                .stroke(egui::Stroke::new(1.0, border_strong()))
                .corner_radius(egui::CornerRadius::same(14))
                .inner_margin(egui::Margin::same(14))
                .shadow(egui::epaint::Shadow {
                    offset: [0, 8],
                    blur: 24,
                    spread: 0,
                    color: egui::Color32::from_black_alpha(140),
                })
                .show(ui, |ui| {
                    ui.set_width(POPOVER_WIDTH - 28.0);
                    ui.spacing_mut().item_spacing.y = 10.0;

                    // Popover header
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(language.text("AI status · usage · models"))
                                .size(13.0)
                                .strong()
                                .color(strong_text()),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if text_button(ui, language.text("Close")) {
                                close_clicked = true;
                            }
                        });
                    });

                    // Per-agent mini cards
                    for id in shown_agents(view, state) {
                        let id = id.as_str();
                        let runnable = agent_runnable(state, id);
                        let agent =
                            state
                                .agent(id)
                                .cloned()
                                .unwrap_or_else(|| crate::collab::Agent {
                                    id: id.to_owned(),
                                    supported: runnable,
                                    ..Default::default()
                                });
                        let usage = state.usage.get(id).unwrap_or_default();
                        let color = agent_color(id);
                        card(
                            ui,
                            border_subtle(),
                            egui::Margin::symmetric(12, 10),
                            11,
                            |ui| {
                                ui.spacing_mut().item_spacing.y = 6.0;
                                ui.horizontal(|ui| {
                                    dot(ui, color, 8.0);
                                    ui.label(
                                        egui::RichText::new(agent_name(id))
                                            .size(13.0)
                                            .strong()
                                            .color(strong_text()),
                                    );
                                    if let Some(role) = role_badge(language, state, id) {
                                        ui.label(
                                            egui::RichText::new(role).size(11.5).color(muted()),
                                        );
                                    }
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if !runnable {
                                                let note = if agent.problem.is_empty() {
                                                    "—"
                                                } else {
                                                    agent.problem.as_str()
                                                };
                                                chip(ui, note, muted());
                                            } else if !agent.problem.is_empty() {
                                                if text_button(ui, language.text("Check again"))
                                                    && !view.is_acting()
                                                {
                                                    view.act(ui.ctx(), move || {
                                                        crate::collab::post(
                                                            "/api/clear-problem",
                                                            &serde_json::json!({}),
                                                            CONTROL_TIMEOUT,
                                                        )
                                                        .map(|_| None)
                                                        .map_err(|error| {
                                                            control_error(language, error)
                                                        })
                                                    });
                                                }
                                                if let Some(tool) =
                                                    crate::collab::CliTool::from_agent_id(id)
                                                {
                                                    let action_label = if !agent.bin {
                                                        language.text("Install & Sign in")
                                                    } else {
                                                        language.text("Sign in")
                                                    };
                                                    if text_button(ui, action_label)
                                                        && !view.is_acting()
                                                    {
                                                        let done_msg = language
                                                            .text("Opened CLI setup/login. Click 'Check again' in the top-right status menu once finished.")
                                                            .to_owned();
                                                        view.act(ui.ctx(), move || {
                                                            crate::collab::launch_cli_setup_or_login(
                                                                tool,
                                                            )
                                                            .map(|_| Some(done_msg))
                                                        });
                                                    }
                                                }
                                                chip(ui, &agent.problem, danger());
                                            } else if agent.busy {
                                                chip(ui, language.text("Working"), color);
                                            } else if agent.external {
                                                chip(ui, language.text("Working elsewhere"), color);
                                            } else {
                                                chip(ui, language.text("OK"), success());
                                            }
                                        },
                                    );
                                });

                                if usage.session.is_none() && usage.weekly.is_none() {
                                    muted_label(ui, language.text("No usage data"), 12.0);
                                } else {
                                    usage_bar_row(
                                        ui,
                                        language.strings().session_window,
                                        usage.session.as_ref().map(|s| 100.0 - s.used),
                                        color,
                                    );
                                    usage_bar_row(
                                        ui,
                                        language.text("Weekly"),
                                        usage.weekly.as_ref().map(|w| 100.0 - w.used),
                                        color,
                                    );
                                }

                                key_value(
                                    ui,
                                    language.text("Today"),
                                    &language
                                        .text("{runs} runs · {tokens} tokens")
                                        .replace("{runs}", &format!("{}", agent.today.runs as u64))
                                        .replace("{tokens}", &tokens_text(agent.today.tokens)),
                                    strong_text(),
                                );

                                if runnable
                                    && collab_model_picker(
                                        ui,
                                        language,
                                        view,
                                        models.as_ref(),
                                        id,
                                        &agent.model,
                                    )
                                {
                                    any_combo_open = true;
                                }
                            },
                        );
                    }

                    // Turn off center (only when idle)
                    if state.running.is_none() {
                        ui.separator();
                        ui.horizontal(|ui| {
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if text_button(ui, language.text("Turn off"))
                                        && !view.is_acting()
                                    {
                                        close_clicked = true;
                                        view.act(ui.ctx(), move || {
                                            crate::collab::post(
                                                "/api/shutdown",
                                                &serde_json::json!({}),
                                                CONTROL_TIMEOUT,
                                            )
                                            .map(|_| None)
                                            .map_err(|error| control_error(language, error))
                                        });
                                    }
                                },
                            );
                        });
                    }
                });
            (close_clicked, any_combo_open)
        });

    let popover_rect = area_resp.response.rect;
    let (close_clicked, any_combo_open) = area_resp.inner;
    let outside_click = !any_combo_open
        && !pill_clicked
        && ui.ctx().input(|input| {
            input.pointer.primary_clicked()
                && input
                    .pointer
                    .interact_pos()
                    .is_some_and(|pos| !popover_rect.contains(pos) && !pills_rect.contains(pos))
        });
    if close_clicked || outside_click {
        view.popover_open = false;
    }
}

/// Model selector row. Returns `true` while its dropdown popup is open.
fn collab_model_picker(
    ui: &mut egui::Ui,
    language: LanguageId,
    view: &mut CollabView,
    models: Option<&ModelList>,
    id: &str,
    current: &str,
) -> bool {
    let default_name = language.text("Default (Claude Code setting)");
    let options: Vec<(String, String)> = match models {
        Some(list) => {
            let source = list.get(id);
            let mut options: Vec<(String, String)> = source
                .iter()
                .map(|model| {
                    (
                        model.id.clone(),
                        if model.id.is_empty() {
                            default_name.to_owned()
                        } else {
                            model.name.clone()
                        },
                    )
                })
                .collect();
            // Keep a model chosen earlier visible even if the list no longer has it.
            if !current.is_empty() && !options.iter().any(|(value, _)| value == current) {
                options.insert(0, (current.to_owned(), current.to_owned()));
            }
            options
        }
        None => Vec::new(),
    };
    let shown = options
        .iter()
        .find(|(value, _)| value == current)
        .map(|(_, name)| name.clone())
        .unwrap_or_else(|| {
            if current.is_empty() {
                default_name.to_owned()
            } else {
                current.to_owned()
            }
        });
    let mut combo_open = false;
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(language.text("Model"))
                .size(12.0)
                .color(muted()),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if options.is_empty() {
                ui.add(
                    egui::Label::new(egui::RichText::new(&shown).size(12.0).color(strong_text()))
                        .truncate(),
                )
                .on_hover_text(language.text("Loading models…"));
                return;
            }
            let mut picked: Option<String> = None;
            combo_open = ui
                .add_enabled_ui(!view.is_acting(), |ui| {
                    let combo = egui::ComboBox::from_id_salt(("collab-model", id))
                        .selected_text(egui::RichText::new(&shown).size(12.0).color(strong_text()))
                        .width(185.0)
                        .height(300.0)
                        .show_ui(ui, |ui| {
                            for (value, name) in &options {
                                if ui.selectable_label(value == current, name).clicked()
                                    && value != current
                                {
                                    picked = Some(value.clone());
                                }
                            }
                        });
                    combo.inner.is_some()
                })
                .inner;
            if let Some(model) = picked {
                let body = serde_json::json!({ "models": { id: model } });
                view.act(ui.ctx(), move || {
                    crate::collab::post("/api/settings", &body, CONTROL_TIMEOUT)
                        .map(|_| None)
                        .map_err(|error| control_error(language, error))
                });
            }
        });
    });
    combo_open
}

/* ---------------- (2) conversation area ---------------- */

fn gitignore_banner(
    ui: &mut egui::Ui,
    language: LanguageId,
    workspace: &str,
    dismissed: &mut HashSet<String>,
) {
    let resp = egui::Frame::new()
        .fill(egui::Color32::from_rgb(35, 38, 45))
        .inner_margin(egui::Margin::symmetric(16, 7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let right_w = 156.0;
                ui.allocate_ui_with_layout(
                    egui::vec2((ui.available_width() - right_w).max(120.0), 0.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        muted_label(
                            ui,
                            language.text(
                                "History is saved in .collab/history.jsonl in this folder. Add .collab/ to .gitignore to keep it out of git.",
                            ),
                            12.0,
                        );
                    },
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(lucide_icon_button(LucideIcon::X))
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text(language.text("Dismiss"))
                        .clicked()
                    {
                        dismissed.insert(workspace.to_owned());
                    }
                    if ghost_button(ui, language.text("Copy .collab/"), true) {
                        ui.ctx().copy_text(".collab/".into());
                    }
                });
            });
        });
    ui.painter().line_segment(
        [
            resp.response.rect.left_bottom(),
            resp.response.rect.right_bottom(),
        ],
        egui::Stroke::new(1.0, border_subtle()),
    );
}

fn history_divider(ui: &mut egui::Ui, text: &str) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 22.0), egui::Sense::hover());
    let galley =
        ui.painter()
            .layout_no_wrap(text.to_owned(), egui::FontId::proportional(11.5), muted());
    let text_w = galley.size().x;
    let text_x = rect.center().x - text_w / 2.0;
    let text_y = rect.center().y - galley.size().y / 2.0;
    let stroke = egui::Stroke::new(1.0, border_subtle());
    if text_x - 10.0 > rect.left() {
        ui.painter().line_segment(
            [
                egui::pos2(rect.left(), rect.center().y),
                egui::pos2(text_x - 10.0, rect.center().y),
            ],
            stroke,
        );
    }
    if text_x + text_w + 10.0 < rect.right() {
        ui.painter().line_segment(
            [
                egui::pos2(text_x + text_w + 10.0, rect.center().y),
                egui::pos2(rect.right(), rect.center().y),
            ],
            stroke,
        );
    }
    ui.painter()
        .galley(egui::pos2(text_x, text_y), galley, muted());
}

fn collab_conversation(
    ui: &mut egui::Ui,
    language: LanguageId,
    view: &mut CollabView,
    state: &EngineState,
) {
    let now = if state.now > 0.0 {
        state.now
    } else {
        crate::collab::now_unix_ms()
    };

    if view.last_workspace != state.workspace.path {
        view.last_workspace.clone_from(&state.workspace.path);
        view.past_open = false;
    }

    // Optional one-line .gitignore banner pinned at the top of the conversation area
    if state
        .history
        .as_ref()
        .is_some_and(|history| history.gitignored == Some(false))
        && !view.dismissed_gitignore.contains(&state.workspace.path)
    {
        gitignore_banner(
            ui,
            language,
            &state.workspace.path,
            &mut view.dismissed_gitignore,
        );
    }

    let (sections, has_past_threads) = plan_conversation(state, view.past_open);
    if sections.is_empty() {
        let empty_desc = if view.solo {
            language.text(
                "No collaboration history in this folder yet. Type a request below to get started.",
            )
        } else {
            language.text(
                "Collaboration splits planning, work and review between two AIs. Single AI is faster and cheaper for quick questions.",
            )
        };
        centered_state(
            ui,
            None,
            language.text("What should we start with?"),
            empty_desc,
            None,
        );
        return;
    }

    egui::ScrollArea::vertical()
        .id_salt("collab-chat-log")
        .stick_to_bottom(true)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Frame::new()
                .inner_margin(egui::Margin::symmetric(20, 14))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 14.0;

                    for section in &sections {
                        match section {
                            ConversationSection::PastSummary(summary) => {
                                card(ui, border_subtle(), egui::Margin::symmetric(14, 11), 12, |ui| {
                                    ui.horizontal(|ui| {
                                        let toggle_w = 152.0;
                                        ui.allocate_ui_with_layout(
                                            egui::vec2(
                                                (ui.available_width() - toggle_w).max(140.0),
                                                0.0,
                                            ),
                                            egui::Layout::top_down(egui::Align::Min),
                                            |ui| {
                                                ui.spacing_mut().item_spacing.y = 3.0;
                                                ui.label(
                                                    egui::RichText::new(
                                                        language
                                                            .text("Loaded past history · {count} requests")
                                                            .replace(
                                                                "{count}",
                                                                &summary.count.to_string(),
                                                            ),
                                                    )
                                                    .size(13.0)
                                                    .strong()
                                                    .color(strong_text()),
                                                );
                                                muted_label(
                                                    ui,
                                                    past_summary_subtitle(language, summary, now),
                                                    12.0,
                                                );
                                            },
                                        );
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                let (raw_label, icon) = if view.past_open {
                                                    (
                                                        language.text("Hide past history ▴"),
                                                        LucideIcon::ChevronUp,
                                                    )
                                                } else {
                                                    (
                                                        language.text("Show past history ▾"),
                                                        LucideIcon::ChevronDown,
                                                    )
                                                };
                                                let toggle_label = strip_triangle_suffix(raw_label);
                                                let toggle_clicked = ui
                                                    .push_id("past-history-toggle", |ui| {
                                                        trailing_icon_button(
                                                            ui,
                                                            toggle_label,
                                                            icon,
                                                            TrailingIconButton {
                                                                font_size: 12.0,
                                                                strong: false,
                                                                text_color: strong_text(),
                                                                fill: bubble_fill(),
                                                                hover_fill: control_fill(),
                                                                border: border_strong(),
                                                                hover_border: border_strong(),
                                                                height: 26.0,
                                                            },
                                                            has_past_threads,
                                                        )
                                                        .clicked()
                                                    })
                                                    .inner;
                                                if toggle_clicked {
                                                    let clicked_at =
                                                        ui.ctx().input(|input| input.time);
                                                    if view.last_past_toggle_time
                                                        != Some(clicked_at)
                                                    {
                                                        view.last_past_toggle_time =
                                                            Some(clicked_at);
                                                        view.past_open = !view.past_open;
                                                    }
                                                }
                                            },
                                        );
                                    });
                                });
                            }
                            ConversationSection::PastThread(jobs) => {
                                ui.scope(|ui| {
                                    ui.multiply_opacity(0.65);
                                    collab_thread(
                                        ui,
                                        language,
                                        state,
                                        jobs,
                                        now,
                                        &mut view.expanded,
                                    );
                                });
                            }
                            ConversationSection::Divider(summary) => {
                                history_divider(ui, &history_divider_text(language, summary, now));
                            }
                            ConversationSection::CurrentThread(jobs) => {
                                collab_thread(
                                    ui,
                                    language,
                                    state,
                                    jobs,
                                    now,
                                    &mut view.expanded,
                                );
                            }
                        }
                    }
                });
        });
}

fn target_label(language: LanguageId, target: &str) -> String {
    match target {
        "claude" => language.text("Claude only").to_owned(),
        "gemini" => language.text("Gemini only").to_owned(),
        "" | "auto" => language.text("Auto").to_owned(),
        other => language
            .text("{agent} only")
            .replace("{agent}", agent_name(other)),
    }
}

fn prompt_meta_mode(language: LanguageId, target: &str, worker: &str) -> String {
    match worker {
        "claude" => language.text("Claude works").to_owned(),
        "gemini" => language.text("Gemini works").to_owned(),
        _ => target_label(language, target),
    }
}

fn collab_thread(
    ui: &mut egui::Ui,
    language: LanguageId,
    state: &EngineState,
    jobs: &[&Job],
    now: f64,
    expanded: &mut HashSet<String>,
) {
    let root = jobs
        .iter()
        .copied()
        .find(|job| job.from == "user")
        .or_else(|| jobs.first().copied());
    if let Some(root) = root {
        let prompt = root.prompt.trim();
        if !prompt.is_empty() {
            user_prompt_bubble(
                ui,
                language,
                prompt,
                root.at,
                &root.target,
                &root.worker,
                now,
            );
        }
    }
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 8.0;
        for job in jobs {
            if job.phase == "work" && job.round > 0 {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(13.0, 14.0), egui::Sense::hover());
                    crate::ui::components::icon::paint_centered_icon(
                        ui,
                        rect,
                        LucideIcon::CornerDownRight,
                        12.0,
                        muted(),
                    );
                    muted_label(ui, language.text("Applying requested changes"), 12.0);
                });
            }
            collab_step_card(ui, language, state, job, now, expanded);
        }
    });
}

fn user_prompt_bubble(
    ui: &mut egui::Ui,
    language: LanguageId,
    prompt: &str,
    at: f64,
    target: &str,
    worker: &str,
    now: f64,
) -> egui::Rect {
    let avail_w = ui.available_width().max(1.0);
    let pad_x = 15.0;
    let max_bubble_w = (avail_w * 0.78).max(160.0).min(avail_w);
    let max_text_w = (max_bubble_w - pad_x * 2.0).max(40.0);

    let galley = ui.painter().layout(
        prompt.to_owned(),
        egui::FontId::proportional(13.5),
        strong_text(),
        max_text_w,
    );
    let inner_w = (galley.size().x.ceil() + 2.0).clamp(24.0, max_text_w);
    let bubble_w = (inner_w + pad_x * 2.0).min(avail_w);
    let left_pad = (avail_w - bubble_w).max(0.0);

    let ago = ago_text(language, at, now);
    let mode = prompt_meta_mode(language, target, worker);
    let meta = if ago.is_empty() {
        mode
    } else {
        format!("{ago} · {mode}")
    };
    let meta_w = ui
        .painter()
        .layout_no_wrap(meta.clone(), egui::FontId::proportional(11.5), muted())
        .size()
        .x
        .ceil()
        .min(avail_w);
    let meta_left_pad = (avail_w - meta_w).max(0.0);

    let mut bubble_rect = egui::Rect::NOTHING;
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            if left_pad > 0.0 {
                ui.add_space(left_pad);
            }
            bubble_rect = egui::Frame::new()
                .fill(bubble_fill())
                .corner_radius(egui::CornerRadius {
                    nw: 14,
                    ne: 14,
                    sw: 14,
                    se: 4,
                })
                .inner_margin(egui::Margin::symmetric(15, 11))
                .show(ui, |ui| {
                    ui.set_width(inner_w);
                    ui.vertical(|ui| {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(prompt).size(13.5).color(strong_text()),
                            )
                            .wrap(),
                        );
                    });
                })
                .response
                .rect;
        });
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            if meta_left_pad > 0.0 {
                ui.add_space(meta_left_pad);
            }
            ui.label(egui::RichText::new(&meta).size(11.5).color(muted()));
        });
    });
    bubble_rect
}

fn file_chip(
    ui: &mut egui::Ui,
    text: &str,
    tooltip: Option<&str>,
    clickable: bool,
) -> egui::Response {
    let font = egui::FontId::monospace(11.0);
    let text_color = egui::Color32::from_rgb(207, 212, 220);
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font, text_color);
    let pad_x = 8.0;
    let pad_y = 3.0;
    let size = egui::vec2(
        (galley.size().x + pad_x * 2.0).ceil(),
        (galley.size().y + pad_y * 2.0).ceil(),
    );
    let sense = if clickable {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let response = if clickable {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    };
    ui.painter().rect(
        rect,
        egui::CornerRadius::same(6),
        egui::Color32::from_rgb(31, 34, 40),
        egui::Stroke::new(1.0, egui::Color32::from_rgb(50, 55, 66)),
        egui::StrokeKind::Inside,
    );
    let text_pos = egui::pos2(rect.left() + pad_x, rect.center().y - galley.size().y / 2.0);
    ui.painter().galley(text_pos, galley, text_color);
    if let Some(tip) = tooltip {
        response.on_hover_text(tip)
    } else {
        response
    }
}

/// 변경된 파일 칩 목록을 줄바꿈해 그린다. 접힌 상태에서는 처음 6개와 `+{count} more` 칩만 표시한다.
fn file_chips_row(
    ui: &mut egui::Ui,
    language: LanguageId,
    files: &[String],
    expanded: bool,
) -> (egui::Rect, bool) {
    let mut more_clicked = false;
    let response = ui
        .horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 5.0);
            let show_count = if expanded || files.len() <= FILE_CHIP_COLLAPSED_LIMIT {
                files.len()
            } else {
                FILE_CHIP_COLLAPSED_LIMIT
            };
            for file in &files[..show_count] {
                let short = truncate_path_prefix(file, FILE_CHIP_MAX_CHARS);
                let tooltip = (short != *file).then_some(file.as_str());
                file_chip(ui, &short, tooltip, false);
            }
            if files.len() > show_count {
                let remaining = files.len() - show_count;
                let label = language
                    .text("+{count} more")
                    .replace("{count}", &remaining.to_string());
                if file_chip(ui, &label, None, true).clicked() {
                    more_clicked = true;
                }
            }
        })
        .response;
    (response.rect, more_clicked)
}

fn collab_step_card(
    ui: &mut egui::Ui,
    language: LanguageId,
    state: &EngineState,
    job: &Job,
    now: f64,
    expanded: &mut HashSet<String>,
) {
    let is_live = job.status == "running";
    let (who_name, who_color) = if !job.agent.is_empty() {
        (agent_name(&job.agent), agent_color(&job.agent))
    } else if !job.target.is_empty() && job.target != "auto" {
        (agent_name(&job.target), agent_color(&job.target))
    } else {
        (language.text("Auto"), muted())
    };
    let border = if is_live {
        who_color.gamma_multiply(0.55)
    } else {
        border_subtle()
    };

    card(ui, border, egui::Margin::symmetric(15, 12), 13, |ui| {
        ui.spacing_mut().item_spacing.y = 7.0;

        // Top row: agent + phase + verdict + non-done status on left; duration/tokens on right
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 7.0;
            if is_live {
                dot(ui, who_color, 7.0);
            }
            ui.label(
                egui::RichText::new(who_name)
                    .size(12.5)
                    .strong()
                    .color(who_color),
            );
            if let Some(phase) = phase_label(language, job) {
                chip(ui, phase, phase_color(job));
            }
            if let Some((verdict, verdict_color)) = verdict_label(language, job) {
                chip(ui, verdict, verdict_color);
            }
            if matches!(
                job.status.as_str(),
                "running" | "queued" | "failed" | "stopped"
            ) {
                let (label, color) = status_label(language, &job.status);
                chip(ui, label, color);
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let stats = if is_live {
                    if job.started > 0.0 {
                        language.text("{time} elapsed").replace(
                            "{time}",
                            &duration_text(language, (now - job.started) / 1000.0),
                        )
                    } else {
                        String::new()
                    }
                } else {
                    let mut meta = Vec::new();
                    if job.ended > 0.0 && job.started > 0.0 {
                        meta.push(duration_text(language, (job.ended - job.started) / 1000.0));
                    }
                    if job.weighted > 0.0 {
                        meta.push(
                            language
                                .text("{tokens} tokens")
                                .replace("{tokens}", &tokens_text(job.weighted)),
                        );
                    }
                    meta.join(" · ")
                };
                if !stats.is_empty() {
                    ui.label(egui::RichText::new(stats).size(11.5).color(muted()));
                }
            });
        });

        // Body
        if is_live {
            muted_label(ui, language.text("Working on it…"), 13.0);
            if job.agent == "gemini" {
                if let Some(brain) = state.gemini.brain.as_ref().filter(|b| !b.feed.is_empty()) {
                    egui::Frame::new()
                        .fill(egui::Color32::from_rgb(30, 33, 39))
                        .corner_radius(egui::CornerRadius::same(9))
                        .inner_margin(egui::Margin::symmetric(11, 9))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.spacing_mut().item_spacing.y = 4.0;
                            for (index, item) in brain.feed.iter().take(5).enumerate() {
                                let color = if index == 0 { strong_text() } else { muted() };
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(format!("· {}", item.text))
                                            .font(egui::FontId::monospace(11.5))
                                            .color(color),
                                    )
                                    .wrap(),
                                );
                            }
                        });
                }
            }
        } else if job.status == "queued" {
            muted_label(ui, language.text("Waiting in queue…"), 13.0);
        } else {
            let text = if job.reply.trim().is_empty() {
                if job.error.is_empty() {
                    language.text("No reply").to_owned()
                } else {
                    job.error.clone()
                }
            } else {
                job.reply.clone()
            };
            let open = expanded.contains(&job.id);
            let (shown, cut) = if open {
                (text.trim().to_owned(), false)
            } else {
                preview(&text, REPLY_PREVIEW_CHARS)
            };
            ui.add(
                egui::Label::new(egui::RichText::new(&shown).size(13.5).color(strong_text()))
                    .wrap(),
            );
            if !job.error.is_empty() && !job.reply.trim().is_empty() {
                ui.add(
                    egui::Label::new(egui::RichText::new(&job.error).size(12.0).color(danger()))
                        .wrap(),
                );
            }
            if (cut || open)
                && ui
                    .link(
                        egui::RichText::new(if open {
                            language.text("Show less")
                        } else {
                            language.text("Show more")
                        })
                        .size(12.0)
                        .color(gemini_color()),
                    )
                    .clicked()
            {
                if open {
                    expanded.remove(&job.id);
                } else {
                    expanded.insert(job.id.clone());
                }
            }
        }

        // Changed files chips
        if !job.files.is_empty() {
            ui.add_space(2.0);
            let open = expanded.contains(&job.id);
            let (_, more_clicked) = file_chips_row(ui, language, &job.files, open);
            if more_clicked {
                expanded.insert(job.id.clone());
            }
        }
    });
}

/* ---------------- (3) bottom composer ---------------- */

fn collab_composer(
    ui: &mut egui::Ui,
    language: LanguageId,
    view: &mut CollabView,
    state: &EngineState,
) {
    let wrap_resp = egui::Frame::new()
        .inner_margin(egui::Margin { left: 20, right: 20, top: 10, bottom: 12 })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 8.0;

            // Queue preview strip when jobs are waiting
            if let Some(first) = state.queue.first() {
                let single_line = first.prompt.replace(['\r', '\n'], " ");
                let (short_prompt, _) = preview(&single_line, 40);
                egui::Frame::new()
                    .fill(egui::Color32::from_rgb(36, 39, 46))
                    .stroke(egui::Stroke::new(1.0, border_subtle()))
                    .corner_radius(egui::CornerRadius::same(8))
                    .inner_margin(egui::Margin::symmetric(10, 5))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            let right_w = 120.0;
                            ui.allocate_ui_with_layout(
                                egui::vec2((ui.available_width() - right_w).max(120.0), 0.0),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(
                                                language
                                                    .text("Queued {count} · \"{prompt}\"")
                                                    .replace("{count}", &state.queue.len().to_string())
                                                    .replace("{prompt}", &short_prompt),
                                            )
                                            .size(11.5)
                                            .color(strong_text()),
                                        )
                                        .truncate(),
                                    );
                                },
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.label(
                                        egui::RichText::new(
                                            language.text("Starts automatically when done"),
                                        )
                                        .size(11.5)
                                        .color(muted()),
                                    );
                                },
                            );
                        });
                    });
            }

            // Input card
            card(
                ui,
                border_strong(),
                egui::Margin { left: 12, right: 12, top: 10, bottom: 9 },
                14,
                |ui| {
                    ui.spacing_mut().item_spacing.y = 8.0;
                    let draft_id = ui.make_persistent_id("collab-draft");
                    let focused = ui.ctx().memory(|memory| memory.has_focus(draft_id));

                    // Track IME composition so Enter during Korean/CJK preedit does not send early.
                    let mut ime_event_seen = false;
                    if focused {
                        ui.input(|input| {
                            for event in &input.events {
                                if let egui::Event::Ime(ime) = event {
                                    ime_event_seen = true;
                                    if let egui::ImeEvent::Preedit { text, .. } = ime {
                                        view.ime_composing = !text.is_empty();
                                    } else if let egui::ImeEvent::Commit(_) = ime {
                                        view.ime_composing = false;
                                    }
                                }
                            }
                        });
                    } else {
                        view.ime_composing = false;
                    }
                    let ime_busy = view.ime_composing || ime_event_seen;
                    // Consume plain Enter before TextEdit runs so it sends instead of inserting a newline.
                    // Shift+Enter keeps Modifiers::SHIFT and passes through to TextEdit as a newline.
                    let enter_send = focused
                        && !ime_busy
                        && ui.input_mut(|input| {
                            input.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
                        });

                    let line_count =
                        view.draft.lines().count().max(1) + usize::from(view.draft.ends_with('\n'));
                    let rows = line_count.clamp(2, 5);
                    egui::ScrollArea::vertical()
                        .id_salt("collab-draft-scroll")
                        .max_height(104.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.add(
                                egui::TextEdit::multiline(&mut view.draft)
                                    .id(draft_id)
                                    .hint_text(
                                        egui::RichText::new(language.text(
                                            "What should they do? (Enter to send · Shift+Enter for newline)",
                                        ))
                                        .color(muted()),
                                    )
                                    .font(egui::FontId::proportional(13.5))
                                    .desired_rows(rows)
                                    .desired_width(f32::INFINITY)
                                    .frame(egui::Frame::NONE),
                            );
                        });

                    // Bottom bar: solo AI selector or collaboration role hint on left; Send button on right
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        // Set when the chosen AI cannot run yet: Send stays off and says why.
                        let mut blocked = false;
                        if view.solo {
                            let shown = shown_agents(view, state);
                            let runnable = runnable_agents(view, state);
                            let mut options: Vec<(&str, &str)> =
                                Vec::with_capacity(shown.len() + 1);
                            options.push(("auto", language.text("Auto")));
                            for id in &shown {
                                options.push((id.as_str(), agent_name(id)));
                            }
                            if let Some(target) =
                                segmented(ui, &options, &view.solo_target, !view.is_acting())
                            {
                                view.solo_target = target.to_owned();
                            }
                            if view.solo_target == "auto" {
                                if runnable.is_empty() {
                                    blocked = true;
                                    ui.label(
                                        egui::RichText::new(
                                            language.text("No AI that can run collaboration is on"),
                                        )
                                        .size(11.5)
                                        .color(muted()),
                                    );
                                } else if let Some(next_agent) =
                                    Some(state.next.agent.as_str()).filter(|id| !id.is_empty())
                                {
                                    let hint = language
                                        .text("{agent} answers")
                                        .replace("{agent}", agent_name(next_agent));
                                    ui.label(egui::RichText::new(hint).size(11.5).color(muted()));
                                }
                            } else if !agent_runnable(state, &view.solo_target) {
                                blocked = true;
                                let reason = state
                                    .agent(&view.solo_target)
                                    .map(|agent| agent.problem.as_str())
                                    .filter(|problem| !problem.is_empty())
                                    .unwrap_or("—");
                                ui.label(egui::RichText::new(reason).size(11.5).color(muted()));
                            } else if let Some(problem) = state
                                .agent(&view.solo_target)
                                .map(|agent| agent.problem.as_str())
                                .filter(|problem| !problem.is_empty())
                            {
                                ui.label(egui::RichText::new(problem).size(11.5).color(danger()));
                                if let Some(tool) =
                                    crate::collab::CliTool::from_agent_id(&view.solo_target)
                                {
                                    let btn_label = if problem.contains("실행 파일") {
                                        language.text("Install & Sign in")
                                    } else {
                                        language.text("Sign in")
                                    };
                                    if ghost_button(ui, btn_label, !view.is_acting()) {
                                        let done_msg = language
                                            .text("Opened CLI setup/login. Click 'Check again' in the top-right status menu once finished.")
                                            .to_owned();
                                        view.act(ui.ctx(), move || {
                                            crate::collab::launch_cli_setup_or_login(tool)
                                                .map(|_| Some(done_msg))
                                        });
                                    }
                                }
                            }
                        } else {
                            let runnable = runnable_agents(view, state);
                            let labels: Vec<(String, String)> =
                                std::iter::once(("auto".to_owned(), language.text("Auto").to_owned()))
                                    .chain(runnable.iter().map(|id| {
                                        (
                                            id.clone(),
                                            language
                                                .text("{agent} works")
                                                .replace("{agent}", agent_name(id)),
                                        )
                                    }))
                                    .collect();
                            let options: Vec<(&str, &str)> = labels
                                .iter()
                                .map(|(id, label)| (id.as_str(), label.as_str()))
                                .collect();
                            if let Some(pick) =
                                segmented(ui, &options, &view.worker_pick, !view.is_acting())
                            {
                                view.worker_pick = pick.to_owned();
                            }
                            if runnable.is_empty() {
                                // Only unsupported AIs (or none) are on: the engine would refuse.
                                blocked = true;
                                ui.label(
                                    egui::RichText::new(
                                        language.text("No AI that can run collaboration is on"),
                                    )
                                    .size(11.5)
                                    .color(muted()),
                                );
                            } else if let Some(hint) =
                                worker_pick_hint(language, &view.worker_pick, &runnable)
                                    .or_else(|| short_role_hint(language, state))
                            {
                                ui.label(egui::RichText::new(hint).size(11.5).color(muted()));
                            }
                        }

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let can_send =
                                !view.draft.trim().is_empty() && !view.is_acting() && !blocked;
                            let label = if view.is_acting() {
                                language.text("Sending…")
                            } else {
                                language.text("Send")
                            };
                            let send_clicked = button(ui, label, true, can_send);
                            if (send_clicked || enter_send) && can_send {
                                let prompt = view.draft.trim().to_owned();
                                view.draft.clear();
                                let body = ask_body(view, prompt);
                                view.act(ui.ctx(), move || {
                                    crate::collab::post("/api/ask", &body, CONTROL_TIMEOUT)
                                        .map(|_| None)
                                        .map_err(|error| control_error(language, error))
                                });
                            }
                            if view.solo {
                                let is_auto = view.solo_target == "auto";
                                let has_session = if is_auto {
                                    state.agents.iter().any(|agent| agent.can_continue_solo)
                                } else {
                                    state
                                        .agent(&view.solo_target)
                                        .is_some_and(|agent| agent.can_continue_solo)
                                };
                                if has_session
                                    && button(
                                        ui,
                                        language.text("New chat"),
                                        false,
                                        !view.is_acting(),
                                    )
                                {
                                    let agent_param = if is_auto {
                                        "all"
                                    } else {
                                        view.solo_target.as_str()
                                    };
                                    let body = serde_json::json!({
                                        "scope": "solo",
                                        "agent": agent_param,
                                    });
                                    let ok_text =
                                        language.text("Started a new conversation").to_owned();
                                    view.act(ui.ctx(), move || {
                                        crate::collab::post(
                                            "/api/new-session",
                                            &body,
                                            CONTROL_TIMEOUT,
                                        )
                                        .map(|_| Some(ok_text))
                                        .map_err(|error| control_error(language, error))
                                    });
                                }
                            }
                        });
                    });
                },
            );
        });

    ui.painter().line_segment(
        [
            wrap_resp.response.rect.left_top(),
            wrap_resp.response.rect.right_top(),
        ],
        egui::Stroke::new(1.0, border_subtle()),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_read_naturally() {
        let english = LanguageId::English;
        assert_eq!(duration_text(english, 42.0), "42s");
        assert_eq!(duration_text(english, 192.0), "3m 12s");
        assert_eq!(duration_text(english, 7_260.0), "2h 1m");
        assert_eq!(duration_text(english, 90_000.0), "1d 1h");
    }

    #[test]
    fn long_replies_are_cut_on_character_boundaries() {
        let (shown, cut) = preview(&"가".repeat(700), 600);
        assert!(cut);
        assert_eq!(shown.chars().count(), 601);
        assert_eq!(preview("  짧은 답  ", 600), ("짧은 답".to_owned(), false));
    }

    #[test]
    fn token_counts_are_compact() {
        assert_eq!(tokens_text(950.0), "950");
        assert_eq!(tokens_text(184_000.0), "184.0K");
        assert_eq!(tokens_text(2_500_000.0), "2.5M");
    }

    #[test]
    fn control_errors_explain_themselves() {
        assert_eq!(
            control_error(
                LanguageId::English,
                ControlError::Rejected("작업 폴더를 찾을 수 없어요".into()),
            ),
            "작업 폴더를 찾을 수 없어요"
        );
        assert_eq!(
            control_error(LanguageId::English, ControlError::Unreachable),
            "Couldn't reach the collaboration center"
        );
    }

    #[test]
    fn role_badges_follow_mode_and_solo_state() {
        use crate::collab::{Roles, Settings};

        let english = LanguageId::English;
        let mut state = EngineState {
            settings: Settings {
                mode: "auto".into(),
                ..Settings::default()
            },
            roles: Some(Roles {
                director: Some("claude".into()),
                worker: "gemini".into(),
                solo: false,
                reason: String::new(),
            }),
            ..EngineState::default()
        };
        assert_eq!(role_badge(english, &state, "claude"), Some("Director"));
        assert_eq!(role_badge(english, &state, "gemini"), Some("Worker"));

        state.roles = Some(Roles {
            director: None,
            worker: "gemini".into(),
            solo: true,
            reason: String::new(),
        });
        assert_eq!(role_badge(english, &state, "claude"), None);
        assert_eq!(role_badge(english, &state, "gemini"), Some("Working alone"));

        state.settings.mode = "claude".into();
        assert_eq!(role_badge(english, &state, "gemini"), None);
    }

    #[test]
    fn phase_and_verdict_labels_match_role_flow() {
        let english = LanguageId::English;
        let mut job = Job {
            phase: "plan".into(),
            from: "user".into(),
            ..Job::default()
        };
        assert_eq!(phase_label(english, &job), Some("Plan"));
        assert_eq!(verdict_label(english, &job), None);

        job.phase = "work".into();
        job.from = "claude".into();
        job.agent = "gemini".into();
        assert_eq!(phase_label(english, &job), Some("Work"));

        job.round = 1;
        assert_eq!(phase_label(english, &job), Some("Revision"));

        let review = Job {
            phase: "review".into(),
            from: "gemini".into(),
            agent: "claude".into(),
            verdict: "pass".into(),
            ..Job::default()
        };
        assert_eq!(phase_label(english, &review), Some("Review"));
        assert_eq!(verdict_label(english, &review), Some(("Passed", success())));

        let revise = Job {
            phase: "review".into(),
            verdict: "revise".into(),
            ..Job::default()
        };
        assert_eq!(
            verdict_label(english, &revise),
            Some(("Needs changes", danger()))
        );

        let legacy = Job::default();
        assert_eq!(phase_label(english, &legacy), None);
        assert_eq!(verdict_label(english, &legacy), None);
    }

    #[test]
    fn short_role_hint_follows_mode_and_solo() {
        use crate::collab::{Roles, Settings};

        let english = LanguageId::English;
        let mut state = EngineState {
            settings: Settings {
                mode: "auto".into(),
                ..Settings::default()
            },
            roles: Some(Roles {
                director: Some("claude".into()),
                worker: "gemini".into(),
                solo: false,
                reason: "long reason ignored".into(),
            }),
            ..EngineState::default()
        };
        assert_eq!(
            short_role_hint(english, &state).as_deref(),
            Some("Gemini works, Claude directs")
        );

        state.roles = Some(Roles {
            director: None,
            worker: "gemini".into(),
            solo: true,
            reason: String::new(),
        });
        assert_eq!(
            short_role_hint(english, &state).as_deref(),
            Some("Gemini working alone")
        );

        state.roles = None;
        assert_eq!(short_role_hint(english, &state), None);
    }

    #[test]
    fn ask_body_is_explicit_per_tab() {
        let mut view = CollabView::new();
        let body = ask_body(&view, "hi".into());
        assert_eq!(body["target"], "auto");
        assert!(body.get("cont").is_none());
        assert!(body.get("worker").is_none());

        view.worker_pick = "gemini".into();
        let body = ask_body(&view, "hi".into());
        assert_eq!(body["target"], "auto");
        assert_eq!(body["worker"], "gemini");
        assert!(body.get("cont").is_none());
        let pair = vec!["claude".to_owned(), "gemini".to_owned()];
        assert_eq!(
            worker_pick_hint(LanguageId::English, "gemini", &pair).as_deref(),
            Some("Gemini works, Claude directs")
        );
        assert_eq!(worker_pick_hint(LanguageId::English, "auto", &pair), None);
        // No one left to direct, or a pick that cannot run: no hint.
        let alone = vec!["claude".to_owned()];
        assert_eq!(
            worker_pick_hint(LanguageId::English, "claude", &alone),
            None
        );
        assert_eq!(worker_pick_hint(LanguageId::English, "codex", &pair), None);

        view.solo = true;
        let body = ask_body(&view, "hi".into());
        assert_eq!(body["target"], "solo-auto");
        assert_eq!(body["cont"], true);
        assert!(body.get("worker").is_none());

        view.solo_target = "gemini".into();
        let body = ask_body(&view, "hi".into());
        assert_eq!(body["target"], "gemini");
        assert_eq!(body["cont"], true);
        assert!(body.get("worker").is_none());

        // A third AI switched on in Settings is sent as is; the engine decides.
        view.solo_target = "codex".into();
        let body = ask_body(&view, "hi".into());
        assert_eq!(body["target"], "codex");
        assert!(body.get("worker").is_none());
    }

    #[test]
    fn agent_list_follows_settings_and_engine_support() {
        use crate::app_settings::SettingsFile;
        use crate::collab::Agent;
        use crate::providers::ProviderId;

        let mut settings = SettingsFile::default();
        settings.set_provider_enabled(ProviderId::Claude, true);
        settings.set_provider_enabled(ProviderId::Antigravity, true);
        assert_eq!(collab_agent_ids(&settings), ["claude", "gemini"]);
        settings.set_provider_enabled(ProviderId::Codex, true);
        settings.set_provider_enabled(ProviderId::Cursor, true);
        assert_eq!(
            collab_agent_ids(&settings),
            ["claude", "codex", "gemini", "cursor"]
        );
        settings.set_provider_enabled(ProviderId::Antigravity, false);
        assert_eq!(collab_agent_ids(&settings), ["claude", "codex", "cursor"]);

        let state = EngineState {
            agents: vec![
                Agent {
                    id: "claude".into(),
                    ..Agent::default()
                },
                Agent {
                    id: "codex".into(),
                    supported: false,
                    problem: "협업 CLI 미지원".into(),
                    ..Agent::default()
                },
            ],
            ..EngineState::default()
        };
        assert!(agent_runnable(&state, "claude"));
        assert!(!agent_runnable(&state, "codex"));
        // Not reported by the engine: Claude, Codex and Gemini are assumed runnable.
        assert!(agent_runnable(&state, "gemini"));
        assert!(!agent_runnable(&state, "cursor"));

        let mut view = CollabView::new();
        view.agents = vec!["codex".into(), "claude".into()];
        assert_eq!(runnable_agents(&view, &state), ["claude"]);

        // A pick that is no longer on the list falls back to Auto.
        view.solo_target = "gemini".into();
        view.worker_pick = "gemini".into();
        sync_agent_picks(&mut view, &state);
        assert_eq!(view.solo_target, "auto");
        assert_eq!(view.worker_pick, "auto");
        // An unsupported AI stays selectable on the solo tab (its status is shown).
        view.solo_target = "codex".into();
        sync_agent_picks(&mut view, &state);
        assert_eq!(view.solo_target, "codex");

        // Before Settings are known the engine's list is used.
        view.agents.clear();
        assert_eq!(shown_agents(&view, &state), ["claude", "codex"]);
        assert_eq!(
            shown_agents(&view, &EngineState::default()),
            ["claude", "codex", "gemini"]
        );
        assert_eq!(target_label(LanguageId::English, "codex"), "Codex only");
        assert_eq!(target_label(LanguageId::English, "claude"), "Claude only");
        assert_eq!(target_label(LanguageId::English, "auto"), "Auto");
    }

    #[test]
    fn agent_remaining_percent_prefers_headroom_then_session() {
        use crate::collab::{Agent, AgentUsage, Usage, UsageWindow};

        let state = EngineState {
            agents: vec![
                Agent {
                    id: "claude".into(),
                    headroom: Some(47.4),
                    ..Agent::default()
                },
                Agent {
                    id: "gemini".into(),
                    headroom: None,
                    ..Agent::default()
                },
            ],
            usage: Usage {
                fresh: true,
                claude: AgentUsage {
                    headroom: Some(47.0),
                    session: Some(UsageWindow {
                        used: 30.0,
                        resets_at: 0.0,
                    }),
                    weekly: None,
                },
                gemini: AgentUsage {
                    headroom: None,
                    session: Some(UsageWindow {
                        used: 35.2,
                        resets_at: 0.0,
                    }),
                    weekly: None,
                },
                extra: [(
                    "codex".to_owned(),
                    serde_json::json!({ "headroom": null, "session": { "used": 20.0, "resetsAt": 0 } }),
                )]
                .into_iter()
                .collect(),
            },
            ..EngineState::default()
        };
        assert_eq!(agent_remaining_percent(&state, "claude"), Some(47));
        assert_eq!(agent_remaining_percent(&state, "gemini"), Some(65));
        assert_eq!(agent_remaining_percent(&state, "codex"), Some(80));
        assert_eq!(agent_remaining_percent(&state, "grok"), None);
        assert_eq!(
            agent_remaining_percent(&EngineState::default(), "gemini"),
            None
        );
    }

    #[test]
    fn past_summary_and_divider_format_outcomes() {
        let english = LanguageId::English;
        let now = 1_700_000_000_000.0;
        let summary = HistorySummary {
            count: 3,
            last: HistorySummaryLast {
                prompt: "Resize chat text\nand adjust spacing".into(),
                verdict: "pass".into(),
                status: "done".into(),
                at: now - 7_200_000.0,
            },
            since: now - 86_400_000.0,
        };
        assert_eq!(
            past_summary_subtitle(english, &summary, now),
            "Last task: \"Resize chat text and adjust spacing\" · Review passed · 2h ago"
        );
        assert_eq!(
            history_divider_text(english, &summary, now),
            "Work up to 2h ago · 3 requests · Last: Review passed"
        );

        let stopped = HistorySummaryLast {
            prompt: "Stop test".into(),
            verdict: String::new(),
            status: "stopped".into(),
            at: 0.0,
        };
        assert_eq!(
            history_outcome_label(english, &stopped),
            ("Stopped", muted())
        );
        let failed = HistorySummaryLast {
            prompt: "Fail test".into(),
            verdict: String::new(),
            status: "failed".into(),
            at: 0.0,
        };
        assert_eq!(
            history_outcome_label(english, &failed),
            ("Failed", danger())
        );
        assert_eq!(truncate_name("short", 10), "short");
        assert_eq!(
            truncate_name("Claude-Code-Usage-Monitor-main", 10),
            "Claude-Co…"
        );
    }

    #[test]
    fn split_past_threads_and_plan_handle_past_only_mixed_and_current_only() {
        use crate::collab::History;

        // Default view starts with past history collapsed.
        assert!(!CollabView::new().past_open);

        let past_job = Job {
            id: "j_past".into(),
            thread: "j_past".into(),
            at: 100.0,
            ended: 200.0,
            prompt: "Past question".into(),
            from: "user".into(),
            target: "gemini".into(),
            status: "done".into(),
            past: true,
            ..Job::default()
        };
        let mixed_past = Job {
            id: "j_mix_1".into(),
            thread: "j_mix".into(),
            at: 300.0,
            prompt: "Started earlier".into(),
            from: "user".into(),
            status: "done".into(),
            past: true,
            ..Job::default()
        };
        let mixed_current = Job {
            id: "j_mix_2".into(),
            thread: "j_mix".into(),
            at: 400.0,
            prompt: "Started earlier".into(),
            from: "claude".into(),
            status: "done".into(),
            past: false,
            ..Job::default()
        };
        let current_job = Job {
            id: "j_now".into(),
            thread: "j_now".into(),
            at: 500.0,
            prompt: "Current question".into(),
            from: "user".into(),
            status: "done".into(),
            past: false,
            ..Job::default()
        };

        // 1) Past history only (even if history.summary is absent, it still collapses behind a summary card).
        let past_only = EngineState {
            jobs: vec![past_job.clone()],
            ..EngineState::default()
        };
        let split = split_past_threads(past_only.threads());
        assert_eq!(split.past.len(), 1);
        assert!(split.current.is_empty());

        let (collapsed, has_past) = plan_conversation(&past_only, false);
        assert!(has_past);
        assert_eq!(collapsed.len(), 2);
        assert!(matches!(collapsed[0], ConversationSection::PastSummary(ref s) if s.count == 1));
        assert!(matches!(collapsed[1], ConversationSection::Divider(_)));

        let (expanded, has_past) = plan_conversation(&past_only, true);
        assert!(has_past);
        assert_eq!(expanded.len(), 3);
        assert!(matches!(expanded[0], ConversationSection::PastSummary(_)));
        assert!(
            matches!(expanded[1], ConversationSection::PastThread(ref jobs) if jobs.len() == 1)
        );
        assert!(matches!(expanded[2], ConversationSection::Divider(_)));

        // 2) Both past and current (plus a mixed thread whose second job is past=false -> treated as current).
        let both = EngineState {
            history: Some(History {
                summary: Some(HistorySummary {
                    count: 1,
                    last: HistorySummaryLast {
                        prompt: "Past question".into(),
                        verdict: String::new(),
                        status: "done".into(),
                        at: 200.0,
                    },
                    since: 100.0,
                }),
                file: ".collab/history.jsonl".into(),
                gitignored: Some(true),
            }),
            jobs: vec![past_job, mixed_past, mixed_current, current_job.clone()],
            ..EngineState::default()
        };
        let split = split_past_threads(both.threads());
        assert_eq!(split.past.len(), 1);
        assert_eq!(split.current.len(), 2);
        assert_eq!(split.current[0].len(), 2);

        let (collapsed, _) = plan_conversation(&both, false);
        assert_eq!(collapsed.len(), 4);
        assert!(matches!(collapsed[0], ConversationSection::PastSummary(_)));
        assert!(matches!(collapsed[1], ConversationSection::Divider(_)));
        assert!(
            matches!(collapsed[2], ConversationSection::CurrentThread(ref jobs) if jobs[0].id == "j_mix_1")
        );
        assert!(
            matches!(collapsed[3], ConversationSection::CurrentThread(ref jobs) if jobs[0].id == "j_now")
        );

        let (expanded, _) = plan_conversation(&both, true);
        assert_eq!(expanded.len(), 5);
        assert!(matches!(expanded[0], ConversationSection::PastSummary(_)));
        assert!(
            matches!(expanded[1], ConversationSection::PastThread(ref jobs) if jobs[0].id == "j_past")
        );
        assert!(matches!(expanded[2], ConversationSection::Divider(_)));
        assert!(matches!(expanded[3], ConversationSection::CurrentThread(_)));
        assert!(matches!(expanded[4], ConversationSection::CurrentThread(_)));

        // 3) No past history (current only, and completely empty).
        let current_only = EngineState {
            jobs: vec![current_job],
            ..EngineState::default()
        };
        let split = split_past_threads(current_only.threads());
        assert!(split.past.is_empty());
        assert_eq!(split.current.len(), 1);
        let (sections, has_past) = plan_conversation(&current_only, false);
        assert!(!has_past);
        assert_eq!(sections.len(), 1);
        assert!(matches!(sections[0], ConversationSection::CurrentThread(_)));

        let empty_state = EngineState::default();
        let (empty_sections, empty_has_past) = plan_conversation(&empty_state, false);
        assert!(!empty_has_past);
        assert!(empty_sections.is_empty());
    }

    #[test]
    fn strip_triangle_suffix_removes_missing_glyphs() {
        assert_eq!(
            strip_triangle_suffix("Show past history ▾"),
            "Show past history"
        );
        assert_eq!(
            strip_triangle_suffix("Hide past history ▴"),
            "Hide past history"
        );
        assert_eq!(
            strip_triangle_suffix("지난 기록 펼치기 ▾"),
            "지난 기록 펼치기"
        );
        assert_eq!(strip_triangle_suffix("지난 기록 접기 ▴"), "지난 기록 접기");
    }

    #[test]
    fn user_prompt_bubble_and_usage_pills_lay_out_with_visible_bounds() {
        let context = egui::Context::default();
        crate::ui::theme::configure_style(&context, LanguageId::English);
        let mut bubble_rect = egui::Rect::NOTHING;
        let mut claude_rect = egui::Rect::NOTHING;
        let mut gemini_rect = egui::Rect::NOTHING;

        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(720.0, 400.0),
            )),
            ..Default::default()
        };
        let mut output = context.run_ui(input, |ui| {
            ui.set_width(600.0);
            bubble_rect = user_prompt_bubble(
                ui,
                LanguageId::English,
                "Tell me the first heading line of README.md.",
                1_700_000_000_000.0,
                "gemini",
                "",
                1_700_000_001_000.0,
            );

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                gemini_rect = usage_pill(ui, "gemini", gemini_color(), Some(46), false, "tip").rect;
                claude_rect = usage_pill(ui, "claude", claude_color(), Some(35), false, "tip").rect;
            });
        });
        output.textures_delta.clear();

        assert!(
            bubble_rect.width() > 60.0 && bubble_rect.width() < 500.0,
            "bubble width: {}",
            bubble_rect.width()
        );
        assert!(
            bubble_rect.height() >= 24.0 && bubble_rect.height() < 120.0,
            "bubble height: {}",
            bubble_rect.height()
        );
        assert!(
            bubble_rect.right() > 550.0,
            "bubble should be right-aligned: {:?}",
            bubble_rect
        );
        assert!(claude_rect.width() > 40.0 && gemini_rect.width() > 40.0);
        assert!(
            claude_rect.right() < gemini_rect.left(),
            "Claude pill ({:?}) should sit left of Gemini pill ({:?})",
            claude_rect,
            gemini_rect
        );
    }

    #[test]
    fn filter_state_separates_solo_and_collab_threads() {
        let state = EngineState {
            jobs: vec![
                Job {
                    id: "1".into(),
                    thread: "t-collab".into(),
                    target: "auto".into(),
                    at: 1.0,
                    ..Default::default()
                },
                Job {
                    id: "2".into(),
                    thread: "t-collab".into(),
                    target: "gemini".into(),
                    at: 2.0,
                    ..Default::default()
                },
                Job {
                    id: "3".into(),
                    thread: "t-solo".into(),
                    target: "claude".into(),
                    at: 3.0,
                    ..Default::default()
                },
                Job {
                    id: "4".into(),
                    thread: "t-codex".into(),
                    target: "codex".into(),
                    at: 4.0,
                    ..Default::default()
                },
                Job {
                    id: "5".into(),
                    thread: "t-legacy".into(),
                    target: String::new(),
                    at: 5.0,
                    ..Default::default()
                },
            ],
            ..EngineState::default()
        };
        let collab = filter_state_for_tab(&state, false);
        assert_eq!(collab.jobs.len(), 2);
        assert!(collab.jobs.iter().all(|j| j.thread == "t-collab"));

        // A third AI's single-AI thread belongs to the solo tab too.
        let solo = filter_state_for_tab(&state, true);
        assert_eq!(solo.jobs.len(), 2);
        assert_eq!(solo.jobs[0].thread, "t-solo");
        assert_eq!(solo.jobs[1].thread, "t-codex");
    }

    #[test]
    fn prompt_meta_mode_prefers_pinned_worker() {
        assert_eq!(
            prompt_meta_mode(LanguageId::English, "auto", "claude"),
            "Claude works"
        );
        assert_eq!(
            prompt_meta_mode(LanguageId::English, "auto", "gemini"),
            "Gemini works"
        );
        assert_eq!(prompt_meta_mode(LanguageId::English, "auto", ""), "Auto");
        assert_eq!(
            prompt_meta_mode(LanguageId::English, "gemini", ""),
            "Gemini only"
        );
    }

    #[test]
    fn file_chips_row_wraps_compactly_with_many_files() {
        let long_path = "src/studio_app/very/deeply/nested/directory/structure/studio_collab.rs";
        let truncated = truncate_path_prefix(long_path, FILE_CHIP_MAX_CHARS);
        assert_eq!(truncated.chars().count(), FILE_CHIP_MAX_CHARS);
        assert!(truncated.starts_with('…'));
        assert!(truncated.ends_with("studio_collab.rs"));
        assert_eq!(
            truncate_path_prefix("src/collab.rs", FILE_CHIP_MAX_CHARS),
            "src/collab.rs"
        );

        let files: Vec<String> = (1..=18)
            .map(|i| {
                if i == 1 {
                    long_path.to_owned()
                } else {
                    format!("src/locales/l{i:02}.toml")
                }
            })
            .collect();

        let context = egui::Context::default();
        crate::ui::theme::configure_style(&context, LanguageId::English);
        let mut collapsed_rect = egui::Rect::NOTHING;
        let mut expanded_rect = egui::Rect::NOTHING;

        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(720.0, 600.0),
            )),
            ..Default::default()
        };
        let mut output = context.run_ui(input, |ui| {
            ui.set_width(560.0);
            collapsed_rect = file_chips_row(ui, LanguageId::English, &files, false).0;
            expanded_rect = file_chips_row(ui, LanguageId::English, &files, true).0;
        });
        output.textures_delta.clear();

        // 7 chips (6 files + "+12 more") fit in at most 4 rows at 560px. Before the
        // fix, chips pushed past the edge wrapped one character per line and the
        // row grew to hundreds of pixels.
        assert!(
            collapsed_rect.height() > 12.0 && collapsed_rect.height() <= 110.0,
            "접힌 칩 줄 높이가 4줄 이내여야 함: {}",
            collapsed_rect.height()
        );
        assert!(
            expanded_rect.height() > collapsed_rect.height() && expanded_rect.height() <= 280.0,
            "펼친 칩 줄 높이가 비정상적으로 길어지지 않아야 함: {}",
            expanded_rect.height()
        );
    }

    #[test]
    fn collab_conversation_toggles_past_history_on_click() {
        use crate::collab::Workspace;

        fn find_text_rect_in_shape(
            shape: &egui::epaint::Shape,
            needle: &str,
        ) -> Option<egui::Rect> {
            match shape {
                egui::epaint::Shape::Text(text) if text.galley.job.text.contains(needle) => {
                    Some(egui::Rect::from_min_size(text.pos, text.galley.size()))
                }
                egui::epaint::Shape::Vec(shapes) => shapes
                    .iter()
                    .find_map(|child| find_text_rect_in_shape(child, needle)),
                _ => None,
            }
        }

        fn find_text_rect(
            shapes: &[egui::epaint::ClippedShape],
            needle: &str,
        ) -> Option<egui::Rect> {
            shapes
                .iter()
                .find_map(|clipped| find_text_rect_in_shape(&clipped.shape, needle))
        }

        let context = egui::Context::default();
        crate::ui::theme::configure_style(&context, LanguageId::English);
        let mut view = CollabView::new();
        let state = EngineState {
            now: 1_700_000_000_000.0,
            workspace: Workspace {
                path: r"C:\work\demo".into(),
                name: "demo".into(),
                ok: true,
            },
            jobs: vec![
                Job {
                    id: "past-1".into(),
                    thread: "past-1".into(),
                    at: 1_699_999_000_000.0,
                    ended: 1_699_999_010_000.0,
                    prompt: "First past task".into(),
                    from: "user".into(),
                    target: "auto".into(),
                    agent: "claude".into(),
                    status: "done".into(),
                    reply: "First reply".into(),
                    past: true,
                    ..Job::default()
                },
                Job {
                    id: "past-2".into(),
                    thread: "past-2".into(),
                    at: 1_699_999_100_000.0,
                    ended: 1_699_999_110_000.0,
                    prompt: "Second past task".into(),
                    from: "user".into(),
                    target: "auto".into(),
                    agent: "gemini".into(),
                    status: "done".into(),
                    reply: "Second reply".into(),
                    past: true,
                    ..Job::default()
                },
            ],
            ..EngineState::default()
        };

        let screen_rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(720.0, 500.0));
        let run_frame = |view: &mut CollabView, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(screen_rect),
                events,
                ..Default::default()
            };
            let mut output = context.run_ui(input, |ui| {
                collab_conversation(ui, LanguageId::English, view, &state);
            });
            output.textures_delta.clear();
            output.shapes
        };

        // 초기 프레임: 접힌 상태에서 "Show past history" 버튼 위치를 찾는다.
        let shapes = run_frame(&mut view, Vec::new());
        assert!(!view.past_open);
        let show_rect = find_text_rect(&shapes, "Show past history")
            .expect("Show past history 버튼이 그려져야 함");
        let show_center = show_rect.center();

        // 누름 -> 뗌 후 펼쳐져야 한다.
        run_frame(
            &mut view,
            vec![
                egui::Event::PointerMoved(show_center),
                egui::Event::PointerButton {
                    pos: show_center,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        run_frame(
            &mut view,
            vec![
                egui::Event::PointerMoved(show_center),
                egui::Event::PointerButton {
                    pos: show_center,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        assert!(view.past_open, "클릭 후 지난 기록이 펼쳐져야 함");

        // 펼친 뒤 라벨이 "Hide past history"로 바뀌고 지난 작업이 보인다.
        let shapes = run_frame(&mut view, vec![egui::Event::PointerMoved(show_center)]);
        let hide_rect = find_text_rect(&shapes, "Hide past history")
            .expect("펼친 뒤 Hide past history 버튼이 그려져야 함");
        assert!(
            find_text_rect(&shapes, "First past task").is_some(),
            "펼친 뒤 지난 작업 프롬프트가 그려져야 함"
        );

        // 다시 클릭하면 접혀야 한다.
        let hide_center = hide_rect.center();
        run_frame(
            &mut view,
            vec![
                egui::Event::PointerMoved(hide_center),
                egui::Event::PointerButton {
                    pos: hide_center,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        run_frame(
            &mut view,
            vec![
                egui::Event::PointerMoved(hide_center),
                egui::Event::PointerButton {
                    pos: hide_center,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        assert!(!view.past_open, "다시 클릭하면 지난 기록이 접혀야 함");
    }
}
