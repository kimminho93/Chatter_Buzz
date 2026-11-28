//! Collaboration page: what the Claude ↔ Gemini engine is doing, each agent's
//! model and remaining usage, and the conversation of the current thread.
//!
//! Read-only for now. The engine state is fetched on a worker thread once a
//! second while the page is open, so a slow or missing engine never stalls
//! the dashboard.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};

use super::*;
use crate::collab::{CollabStatus, EngineState, Job};
use crate::ui::theme::{danger, success};

const REFRESH_EVERY: Duration = Duration::from_secs(1);
const FETCH_TIMEOUT: Duration = Duration::from_millis(1500);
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
fn strong_text() -> egui::Color32 {
    egui::Color32::from_rgb(242, 244, 246)
}

pub(super) struct CollabView {
    status: Arc<Mutex<Option<CollabStatus>>>,
    fetching: Arc<AtomicBool>,
    last_request: Option<Instant>,
    expanded: HashSet<String>,
}

impl CollabView {
    pub(super) fn new() -> Self {
        Self {
            status: Arc::new(Mutex::new(None)),
            fetching: Arc::new(AtomicBool::new(false)),
            last_request: None,
            expanded: HashSet::new(),
        }
    }

    fn refresh(&mut self, context: &egui::Context) {
        let due = self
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

    fn snapshot(&self) -> Option<CollabStatus> {
        self.status
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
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
    ui.painter()
        .circle_filled(rect.center(), 15.0, color.gamma_multiply(0.2));
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        text,
        egui::FontId::proportional(12.0),
        color,
    );
}

fn muted_label(ui: &mut egui::Ui, text: impl Into<String>, size: f32) {
    ui.add(egui::Label::new(egui::RichText::new(text.into()).size(size).color(muted())).wrap());
}

fn key_value(ui: &mut egui::Ui, key: &str, value: &str, value_color: egui::Color32) {
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(key).size(13.0).color(muted()));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add(
                egui::Label::new(egui::RichText::new(value).size(13.0).color(value_color))
                    .truncate(),
            );
        });
    });
}

/* ---------------- page ---------------- */

