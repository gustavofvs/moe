//! Autonomous Night Shift mode: supervises unattended parallel card execution with hard
//! budget/time/failure/protected-path guardrails, keeps the system awake, and produces a Morning Briefing.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui::Context;
use moe_db::{Card, NightShiftRun};

use super::{base_branch, git, project_key};
use crate::app::Moe;
use crate::store;

#[derive(Clone, Debug, PartialEq)]
pub struct NightShiftConfig {
    pub max_budget_usd: f64,
    pub max_minutes: u64,
    pub max_failures: u32,
    pub protected_paths: Vec<String>,
    pub staging_branch: String,
}

impl Default for NightShiftConfig {
    fn default() -> Self {
        Self {
            max_budget_usd: 10.0,
            max_minutes: 360,
            max_failures: 2,
            protected_paths: vec![".env".into(), "migrations/".into(), "*.lock".into()],
            staging_branch: format!("moe/night-shift-{}", moe_db::now()),
        }
    }
}

#[derive(Clone, Debug)]
pub struct NightShiftState {
    pub run_id: i64,
    pub project: PathBuf,
    pub config: NightShiftConfig,
    pub started_at: Instant,
    pub base_cost_usd: f64,
    pub base_done: i64,
    pub base_fail: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum GuardrailReason {
    BudgetExceeded { spent: f64, cap: f64 },
    TimeLimitReached { mins: u64, cap: u64 },
    FailureCapReached { failures: u32, cap: u32 },
    ProtectedPathTouched(String),
}

impl GuardrailReason {
    pub fn describe(&self) -> String {
        match self {
            Self::BudgetExceeded { spent, cap } => format!("Budget cap reached (${spent:.2} / ${cap:.2})"),
            Self::TimeLimitReached { mins, cap } => format!("Time limit reached ({mins}m / {cap}m)"),
            Self::FailureCapReached { failures, cap } => format!("Failure cap reached ({failures}/{cap} cards failed/needs_you)"),
            Self::ProtectedPathTouched(path) => format!("Protected path modified: {path}"),
        }
    }
}

/// Checks if a changed repo-relative `path` matches any configured guardrail pattern:
/// exact match, directory prefix (`foo/`), or extension wildcard (`*.ext`).
pub fn matches_protected_path(path: &str, patterns: &[String]) -> bool {
    let norm = path.replace('\\', "/");
    let norm = norm.trim_start_matches("./");
    for pat in patterns {
        let p = pat.trim().replace('\\', "/");
        if p.is_empty() {
            continue;
        }
        if let Some(suffix) = p.strip_prefix('*') {
            if norm.ends_with(suffix) {
                return true;
            }
        } else if p.ends_with('/') {
            if norm.starts_with(&p) {
                return true;
            }
        } else if norm == p || norm.ends_with(&format!("/{p}")) {
            return true;
        }
    }
    false
}

/// Evaluates all hard Night Shift safety guardrails and returns the first breached limit, if any.
pub fn evaluate_guardrails(
    cfg: &NightShiftConfig,
    spent_usd: f64,
    elapsed_mins: u64,
    failures: u32,
    touched_files: &[String],
) -> Result<(), GuardrailReason> {
    if cfg.max_budget_usd > 0.0 && spent_usd >= cfg.max_budget_usd {
        return Err(GuardrailReason::BudgetExceeded { spent: spent_usd, cap: cfg.max_budget_usd });
    }
    if cfg.max_minutes > 0 && elapsed_mins >= cfg.max_minutes {
        return Err(GuardrailReason::TimeLimitReached { mins: elapsed_mins, cap: cfg.max_minutes });
    }
    if cfg.max_failures > 0 && failures >= cfg.max_failures {
        return Err(GuardrailReason::FailureCapReached { failures, cap: cfg.max_failures });
    }
    for file in touched_files {
        if matches_protected_path(file, &cfg.protected_paths) {
            return Err(GuardrailReason::ProtectedPathTouched(file.clone()));
        }
    }
    Ok(())
}

/// Formats a concise Morning Briefing summarizing completed work, stalled/failed cards, and cost.
pub fn build_morning_briefing(run: &NightShiftRun, cards: &[Card]) -> String {
    let mut lines = vec![
        format!("Night Shift #{} · Status: {}", run.id, run.status),
        format!("Staging branch: {}", run.staging_branch),
        format!("Spent: ${:.2} (cap ${:.2})", run.spent_usd, run.max_budget_usd),
        format!("Cards completed delta: {} | Needs attention / failed: {}", run.cards_completed, run.cards_failed),
    ];
    let ready_or_done: Vec<String> = cards
        .iter()
        .filter(|c| matches!(c.lane.as_str(), "ready" | "done"))
        .take(10)
        .map(|c| format!("  - #{} [{}] {}", c.id, c.lane, c.title))
        .collect();
    if !ready_or_done.is_empty() {
        lines.push("Completed / Ready cards:".into());
        lines.extend(ready_or_done);
    }
    let blocked: Vec<String> = cards
        .iter()
        .filter(|c| c.lane == "needs_you")
        .map(|c| format!("  - #{} {}: {}", c.id, c.title, c.note.as_deref().unwrap_or("needs input")))
        .collect();
    if !blocked.is_empty() {
        lines.push("Needs your input:".into());
        lines.extend(blocked);
    }
    if let Some(sum) = &run.summary
        && !sum.trim().is_empty()
    {
        lines.push(format!("Stop reason: {sum}"));
    }
    lines.join("\n")
}

fn touched_paths_in_project(project: &Path) -> Vec<String> {
    let Ok(out) = git(project, &["status", "--porcelain"]) else {
        return vec![];
    };
    out.lines()
        .filter(|l| l.len() > 3)
        .map(|l| l[3..].trim().trim_matches('"').to_string())
        .collect()
}

impl Moe {
    fn project_sessions_cost(&self, project: &Path) -> f64 {
        self.sessions
            .iter()
            .filter(|s| s.cwd == project || s.cwd.starts_with(project))
            .filter_map(|s| s.t.usage.cost.as_ref().map(|(a, _)| *a))
            .sum()
    }

