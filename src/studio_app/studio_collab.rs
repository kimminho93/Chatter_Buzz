//! Collaboration page: what the Claude ↔ Gemini engine is doing, each agent's
//! model and remaining usage, and the conversation of the current thread, with
//! controls to start the engine, choose the work folder, mode and models, send
//! work and stop it.
//!
//! Engine state is fetched on a worker thread once a second while the page is
//! open, and every control request runs on its own worker thread, so a slow or
//! missing engine never stalls the dashboard.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};

use super::*;
use crate::collab::{CollabStatus, ControlError, EngineState, Job, ModelList, StartError};
use crate::ui::theme::{danger, success};

const REFRESH_EVERY: Duration = Duration::from_secs(1);
const FETCH_TIMEOUT: Duration = Duration::from_millis(1500);
const CONTROL_TIMEOUT: Duration = Duration::from_secs(5);
const MODELS_TIMEOUT: Duration = Duration::from_secs(40);
const START_GRACE: Duration = Duration::from_secs(12);
const NOTICE_FOR: Duration = Duration::from_secs(6);
const REPLY_PREVIEW_CHARS: usize = 600;

const CARD_RADIUS: u8 = 16;
const CARD_PADDING: i8 = 20;

fn claude_color() -> egui::Color32 {
    egui::Color32::from_rgb(238, 142, 107)
}
fn gemini_color() -> egui::Color32 {
    egui::Color32::from_rgb(106, 156, 247)
}
fn agent_color(id: &str) -> egui::Color32 {
    if id == "claude" {
        claude_color()
    } else if id == "gemini" {
        gemini_color()
    } else {
        muted()
    }
}
fn agent_name(id: &str) -> &'static str {
    match id {
        "claude" => "Claude",
        "gemini" => "Gemini",
        _ => "?",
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
    draft: String,
    confirm_stop: bool,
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
            draft: String::new(),
            confirm_stop: false,
        }
    }

    fn refresh(&mut self, context: &egui::Context) {
        let forced = self.refresh_now.swap(false, Ordering::AcqRel);
        let due = forced || self.last_request.is_none_or(|at| at.elapsed() >= REFRESH_EVERY);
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
        let _ = std::thread::Builder::new().name("collab-models".into()).spawn(move || {
            let list = crate::collab::read_connection()
                .and_then(|connection| crate::collab::fetch_models(&connection, MODELS_TIMEOUT));
            *models.lock().unwrap_or_else(|error| error.into_inner()) = list;
            context.request_repaint();
        });
    }

    fn snapshot(&self) -> Option<CollabStatus> {
        self.status.lock().unwrap_or_else(|error| error.into_inner()).clone()
    }

    fn model_list(&self) -> Option<ModelList> {
        self.models.lock().unwrap_or_else(|error| error.into_inner()).clone()
    }

    fn current_notice(&self) -> Option<Notice> {
        let mut notice = self.notice.lock().unwrap_or_else(|error| error.into_inner());
        if notice.as_ref().is_some_and(|notice| notice.at.elapsed() > NOTICE_FOR) {
            *notice = None;
        }
        notice.clone()
    }

    fn is_acting(&self) -> bool {
        self.acting.load(Ordering::Acquire)
    }

    /// Run a control request off the UI thread. `Ok(Some(text))` and errors
    /// are shown as a notice; the page then refreshes at once.
    fn act(&self, context: &egui::Context, job: impl FnOnce() -> Result<Option<String>, String> + Send + 'static) {
        if self.acting.swap(true, Ordering::AcqRel) {
            return;
        }
        let acting = Arc::clone(&self.acting);
        let notice = Arc::clone(&self.notice);
        let refresh_now = Arc::clone(&self.refresh_now);
        let context = context.clone();
        let spawned = std::thread::Builder::new().name("collab-action".into()).spawn(move || {
            let result = job();
            let next = match result {
                Ok(Some(text)) => Some(Notice { text, error: false, at: Instant::now() }),
                Ok(None) => None,
                Err(text) => Some(Notice { text, error: true, at: Instant::now() }),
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
}

fn control_error(language: LanguageId, error: ControlError) -> String {
    match error {
        ControlError::Unreachable => language.text("Couldn't reach the collaboration center").to_owned(),
        ControlError::Rejected(reason) => reason,
    }
}

/* ---------------- formatting ---------------- */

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

fn is_phase_step(job: &Job) -> bool {
    matches!(job.phase.as_str(), "work" | "review") && job.from != "user"
}

fn transition_text(language: LanguageId, job: &Job) -> String {
    let reason = job.reason.trim();
    if !reason.is_empty() {
        return reason.to_owned();
    }
    let target = if !job.agent.is_empty() {
        job.agent.as_str()
    } else if job.from == "claude" {
        "gemini"
    } else if job.from == "gemini" {
        "claude"
    } else {
        ""
    };
    let from = agent_name(&job.from);
    let to = agent_name(target);
    match job.phase.as_str() {
        "work" if job.round > 0 => language.text("Revision requested → {agent} reworking").replace("{agent}", to),
        "work" => language.text("{from} planned → {to} working").replace("{from}", from).replace("{to}", to),
        "review" => language.text("{from} finished → {to} reviewing").replace("{from}", from).replace("{to}", to),
        _ => String::new(),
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

/* ---------------- drawing helpers ---------------- */

fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::new()
        .fill(card_fill())
        .corner_radius(egui::CornerRadius::same(CARD_RADIUS))
        .inner_margin(egui::Margin::same(CARD_PADDING))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

fn chip(ui: &mut egui::Ui, text: &str, color: egui::Color32) {
    egui::Frame::new()
        .fill(color.gamma_multiply(0.16))
        .corner_radius(egui::CornerRadius::same(10))
        .inner_margin(egui::Margin::symmetric(8, 2))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(text).size(12.0).strong().color(color));
        });
}

fn dot(ui: &mut egui::Ui, color: egui::Color32, size: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), size / 2.0, color);
}

