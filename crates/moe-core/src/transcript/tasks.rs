use super::{Transcript, Value, json, one_line};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskStatus {
    Running,
    Completed,
    Failed,
    Stopped,
}

impl TaskStatus {
    /// The adapter's normalized status (Claude Desktop's `F`); anything else counts as completed.
    pub(super) fn parse(s: &str) -> Self {
        match s {
            "running" => TaskStatus::Running,
            "failed" => TaskStatus::Failed,
            "stopped" => TaskStatus::Stopped,
            _ => TaskStatus::Completed,
        }
    }
}

/// One of Claude Code's background tasks: a shell, subagent, workflow, remote task or monitor.
#[derive(Clone, Debug, PartialEq)]
pub struct BgTask {
    pub id: String,
    /// The CLI's `task_type`: `local_bash`, `local_agent`, `local_workflow`, `remote_agent`, `monitor_mcp`…
    pub kind: String,
    pub title: String,
    pub status: TaskStatus,
    /// Unix ms, as the adapter read the events.
    pub started_at: u64,
    pub ended_at: Option<u64>,
    /// The CLI's own `usage.duration_ms`, when it reported one.
    pub duration_ms: Option<u64>,
    pub summary: String,
    pub output_file: Option<String>,
    /// The task that spawned this one (a workflow's steps).
    pub parent: Option<String>,
}

impl BgTask {
    /// What the row shows: time so far while running, else how long it took.
    pub fn elapsed_ms(&self, now: u64) -> u64 {
        match (self.status, self.duration_ms, self.ended_at) {
            (TaskStatus::Running, ..) => now.saturating_sub(self.started_at),
            (_, Some(d), _) => d,
            (_, None, end) => end.unwrap_or(now).saturating_sub(self.started_at),
        }
    }
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

impl Transcript {
    /// Folds one task event from Moe's Claude adapter: `event` is started, progress, done
    /// (`task_notification`) or updated (`task_updated`'s patch status). A task first seen by a
    /// later event (Moe attached mid-way) is added with what that event knows.
    pub(super) fn task_event(&mut self, e: &Value, at: u64) {
        let Some(id) = e["id"].as_str() else { return };
        let i = self.tasks.iter().position(|t| t.id == id).unwrap_or_else(|| {
            self.tasks.push(BgTask { id: id.into(), kind: String::new(), title: id.into(), status: TaskStatus::Running, started_at: at, ended_at: None, duration_ms: None, summary: String::new(), output_file: None, parent: None });
            self.tasks.len() - 1
        });
        let t = &mut self.tasks[i];
        let s = |k: &str| e[k].as_str().filter(|s| !s.is_empty()).map(str::to_string);
        if let Some(k) = s("kind") {
            t.kind = k;
        }
        t.parent = s("parent").or(t.parent.take());
        t.output_file = s("outputFile").or(t.output_file.take());
        t.duration_ms = e["durationMs"].as_u64().or(t.duration_ms);
        if let Some(x) = s("summary") {
            // Never announced (no task_started seen): its summary names it better than its id.
            if t.title == t.id {
                t.title = one_line(&x);
            }
            t.summary = x;
        }
        if let Some(x) = s("title") {
            t.title = x;
        }
        let status = TaskStatus::parse(e["status"].as_str().unwrap_or("running"));
        match e["event"].as_str() {
            Some("done") => {
                t.status = status;
                if status != TaskStatus::Running {
                    t.ended_at.get_or_insert(at);
                }
            }
            // Claude Desktop: a kill that lands after the task completed reads as stopped.
            Some("updated") if status == TaskStatus::Stopped && t.status == TaskStatus::Completed => t.status = TaskStatus::Stopped,
            _ => {}
        }
    }

    /// `background_tasks_changed`: the full list of tasks alive now. Unknown ones are added as
    /// running; running ones missing from it ended without a notification Moe saw.
    pub(super) fn live_tasks(&mut self, live: &[Value], at: u64) {
        for l in live {
            self.task_event(&json!({"event": "started", "id": l["id"], "kind": l["kind"], "title": l["title"], "parent": l["parent"]}), at);
        }
        for t in self.tasks.iter_mut().filter(|t| t.status == TaskStatus::Running && !live.iter().any(|l| l["id"] == t.id.as_str())) {
            t.status = TaskStatus::Completed;
            t.ended_at = Some(at);
        }
    }

    /// The agent process is gone: its background tasks and any work of its own died with it.
    pub fn agent_exited(&mut self) {
        let at = now_ms();
        for t in self.tasks.iter_mut().filter(|t| t.status == TaskStatus::Running) {
            t.status = TaskStatus::Stopped;
            t.ended_at = Some(at);
        }
        self.awake = None;
    }

    pub fn tasks_running(&self) -> bool {
        self.tasks.iter().any(|t| t.status == TaskStatus::Running)
    }
}