    pub fn start_night_shift(&mut self, project: PathBuf, mut cfg: NightShiftConfig, cx: &mut Context<Self>) -> Result<i64, String> {
        if self.night_shift.is_some() {
            return Err("Night Shift is already running".into());
        }
        let base = base_branch(&project).unwrap_or_else(|| "HEAD".into());
        let branch = cfg.staging_branch.clone();
        if git(&project, &["rev-parse", "--verify", "--quiet", &branch]).is_err() {
            let _ = git(&project, &["branch", &branch, &base]);
        }
        let key = project_key(&project);
        let cards = store::with("ns cards", |db| db.cards(Some(&key))).unwrap_or_default();
        let base_done = cards.iter().filter(|c| matches!(c.lane.as_str(), "ready" | "done")).count() as i64;
        let base_fail = cards.iter().filter(|c| c.lane == "needs_you").count() as i64;
        let base_cost_usd = self.project_sessions_cost(&project);

        let run_id = store::with("create night shift", |db| {
            db.create_night_shift(&key, &branch, cfg.max_budget_usd, cfg.max_minutes as i64, cfg.max_failures as i64, &cfg.protected_paths)
        })
        .ok_or("could not persist night shift run")?;

        cfg.staging_branch = branch;
        if self.keep_awake.is_none()
            && let Ok(guard) = crate::platform::KeepAwake::start()
        {
            self.keep_awake = Some(guard);
        }
        self.night_shift = Some(NightShiftState {
            run_id,
            project: project.clone(),
            config: cfg,
            started_at: Instant::now(),
            base_cost_usd,
            base_done,
            base_fail,
        });
        let title = self.i18n.t("ns-started");
        self.notify(
            "night-shift",
            moe_plugins::wit_ui::Notification {
                title,
                body: None,
                color: moe_plugins::wit_ui::Color::Green,
                progress: moe_plugins::wit_ui::Progress::None,
                sticky: false,
                buttons: vec![],
            },
        );
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(30)).await;
                let keep = this.update(cx, Moe::night_shift_tick).unwrap_or(false);
                if !keep {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
        Ok(run_id)
    }

    pub fn stop_night_shift(&mut self, status: &str, summary: Option<String>, cx: &mut Context<Self>) {
        let Some(ns) = self.night_shift.take() else { return };
        let key = project_key(&ns.project);
        let cards = store::with("ns stop cards", |db| db.cards(Some(&key))).unwrap_or_default();
        let done = (cards.iter().filter(|c| matches!(c.lane.as_str(), "ready" | "done")).count() as i64 - ns.base_done).max(0);
        let failed = (cards.iter().filter(|c| c.lane == "needs_you").count() as i64 - ns.base_fail).max(0);
        let spent = (self.project_sessions_cost(&ns.project) - ns.base_cost_usd).max(0.0);
        store::with("finish night shift", |db| {
            db.update_night_shift(ns.run_id, status, done, failed, spent, summary.as_deref())
        });
        let title = self.i18n.t(if status == "paused" { "ns-paused" } else { "ns-completed" });
        self.notify(
            "night-shift",
            moe_plugins::wit_ui::Notification {
                title,
                body: summary,
                color: if status == "paused" { moe_plugins::wit_ui::Color::Amber } else { moe_plugins::wit_ui::Color::Green },
                progress: moe_plugins::wit_ui::Progress::None,
                sticky: false,
                buttons: vec![],
            },
        );
        cx.notify();
    }