fn avatar(ui: &mut egui::Ui, text: &str, color: egui::Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(30.0, 30.0), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), 15.0, color.gamma_multiply(0.2));
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, text, egui::FontId::proportional(12.0), color);
}

fn muted_label(ui: &mut egui::Ui, text: impl Into<String>, size: f32) {
    ui.add(egui::Label::new(egui::RichText::new(text.into()).size(size).color(muted())).wrap());
}

fn key_value(ui: &mut egui::Ui, key: &str, value: &str, value_color: egui::Color32) {
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(key).size(13.0).color(muted()));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add(egui::Label::new(egui::RichText::new(value).size(13.0).color(value_color)).truncate());
        });
    });
}

/// A filled button. `primary` is the one main action on a card.
fn button(ui: &mut egui::Ui, text: &str, primary: bool, enabled: bool) -> bool {
    let (fill, color) = if primary { (primary_fill(), primary_text()) } else { (control_fill(), strong_text()) };
    ui.add_enabled(
        enabled,
        egui::Button::new(egui::RichText::new(text).size(14.0).strong().color(color))
            .fill(fill)
            .stroke(egui::Stroke::NONE)
            .corner_radius(egui::CornerRadius::same(12))
            .min_size(egui::vec2(0.0, 36.0)),
    )
    .on_hover_cursor(egui::CursorIcon::PointingHand)
    .clicked()
}

fn danger_button(ui: &mut egui::Ui, text: &str) -> bool {
    ui.add(
        egui::Button::new(egui::RichText::new(text).size(14.0).strong().color(egui::Color32::WHITE))
            .fill(danger())
            .stroke(egui::Stroke::NONE)
            .corner_radius(egui::CornerRadius::same(12))
            .min_size(egui::vec2(0.0, 36.0)),
    )
    .clicked()
}