impl StudioApp {
    pub(super) fn collab_page(&mut self, ui: &mut egui::Ui) {
        let language = self.language();
        self.collab.refresh(ui.ctx());
        ui.ctx().request_repaint_after(REFRESH_EVERY);
        let status = self.collab.snapshot();
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::new()
                    .inner_margin(egui::Margin {
                        left: 32,
                        right: 32,
                        top: 24,
                        bottom: 32,
                    })
                    .show(ui, |ui| {
                        ui.set_max_width(880.0);
                        ui.spacing_mut().item_spacing.y = 14.0;
                        match status {
                            None => {
                                muted_label(ui, language.text("Checking the collaboration center…"), 15.0);
                            }
                            Some(CollabStatus::Off | CollabStatus::Unreachable) => {
                                Self::collab_off(ui, language);
                            }
                            Some(CollabStatus::Connected(state)) => {
                                let mut expanded = std::mem::take(&mut self.collab.expanded);
                                Self::collab_connected(ui, language, &state, &mut expanded);
                                self.collab.expanded = expanded;
                            }
                        }
                    });
            });
    }

    fn collab_off(ui: &mut egui::Ui, language: LanguageId) {
        card(ui, |ui| {
            ui.label(
                egui::RichText::new(language.text("The collaboration center is off"))
                    .size(24.0)
                    .strong()
                    .color(strong_text()),
            );
            ui.add_space(4.0);
            muted_label(
                ui,
                language.text("Start it from the project folder, then this page updates on its own."),
                14.0,
            );
            ui.add_space(6.0);
            egui::Frame::new()
                .fill(bubble_fill())
                .corner_radius(egui::CornerRadius::same(10))
                .inner_margin(egui::Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.label(
                        egui::RichText::new("node collab-engine/server.js")
                            .monospace()
                            .color(strong_text()),
                    );
                });
        });
    }

    fn collab_connected(
        ui: &mut egui::Ui,
        language: LanguageId,
        state: &EngineState,
        expanded: &mut HashSet<String>,
    ) {
        Self::collab_status_card(ui, language, state);
        Self::collab_mode_row(ui, language, state);
        ui.columns(2, |columns| {
            for (column, id) in columns.iter_mut().zip(["claude", "gemini"]) {
                Self::collab_agent_card(column, language, state, id);
            }
        });
        Self::collab_conversation(ui, language, state, expanded);
    }

    fn collab_status_card(ui: &mut egui::Ui, language: LanguageId, state: &EngineState) {
        let now = if state.now > 0.0 { state.now } else { crate::collab::now_unix_ms() };
        let busy = state
            .running
            .as_ref()
            .map(|job| job.agent.clone())
            .or_else(|| state.agents.iter().find(|agent| agent.busy).map(|agent| agent.id.clone()));
        let elsewhere = state.agents.iter().find(|agent| agent.external).map(|agent| agent.id.clone());
        card(ui, |ui| {
            match busy.as_ref().map(|agent| (agent, language.text("{agent} is working"))).or_else(|| {
                elsewhere.as_ref().map(|agent| (agent, language.text("{agent} is working elsewhere")))
            }) {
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
                    ui.label(
                        egui::RichText::new(language.text("Nothing is running"))
                            .size(24.0)
                            .strong()
                            .color(strong_text()),
                    );
                }
            }
            let mut parts = Vec::new();
            if busy.is_none() && elsewhere.is_some() {
                parts.push(language.text("Started outside the collaboration center").to_owned());
            }
            if let Some(job) = state.running.as_ref().filter(|job| job.started > 0.0) {
                parts.push(
                    language
                        .text("{time} so far")
                        .replace("{time}", &duration_text(language, (now - job.started) / 1000.0)),
                );
            }
            if !state.queue.is_empty() {
                parts.push(
                    language
                        .text("{count} waiting")
                        .replace("{count}", &state.queue.len().to_string()),
                );
            }
            parts.push(if state.workspace.ok {
                state.workspace.name.clone()
            } else {
                language.text("No work folder chosen").to_owned()
            });
            muted_label(ui, parts.join(" · "), 14.0);
        });
    }

    fn collab_mode_row(ui: &mut egui::Ui, language: LanguageId, state: &EngineState) {
        let mode = match state.settings.mode.as_str() {
            "claude" => language.text("Claude only"),
            "gemini" => language.text("Gemini only"),
            _ => language.text("Auto"),
        };
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new(language.text("Mode")).size(13.0).color(muted()));
            chip(ui, mode, strong_text());
            if !state.next.reason.is_empty() {
                muted_label(ui, state.next.reason.clone(), 13.0);
            }
        });
    }

    fn collab_agent_card(ui: &mut egui::Ui, language: LanguageId, state: &EngineState, id: &str) {
        let agent = state.agent(id).cloned().unwrap_or_default();
        let usage = if id == "claude" { &state.usage.claude } else { &state.usage.gemini };
        let color = agent_color(id);
        let now = if state.now > 0.0 { state.now } else { crate::collab::now_unix_ms() };
        card(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 10.0;
            ui.horizontal(|ui| {
                dot(ui, color, 9.0);
                ui.label(egui::RichText::new(agent_name(id)).size(16.0).strong().color(strong_text()));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if !agent.problem.is_empty() {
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
            ui.horizontal(|ui| {
                match usage.session.as_ref() {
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
                }
            });
            if let Some(weekly) = usage.weekly.as_ref() {
                let mut value = language
                    .text("{percent}% left")
                    .replace("{percent}", &format!("{}", (100.0 - weekly.used).clamp(0.0, 100.0).round()));
                if weekly.resets_at > now {
                    value.push_str(" · ");
                    value.push_str(
                        &language
                            .text("resets in {time}")
                            .replace("{time}", &duration_text(language, (weekly.resets_at - now) / 1000.0)),
                    );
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
            let model = if agent.model.is_empty() {
                language.text("Default (Claude Code setting)").to_owned()
            } else {
                agent.model.clone()
            };
            key_value(ui, language.text("Model"), &model, strong_text());
        });
    }

    fn collab_conversation(
        ui: &mut egui::Ui,
        language: LanguageId,
        state: &EngineState,
        expanded: &mut HashSet<String>,
    ) {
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
                Self::collab_prompt(ui, language, job, now);
                if job.status != "queued" {
                    Self::collab_reply(ui, language, state, job, now, expanded);
                }
                if !job.handoff.is_empty() {
                    muted_label(
                        ui,
                        format!(
                            "   ↳ {}",
                            language.text("Handed to {agent}").replace("{agent}", agent_name(&job.handoff))
                        ),
                        12.0,
                    );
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
                Self::bubble(ui, &job.prompt);
            });
        });
    }

    fn collab_reply(
        ui: &mut egui::Ui,
        language: LanguageId,
        state: &EngineState,
        job: &Job,
        now: f64,
        expanded: &mut HashSet<String>,
    ) {
        let color = agent_color(&job.agent);
        ui.horizontal_top(|ui| {
            avatar(ui, &agent_name(&job.agent)[..1], color);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                ui.horizontal_wrapped(|ui| {
                    ui.label(egui::RichText::new(agent_name(&job.agent)).size(13.0).strong().color(color));
                    let (label, label_color) = status_label(language, &job.status);
                    chip(ui, label, label_color);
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
                    Self::bubble(ui, language.text("Working on it…"));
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
                    Self::bubble(ui, &shown);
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
                    muted_label(
                        ui,
                        format!("{} · {}", language.text("Changed files"), job.files.join(", ")),
                        12.0,
                    );
                }
            });
        });
    }

    fn bubble(ui: &mut egui::Ui, text: &str) {
        egui::Frame::new()
            .fill(bubble_fill())
            .corner_radius(egui::CornerRadius {
                nw: 4,
                ne: 14,
                sw: 14,
                se: 14,
            })
            .inner_margin(egui::Margin::symmetric(14, 10))
            .show(ui, |ui| {
                ui.add(egui::Label::new(egui::RichText::new(text).size(14.0).color(strong_text())).wrap());
            });
    }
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
}