    fn night_shift_tick(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(ns) = self.night_shift.clone() else {
            return false;
        };
        if !self.feat_night_shift {
            self.stop_night_shift("completed", Some("Disabled in Settings".into()), cx);
            return false;
        }
        let key = project_key(&ns.project);
        let cards = store::with("ns tick cards", |db| db.cards(Some(&key))).unwrap_or_default();
        let done = (cards.iter().filter(|c| matches!(c.lane.as_str(), "ready" | "done")).count() as i64 - ns.base_done).max(0);
        let failed = (cards.iter().filter(|c| c.lane == "needs_you").count() as i64 - ns.base_fail).max(0);
        let spent = (self.project_sessions_cost(&ns.project) - ns.base_cost_usd).max(0.0);
        let elapsed_mins = ns.started_at.elapsed().as_secs() / 60;
        let touched = touched_paths_in_project(&ns.project);
        store::with("tick night shift", |db| {
            db.update_night_shift(ns.run_id, "running", done, failed, spent, None)
        });
        if let Err(reason) = evaluate_guardrails(&ns.config, spent, elapsed_mins, failed as u32, &touched) {
            self.stop_night_shift("paused", Some(reason.describe()), cx);
            return false;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_protected_path_handles_exact_dirs_and_globs() {
        let pats = vec![".env".into(), "migrations/".into(), "*.lock".into()];
        assert!(matches_protected_path(".env", &pats));
        assert!(matches_protected_path("apps/web/.env", &pats));
        assert!(matches_protected_path("migrations/001_init.sql", &pats));
        assert!(matches_protected_path("Cargo.lock", &pats));
        assert!(matches_protected_path("web/pnpm-lock.yaml", &["*.yaml".into()]));
        assert!(!matches_protected_path("src/main.rs", &pats));
    }

    #[test]
    fn evaluate_guardrails_catches_all_four_conditions() {
        let cfg = NightShiftConfig {
            max_budget_usd: 5.0,
            max_minutes: 120,
            max_failures: 2,
            protected_paths: vec![".env".into(), "migrations/".into()],
            staging_branch: "moe/night-shift-1".into(),
        };
        assert_eq!(evaluate_guardrails(&cfg, 1.5, 30, 1, &["src/app.rs".into()]), Ok(()));
        assert!(matches!(
            evaluate_guardrails(&cfg, 5.0, 30, 0, &[]),
            Err(GuardrailReason::BudgetExceeded { .. })
        ));
        assert!(matches!(
            evaluate_guardrails(&cfg, 1.0, 120, 0, &[]),
            Err(GuardrailReason::TimeLimitReached { .. })
        ));
        assert!(matches!(
            evaluate_guardrails(&cfg, 1.0, 10, 2, &[]),
            Err(GuardrailReason::FailureCapReached { .. })
        ));
        assert!(matches!(
            evaluate_guardrails(&cfg, 1.0, 10, 0, &["migrations/002.sql".into()]),
            Err(GuardrailReason::ProtectedPathTouched(_))
        ));
    }

    #[test]
    fn morning_briefing_summarizes_run_and_cards() {
        let run = NightShiftRun {
            id: 4,
            project: "/repo".into(),
            staging_branch: "moe/night-shift-4".into(),
            status: "paused".into(),
            max_budget_usd: 15.0,
            max_minutes: 360,
            max_failures: 2,
            protected_paths: vec![".env".into()],
            cards_completed: 3,
            cards_failed: 1,
            spent_usd: 4.80,
            summary: Some("Budget cap reached ($4.80 / $15.00)".into()),
            started_at: 100,
            ended_at: Some(200),
        };
        let cards = vec![
            Card { id: 10, title: "Add caching".into(), lane: "done".into(), ..Default::default() },
            Card { id: 11, title: "Deploy keys".into(), lane: "needs_you".into(), note: Some("Need prod key".into()), ..Default::default() },
        ];
        let brief = build_morning_briefing(&run, &cards);
        assert!(brief.contains("Night Shift #4"), "{brief}");
        assert!(brief.contains("Spent: $4.80"), "{brief}");
        assert!(brief.contains("#10 [done] Add caching"), "{brief}");
        assert!(brief.contains("#11 Deploy keys: Need prod key"), "{brief}");
    }
}