fn text_button(ui: &mut egui::Ui, text: &str) -> bool {
    ui.add(egui::Button::new(egui::RichText::new(text).size(13.0).color(muted())).frame(false))
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

/// Toss-style segmented control. Returns the option the user picked.
fn segmented<'a>(ui: &mut egui::Ui, options: &[(&'a str, &str)], selected: &str, enabled: bool) -> Option<&'a str> {
    let mut picked = None;
    egui::Frame::new()
        .fill(control_fill().gamma_multiply(0.6))
        .corner_radius(egui::CornerRadius::same(12))
        .inner_margin(egui::Margin::same(4))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for (value, label) in options {
                    let on = *value == selected;
                    let response = ui.add_enabled(
                        enabled,
                        egui::Button::new(
                            egui::RichText::new(*label).size(14.0).strong().color(if on { strong_text() } else { muted() }),
                        )
                        .fill(if on { control_fill() } else { egui::Color32::TRANSPARENT })
                        .stroke(egui::Stroke::NONE)
                        .corner_radius(egui::CornerRadius::same(9))
                        .min_size(egui::vec2(88.0, 32.0)),
                    );
                    if response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() && !on {
                        picked = Some(*value);
                    }
                }
            });
        });
    picked
}

/* ---------------- page ---------------- */

impl StudioApp {
    pub(super) fn collab_page(&mut self, ui: &mut egui::Ui) {
        let language = self.language();
        let owner = self.owner;
        let view = &mut self.collab;
        view.refresh(ui.ctx());
        ui.ctx().request_repaint_after(REFRESH_EVERY);
        let status = view.snapshot();
        if matches!(status, Some(CollabStatus::Connected(_))) {
            view.starting_since = None;
            view.ensure_models(ui.ctx());
        }
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            egui::Frame::new()
                .inner_margin(egui::Margin { left: 32, right: 32, top: 24, bottom: 32 })
                .show(ui, |ui| {
                    ui.set_max_width(880.0);
                    ui.spacing_mut().item_spacing.y = 14.0;
                    if let Some(notice) = view.current_notice() {
                        let color = if notice.error { danger() } else { success() };
                        egui::Frame::new()
                            .fill(color.gamma_multiply(0.14))
                            .corner_radius(egui::CornerRadius::same(12))
                            .inner_margin(egui::Margin::symmetric(14, 10))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.add(egui::Label::new(egui::RichText::new(&notice.text).size(14.0).color(color)).wrap());
                            });
                    }
                    match status {
                        None => muted_label(ui, language.text("Checking the collaboration center…"), 15.0),
                        Some(CollabStatus::Off | CollabStatus::Unreachable) => collab_off(ui, language, view),
                        Some(CollabStatus::Connected(state)) => collab_connected(ui, language, owner, view, &state),
                    }
                });
        });
    }
}

fn collab_off(ui: &mut egui::Ui, language: LanguageId, view: &mut CollabView) {
    let starting = view.starting_since.is_some_and(|at| at.elapsed() < START_GRACE);
    if view.starting_since.is_some() && !starting {
        view.starting_since = None;
        *view.notice.lock().unwrap_or_else(|error| error.into_inner()) = Some(Notice {
            text: language.text("The collaboration center didn't start. See engine.log in the collab folder.").to_owned(),
            error: true,
            at: Instant::now(),
        });
    }
    card(ui, |ui| {
        ui.label(
            egui::RichText::new(language.text("The collaboration center is off")).size(24.0).strong().color(strong_text()),
        );
        muted_label(ui, language.text("Turn it on to give Claude and Gemini work from here."), 14.0);
        ui.add_space(4.0);
        let label = if starting { language.text("Starting…") } else { language.text("Start the collaboration center") };
        if button(ui, label, true, !starting && !view.is_acting()) {
            view.starting_since = Some(Instant::now());
            let language_for_job = language;
            view.act(ui.ctx(), move || match crate::collab::start_engine() {
                Ok(()) => Ok(None),
                Err(StartError::NodeMissing) => Err(language_for_job
                    .text("Node.js is required. Install it from nodejs.org and try again.")
                    .to_owned()),
                Err(StartError::NoFreePort) => {
                    Err(language_for_job.text("Ports 8787 to 8799 are all in use.").to_owned())
                }
                Err(StartError::Failed(reason)) => Err(reason),
            });
        }
    });
}

fn collab_connected(ui: &mut egui::Ui, language: LanguageId, owner: isize, view: &mut CollabView, state: &EngineState) {
    if state.running.is_none() {
        view.confirm_stop = false;
    }
    collab_status_card(ui, language, owner, view, state);
    if !state.workspace.ok {
        collab_folder_card(ui, language, owner, view);
    }
    collab_mode_row(ui, language, view, state);
    let models = view.model_list();
    ui.columns(2, |columns| {
        for (column, id) in columns.iter_mut().zip(["claude", "gemini"]) {
            collab_agent_card(column, language, view, state, models.as_ref(), id);
        }
    });
    collab_composer(ui, language, view, state);
    collab_conversation(ui, language, view, state);
}

fn pick_folder(ui: &egui::Ui, language: LanguageId, owner: isize, view: &CollabView) {
    if let Some(folder) = choose_folder(owner, language.text("Choose a work folder")) {
        let body = serde_json::json!({ "workspace": folder.display().to_string() });
        view.act(ui.ctx(), move || {
            crate::collab::post("/api/settings", &body, CONTROL_TIMEOUT).map(|_| None).map_err(|error| control_error(language, error))
        });
    }
}

fn collab_folder_card(ui: &mut egui::Ui, language: LanguageId, owner: isize, view: &mut CollabView) {
    card(ui, |ui| {
        ui.label(egui::RichText::new(language.text("Choose a work folder")).size(18.0).strong().color(strong_text()));
        muted_label(ui, language.text("Claude and Gemini read and edit files in this folder."), 14.0);
        ui.add_space(4.0);
        if button(ui, language.text("Choose folder"), true, !view.is_acting()) {
            pick_folder(ui, language, owner, view);
        }
    });
}

fn collab_status_card(ui: &mut egui::Ui, language: LanguageId, owner: isize, view: &mut CollabView, state: &EngineState) {
    let now = if state.now > 0.0 { state.now } else { crate::collab::now_unix_ms() };
    let busy = state
        .running
        .as_ref()
        .map(|job| job.agent.clone())
        .or_else(|| state.agents.iter().find(|agent| agent.busy).map(|agent| agent.id.clone()));
    let elsewhere = state.agents.iter().find(|agent| agent.external).map(|agent| agent.id.clone());
    card(ui, |ui| {
        ui.horizontal_top(|ui| {
            let right_width = 220.0;
            ui.allocate_ui_with_layout(
                egui::vec2((ui.available_width() - right_width).max(120.0), 0.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    let headline = busy
                        .as_ref()
                        .map(|agent| (agent, language.text("{agent} is working")))
                        .or_else(|| elsewhere.as_ref().map(|agent| (agent, language.text("{agent} is working elsewhere"))));
                    match headline {
                        Some((agent, sentence)) => {
                            let (before, after) = sentence.split_once("{agent}").unwrap_or(("", sentence));
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing.x = 0.0;
                                let big = |text: &str, color| egui::RichText::new(text).size(24.0).strong().color(color);
                                if !before.is_empty() {
                                    ui.label(big(before, strong_text()));
                                }
                                ui.label(big(agent_name(agent), agent_color(agent)));
                                ui.label(big(after, strong_text()));
                            });
                        }
                        None => {
                            ui.label(egui::RichText::new(language.text("Nothing is running")).size(24.0).strong().color(strong_text()));
                        }
                    }
                    let mut parts = Vec::new();
                    if busy.is_none() && elsewhere.is_some() {
                        parts.push(language.text("Started outside the collaboration center").to_owned());
                    }
                    if let Some(job) = state.running.as_ref().filter(|job| job.started > 0.0) {
                        parts.push(language.text("{time} so far").replace("{time}", &duration_text(language, (now - job.started) / 1000.0)));
                    }
                    if !state.queue.is_empty() {
                        parts.push(language.text("{count} waiting").replace("{count}", &state.queue.len().to_string()));
                    }
                    if !parts.is_empty() {
                        muted_label(ui, parts.join(" · "), 14.0);
                    }
                    if state.workspace.ok {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(egui::RichText::new(language.text("Work folder")).size(13.0).color(muted()));
                            ui.add(
                                egui::Label::new(egui::RichText::new(&state.workspace.path).size(13.0).color(strong_text()))
                                    .truncate(),
                            )
                            .on_hover_text(&state.workspace.path);
                            if text_button(ui, language.text("Change folder")) && !view.is_acting() {
                                pick_folder(ui, language, owner, view);
                            }
                        });
                    }
                },
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                if state.running.is_some() {
                    if view.confirm_stop {
                        if danger_button(ui, language.text("Yes, stop")) {
                            view.confirm_stop = false;
                            view.act(ui.ctx(), move || {
                                crate::collab::post("/api/stop", &serde_json::json!({}), CONTROL_TIMEOUT)
                                    .map(|_| Some(language.text("Stopped the job. Files changed so far stay as they are.").to_owned()))
                                    .map_err(|error| control_error(language, error))
                            });
                        }
                        if button(ui, language.text("Cancel"), false, true) {
                            view.confirm_stop = false;
                        }
                    } else if button(ui, language.text("Stop"), false, !view.is_acting()) {
                        view.confirm_stop = true;
                    }
                } else if text_button(ui, language.text("Turn off")) && !view.is_acting() {
                    view.act(ui.ctx(), move || {
                        crate::collab::post("/api/shutdown", &serde_json::json!({}), CONTROL_TIMEOUT)
                            .map(|_| None)
                            .map_err(|error| control_error(language, error))
                    });
                }
            });
        });
    });
}

fn collab_mode_row(ui: &mut egui::Ui, language: LanguageId, view: &mut CollabView, state: &EngineState) {
    let options = [
        ("auto", language.text("Auto")),
        ("claude", language.text("Claude only")),
        ("gemini", language.text("Gemini only")),
    ];
    let selected = if state.settings.mode.is_empty() { "auto" } else { state.settings.mode.as_str() };
    ui.horizontal_wrapped(|ui| {
        if let Some(mode) = segmented(ui, &options, selected, !view.is_acting()) {
            let body = serde_json::json!({ "mode": mode });
            view.act(ui.ctx(), move || {
                crate::collab::post("/api/settings", &body, CONTROL_TIMEOUT).map(|_| None).map_err(|error| control_error(language, error))
            });
        }
        let reason = if selected == "auto" {
            state
                .roles
                .as_ref()
                .map(|roles| roles.reason.as_str())
                .filter(|reason| !reason.is_empty())
                .unwrap_or(&state.next.reason)
        } else {
            state.next.reason.as_str()
        };
        if !reason.is_empty() {
            muted_label(ui, reason, 13.0);
        }
    });
}

fn collab_agent_card(
    ui: &mut egui::Ui,
    language: LanguageId,
    view: &mut CollabView,
    state: &EngineState,
    models: Option<&ModelList>,
    id: &str,
) {
    let agent = state.agent(id).cloned().unwrap_or_default();
    let usage = if id == "claude" { &state.usage.claude } else { &state.usage.gemini };
    let color = agent_color(id);
    let now = if state.now > 0.0 { state.now } else { crate::collab::now_unix_ms() };
    card(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 10.0;
        ui.horizontal(|ui| {
            dot(ui, color, 9.0);
            ui.label(egui::RichText::new(agent_name(id)).size(16.0).strong().color(strong_text()));
            if let Some(role) = role_badge(language, state, id) {
                chip(ui, role, color);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if !agent.problem.is_empty() {
                    if agent.bin && text_button(ui, language.text("Check again")) && !view.is_acting() {
                        view.act(ui.ctx(), move || {
                            crate::collab::post("/api/clear-problem", &serde_json::json!({}), CONTROL_TIMEOUT)
                                .map(|_| None)
                                .map_err(|error| control_error(language, error))
                        });
                    }
                    chip(ui, &agent.problem, danger());
                } else if agent.busy {
                    chip(ui, language.text("Working"), color);
                } else if agent.external {
                    chip(ui, language.text("Working elsewhere"), color);
                } else {
                    chip(ui, language.text("Idle"), muted());
                }
            });
        });
        ui.horizontal(|ui| match usage.session.as_ref() {
            Some(session) => {
                ui.label(
                    egui::RichText::new(format!("{}%", (100.0 - session.used).clamp(0.0, 100.0).round()))
                        .size(30.0)
                        .strong()
                        .color(strong_text()),
                );
                ui.label(egui::RichText::new(language.text("left in 5 hours")).size(13.0).color(muted()));
            }
            None => {
                ui.label(egui::RichText::new(language.text("No usage data")).size(15.0).color(muted()));
            }
        });
        if let Some(weekly) = usage.weekly.as_ref() {
            let mut value = language
                .text("{percent}% left")
                .replace("{percent}", &format!("{}", (100.0 - weekly.used).clamp(0.0, 100.0).round()));
            if weekly.resets_at > now {
                value.push_str(" · ");
                value.push_str(&language.text("resets in {time}").replace("{time}", &duration_text(language, (weekly.resets_at - now) / 1000.0)));
            }
            key_value(ui, language.text("Weekly"), &value, strong_text());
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
        collab_model_picker(ui, language, view, models, id, &agent.model);
    });
}

fn collab_model_picker(ui: &mut egui::Ui, language: LanguageId, view: &mut CollabView, models: Option<&ModelList>, id: &str, current: &str) {
    let default_name = language.text("Default (Claude Code setting)");
    let options: Vec<(String, String)> = match models {
        Some(list) => {
            let source = if id == "claude" { &list.claude } else { &list.gemini };
            let mut options: Vec<(String, String)> = source
                .iter()
                .map(|model| (model.id.clone(), if model.id.is_empty() { default_name.to_owned() } else { model.name.clone() }))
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
        .unwrap_or_else(|| if current.is_empty() { default_name.to_owned() } else { current.to_owned() });
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(language.text("Model")).size(13.0).color(muted()));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if options.is_empty() {
                ui.label(egui::RichText::new(&shown).size(13.0).color(strong_text()))
                    .on_hover_text(language.text("Loading models…"));
                return;
            }
            let mut picked: Option<String> = None;
            ui.add_enabled_ui(!view.is_acting(), |ui| {
                egui::ComboBox::from_id_salt(("collab-model", id))
                    .selected_text(egui::RichText::new(&shown).size(13.0).color(strong_text()))
                    .width(220.0)
                    .height(320.0)
                    .show_ui(ui, |ui| {
                        for (value, name) in &options {
                            if ui.selectable_label(value == current, name).clicked() && value != current {
                                picked = Some(value.clone());
                            }
                        }
                    });
            });
            if let Some(model) = picked {
                let body = serde_json::json!({ "models": { id: model } });
                view.act(ui.ctx(), move || {
                    crate::collab::post("/api/settings", &body, CONTROL_TIMEOUT).map(|_| None).map_err(|error| control_error(language, error))
                });
            }
        });
    });
}

fn collab_composer(ui: &mut egui::Ui, language: LanguageId, view: &mut CollabView, state: &EngineState) {
    let ready = state.workspace.ok;
    card(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 10.0;
        let hint = if ready { language.text("What should they do?") } else { language.text("Choose a work folder first") };
        let response = ui.add_enabled(
            ready,
            egui::TextEdit::multiline(&mut view.draft)
                .id_salt("collab-draft")
                .hint_text(egui::RichText::new(hint).color(muted()))
                .font(egui::FontId::proportional(15.0))
                .desired_rows(3)
                .desired_width(f32::INFINITY)
                .frame(egui::Frame::NONE),
        );
        let ctrl_enter = response.has_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter) && input.modifiers.command);
        ui.horizontal(|ui| {
            let target = match state.settings.mode.as_str() {
                "claude" => language.text("Claude only"),
                "gemini" => language.text("Gemini only"),
                _ => language.text("Auto"),
            };
            muted_label(ui, format!("{target} · {}", language.text("Ctrl+Enter to send")), 12.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let can_send = ready && !view.draft.trim().is_empty() && !view.is_acting();
                let label = if view.is_acting() { language.text("Sending…") } else { language.text("Send") };
                if (button(ui, label, true, can_send) || (ctrl_enter && can_send)) && can_send {
                    let prompt = view.draft.trim().to_owned();
                    view.draft.clear();
                    let body = serde_json::json!({ "prompt": prompt });
                    view.act(ui.ctx(), move || {
                        crate::collab::post("/api/ask", &body, CONTROL_TIMEOUT).map(|_| None).map_err(|error| control_error(language, error))
                    });
                }
            });
        });
    });
}

fn collab_conversation(ui: &mut egui::Ui, language: LanguageId, view: &mut CollabView, state: &EngineState) {
    let now = if state.now > 0.0 { state.now } else { crate::collab::now_unix_ms() };
    card(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 12.0;
        let thread = state.focus_thread();
        let jobs = thread.map(|id| state.thread_jobs(id)).unwrap_or_default();
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(language.text("Conversation")).size(17.0).strong().color(strong_text()));
            if let Some(first) = jobs.first() {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    muted_label(ui, ago_text(language, first.at, now), 12.0);
                });
            }
        });
        if jobs.is_empty() {
            muted_label(ui, language.text("No conversation yet"), 14.0);
            return;
        }
        for job in jobs {
            if is_phase_step(job) {
                muted_label(ui, format!("   ↳ {}", transition_text(language, job)), 12.0);
            } else {
                collab_prompt(ui, language, job, now);
            }
            if job.status != "queued" {
                collab_reply(ui, language, state, job, now, &mut view.expanded);
            }
            if !job.handoff.is_empty() {
                muted_label(ui, format!("   ↳ {}", language.text("Handed to {agent}").replace("{agent}", agent_name(&job.handoff))), 12.0);
            }
        }
    });
}

fn collab_prompt(ui: &mut egui::Ui, language: LanguageId, job: &Job, now: f64) {
    // A handed-off job's prompt was written by the agent that handed it.
    let (avatar_text, who, color) = match job.from.as_str() {
        "claude" | "gemini" => ("→", agent_name(&job.from), agent_color(&job.from)),
        _ => (language.text("Me"), language.text("Me"), strong_text()),
    };
    ui.horizontal_top(|ui| {
        avatar(ui, avatar_text, color);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.horizontal_wrapped(|ui| {
                ui.label(egui::RichText::new(who).size(13.0).strong().color(strong_text()));
                if job.status == "queued" {
                    chip(ui, language.text("Waiting"), muted());
                }
                muted_label(ui, ago_text(language, job.at, now), 12.0);
            });
            bubble(ui, &job.prompt);
        });
    });
}

fn collab_reply(ui: &mut egui::Ui, language: LanguageId, state: &EngineState, job: &Job, now: f64, expanded: &mut HashSet<String>) {
    let color = agent_color(&job.agent);
    ui.horizontal_top(|ui| {
        avatar(ui, &agent_name(&job.agent)[..1], color);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.horizontal_wrapped(|ui| {
                ui.label(egui::RichText::new(agent_name(&job.agent)).size(13.0).strong().color(color));
                let (label, label_color) = status_label(language, &job.status);
                chip(ui, label, label_color);
                if let Some(phase) = phase_label(language, job) {
                    chip(ui, phase, color);
                }
                if let Some((verdict, verdict_color)) = verdict_label(language, job) {
                    chip(ui, verdict, verdict_color);
                }
                let mut meta = Vec::new();
                if job.status == "running" && job.started > 0.0 {
                    meta.push(duration_text(language, (now - job.started) / 1000.0));
                } else if job.ended > 0.0 && job.started > 0.0 {
                    meta.push(duration_text(language, (job.ended - job.started) / 1000.0));
                }
                if job.weighted > 0.0 {
                    meta.push(language.text("{tokens} tokens").replace("{tokens}", &tokens_text(job.weighted)));
                }
                if !job.model.is_empty() {
                    meta.push(job.model.clone());
                }
                muted_label(ui, meta.join(" · "), 12.0);
            });
            if job.status == "running" {
                bubble(ui, language.text("Working on it…"));
                if job.agent == "gemini" {
                    if let Some(brain) = state.gemini.brain.as_ref() {
                        for item in brain.feed.iter().take(5) {
                            muted_label(ui, format!("· {}", item.text), 12.0);
                        }
                    }
                }
            } else {
                let text = if job.reply.trim().is_empty() {
                    if job.error.is_empty() { language.text("No reply").to_owned() } else { job.error.clone() }
                } else {
                    job.reply.clone()
                };
                let open = expanded.contains(&job.id);
                let (shown, cut) = if open { (text.trim().to_owned(), false) } else { preview(&text, REPLY_PREVIEW_CHARS) };
                bubble(ui, &shown);
                if (cut || open)
                    && ui
                        .link(egui::RichText::new(if open { language.text("Show less") } else { language.text("Show more") }).size(12.0))
                        .clicked()
                {
                    if open {
                        expanded.remove(&job.id);
                    } else {
                        expanded.insert(job.id.clone());
                    }
                }
                if !job.error.is_empty() && !job.reply.trim().is_empty() {
                    ui.label(egui::RichText::new(&job.error).size(12.0).color(danger()));
                }
            }
            if !job.files.is_empty() {
                muted_label(ui, format!("{} · {}", language.text("Changed files"), job.files.join(", ")), 12.0);
            }
        });
    });
}

fn bubble(ui: &mut egui::Ui, text: &str) {
    egui::Frame::new()
        .fill(bubble_fill())
        .corner_radius(egui::CornerRadius { nw: 4, ne: 14, sw: 14, se: 14 })
        .inner_margin(egui::Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.add(egui::Label::new(egui::RichText::new(text).size(14.0).color(strong_text())).wrap());
        });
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
        assert_eq!(control_error(LanguageId::English, ControlError::Rejected("작업 폴더를 찾을 수 없어요".into())), "작업 폴더를 찾을 수 없어요");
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
            settings: Settings { mode: "auto".into(), ..Settings::default() },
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
    fn phase_verdict_and_transition_labels_match_role_flow() {
        let english = LanguageId::English;
        let mut job = Job { phase: "plan".into(), from: "user".into(), ..Job::default() };
        assert!(!is_phase_step(&job));
        assert_eq!(phase_label(english, &job), Some("Plan"));
        assert_eq!(verdict_label(english, &job), None);

        job.phase = "work".into();
        job.from = "claude".into();
        job.agent = "gemini".into();
        assert!(is_phase_step(&job));
        assert_eq!(phase_label(english, &job), Some("Work"));
        assert_eq!(transition_text(english, &job), "Claude planned → Gemini working");

        job.round = 1;
        assert_eq!(phase_label(english, &job), Some("Revision"));
        assert_eq!(transition_text(english, &job), "Revision requested → Gemini reworking");

        job.reason = "Claude 수정 요청(라운드 1) → Gemini 재작업".into();
        assert_eq!(transition_text(english, &job), "Claude 수정 요청(라운드 1) → Gemini 재작업");

        let review = Job {
            phase: "review".into(),
            from: "gemini".into(),
            agent: "claude".into(),
            verdict: "pass".into(),
            ..Job::default()
        };
        assert!(is_phase_step(&review));
        assert_eq!(phase_label(english, &review), Some("Review"));
        assert_eq!(verdict_label(english, &review), Some(("Passed", success())));
        assert_eq!(transition_text(english, &review), "Gemini finished → Claude reviewing");

        let revise = Job { phase: "review".into(), verdict: "revise".into(), ..Job::default() };
        assert_eq!(verdict_label(english, &revise), Some(("Needs changes", danger())));

        let solo = Job { phase: "work".into(), from: "user".into(), ..Job::default() };
        assert!(!is_phase_step(&solo));

        let legacy = Job::default();
        assert!(!is_phase_step(&legacy));
        assert_eq!(phase_label(english, &legacy), None);
        assert_eq!(verdict_label(english, &legacy), None);
    }
}
