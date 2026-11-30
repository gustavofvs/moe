//! `moe bench`: a benchmark of agent setups on real coding tasks, so Moe can tell whether
//! a change (to itself, a prompt, a model) made agents better or worse.
//!
//! A suite is a folder of tasks (bench/tasks). Each task has:
//! - `task.json`: `{"prompt": "...", "check": "shell command, exit 0 = pass", "timeout_secs": 600}`
//! - `repo/`: the starting project, copied into a fresh git repo per run
//! - `hidden/` (optional): files copied in only after the agent is done (tests it cannot see or game)
//!
//! An agent setup is `claude`, `codex`, `agy`, optionally `:model` (`claude:sonnet`) and
//! `+harness` (the orchestrator's working rules ahead of the prompt). Every run is saved in
//! the database and compared with the previous run of the same task and setup.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::StreamExt as _;
use moe_acp::{AgentKind, Client, Event};
use moe_core::Transcript;
use moe_db::{BenchRun, Db};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Debug, thiserror::Error)]
pub enum BenchError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("db: {0}")]
    Db(#[from] moe_db::DbError),
    #[error("{0}")]
    Usage(String),
    #[error("task {task}: {msg}")]
    Task { task: String, msg: String },
}

pub type Result<T, E = BenchError> = std::result::Result<T, E>;

#[derive(Debug, Deserialize)]
struct TaskSpec {
    prompt: String,
    check: String,
    #[serde(default = "default_timeout")]
    timeout_secs: u64,
}

fn default_timeout() -> u64 {
    600
}

/// The working rules Moe's orchestrator gives its workers (the `+harness` variant).
pub const HARNESS: &str = "How to work: read docs/adr first if it exists. Before changing anything, find every caller and fix them in the same change. Lock today's behaviour in a test before refactoring. Run the project's tests before you say you are done, and say what you verified.";

#[derive(Clone, Debug, PartialEq)]
pub struct Setup {
    pub kind: AgentKind,
    pub model: Option<String>,
    pub harness: bool,
    pub label: String,
}

/// `claude`, `codex:gpt-5.5`, `claude:sonnet+harness`.
pub fn parse_setup(s: &str) -> Result<Setup> {
    let (base, harness) = s.strip_suffix("+harness").map_or((s, false), |b| (b, true));
    let (kind, model) = base.split_once(':').map_or((base, None), |(k, m)| (k, Some(m.to_string())));
    let kind = AgentKind::from_code(kind).ok_or_else(|| BenchError::Usage(format!("unknown agent {kind} (claude, codex, agy)")))?;
    Ok(Setup { kind, model, harness, label: s.to_string() })
}

struct Args {
    suite: PathBuf,
    setups: Vec<Setup>,
    tasks: Option<Vec<String>>,
    repeat: usize,
}

fn parse_args(args: &[String]) -> Result<Args> {
    let mut a = Args { suite: default_suite(), setups: vec![], tasks: None, repeat: 1 };
    let mut it = args.iter();
    while let Some(x) = it.next() {
        let mut val = || it.next().cloned().ok_or_else(|| BenchError::Usage(format!("{x} needs a value")));
        match x.as_str() {
            "--suite" => a.suite = PathBuf::from(val()?),
            "--agents" => a.setups = val()?.split(',').map(parse_setup).collect::<Result<_>>()?,
            "--tasks" => a.tasks = Some(val()?.split(',').map(str::to_string).collect()),
            "--repeat" => a.repeat = val()?.parse().map_err(|_| BenchError::Usage("--repeat takes a number".into()))?,
            "-h" | "--help" => {
                return Err(BenchError::Usage("moe bench [--agents claude,codex,claude:sonnet,claude+harness] [--tasks a,b] [--repeat N] [--suite DIR]".into()));
            }
            other => return Err(BenchError::Usage(format!("unknown option {other}"))),
        }
    }
    if a.setups.is_empty() {
        a.setups = vec![parse_setup("claude")?];
    }
    Ok(a)
}

/// bench/tasks in the source checkout this binary was built from, else ./bench/tasks.
fn default_suite() -> PathBuf {
    let dev = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../bench/tasks");
    if dev.is_dir() { dev } else { PathBuf::from("bench/tasks") }
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let target = to.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_dir(&e.path(), &target)?;
        } else {
            std::fs::copy(e.path(), target)?;
        }
    }
    Ok(())
}

fn sh(dir: &Path, cmd: &str, timeout: Duration) -> (bool, String) {
    #[cfg(unix)]
    let mut command = {
        let mut c = std::process::Command::new("/bin/zsh");
        c.arg("-lc").arg(format!("{cmd} 2>&1"));
        c
    };
    #[cfg(windows)]
    let mut command = {
        use std::os::windows::process::CommandExt as _;
        let mut c = std::process::Command::new("cmd.exe");
        c.args(["/D", "/S", "/C"]).raw_arg(format!("\"{cmd} 2>&1\""));
        moe_acp::configure_background_command(&mut c);
        c
    };
    let child = command.current_dir(dir).env("PATH", moe_acp::search_path()).stdout(std::process::Stdio::piped()).spawn();
    let Ok(mut child) = child else { return (false, "could not run the check".into()) };
    let out = child.stdout.take();
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(mut o) = out {
            let _ = std::io::Read::read_to_string(&mut o, &mut s);
        }
        s
    });
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) if started.elapsed() > timeout => {
                let _ = child.kill();
                break None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(200)),
            Err(_) => break None,
        }
    };
    (status.is_some_and(|s| s.success()), reader.join().unwrap_or_default())
}

fn git(dir: &Path, args: &[&str]) -> bool {
    std::process::Command::new("git").arg("-C").arg(dir).args(args).output().is_ok_and(|o| o.status.success())
}

/// What one agent run produced.
struct Outcome {
    secs: f64,
    tokens: u64,
    cost: Option<f64>,
    turns: u32,
    error: Option<String>,
}

/// Runs the agent on `prompt` in `dir` until its turn ends (or the timeout), bypassing
/// permission prompts (the repo is a throwaway copy).
fn run_agent(setup: &Setup, dir: &Path, prompt: &str, timeout: Duration) -> Outcome {
    let started = Instant::now();
    let (tx, mut rx) = futures::channel::mpsc::unbounded::<Event>();
    let client = match Client::spawn(setup.kind, dir, tx) {
        Ok(c) => c,
        Err(e) => return Outcome { secs: 0., tokens: 0, cost: None, turns: 0, error: Some(format!("spawn: {e}")) },
    };
    let t = Arc::new(Mutex::new(Transcript::default()));
    {
        let (t, c) = (t.clone(), client.clone());
        std::thread::spawn(move || {
            futures::executor::block_on(async move {
                while let Some(ev) = rx.next().await {
                    match ev {
                        Event::Update(p) => t.lock().unwrap().apply(&p),
                        // Bypass mode should not ask; if it does, allow (it is a scratch repo).
                        Event::Permission { id, params } => {
                            let opt = params["options"]
                                .as_array()
                                .and_then(|o| o.iter().find(|o| o["kind"].as_str().is_some_and(|k| k.starts_with("allow"))))
                                .and_then(|o| o["optionId"].as_str())
                                .unwrap_or("allow")
                                .to_string();
                            c.respond(id, moe_acp::permission_selected(&opt));
                        }
                        _ => {}
                    }
                }
            });
        });
    }
    let meta = json!({"model": setup.model, "permission_mode": "bypassPermissions", "thinking": "omitted"});
    let session = match futures::executor::block_on(client.open_session(dir, vec![], meta.clone())) {
        Ok((id, _)) => id,
        Err(e) => {
            client.terminate();
            return Outcome { secs: started.elapsed().as_secs_f64(), tokens: 0, cost: None, turns: 0, error: Some(format!("session: {e}")) };
        }
    };
    let text = if setup.harness { format!("{HARNESS}\n\n{prompt}") } else { prompt.to_string() };
    let reply = client.prompt(&session, vec![json!({"type": "text", "text": text})], meta);
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = done_tx.send(moe_acp::flat(futures::executor::block_on(reply)));
    });
    let result = done_rx.recv_timeout(timeout);
    let secs = started.elapsed().as_secs_f64();
    let error = match &result {
        Ok(Ok(r)) => {
            t.lock().unwrap().end_turn(r, secs as u64);
            None
        }
        Ok(Err(e)) => Some(e.to_string()),
        Err(_) => {
            client.cancel(&session);
            Some(format!("timed out after {}s", timeout.as_secs()))
        }
    };
    client.terminate();
    std::thread::sleep(Duration::from_millis(300));
    let t = t.lock().unwrap();
    Outcome { secs, tokens: t.usage.tokens, cost: t.usage.cost.as_ref().map(|c| c.0), turns: t.usage.turns, error }
}

fn moe_commit() -> Option<String> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("git").arg("-C").arg(dir).args(["rev-parse", "--short", "HEAD"]).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn money(c: f64) -> String {
    format!("${c:.2}")
}

fn delta(now: &BenchRun, before: Option<&BenchRun>) -> String {
    let Some(b) = before else { return "new".into() };
    let pass = match (b.passed, now.passed) {
        (false, true) => "now passes",
        (true, false) => "REGRESSED",
        _ => "",
    };
    let time = if b.secs > 0. { format!("time {:+.0}%", (now.secs - b.secs) / b.secs * 100.) } else { String::new() };
    let cost = match (now.cost, b.cost) {
        (Some(n), Some(o)) if o > 0. => format!("cost {:+.0}%", (n - o) / o * 100.),
        _ => String::new(),
    };
    [pass, &time, &cost].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(", ")
}

/// Entry point of `moe bench`.
pub fn run(args: &[String]) -> Result<()> {
    let a = parse_args(args)?;
    let db = Db::open_default()?;
    let mut tasks: Vec<PathBuf> = std::fs::read_dir(&a.suite)
        .map_err(|e| BenchError::Usage(format!("suite {}: {e}", a.suite.display())))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.join("task.json").is_file())
        .filter(|p| a.tasks.as_ref().is_none_or(|only| p.file_name().is_some_and(|n| only.iter().any(|o| o.as_str() == n.to_string_lossy()))))
        .collect();
    tasks.sort();
    if tasks.is_empty() {
        return Err(BenchError::Usage(format!("no tasks in {}", a.suite.display())));
    }
    let suite_run = moe_db::now().to_string();
    let commit = moe_commit();
    let root = moe_db::data_dir().join("bench").join(&suite_run);
    println!("moe bench · {} task(s) × {} setup(s) × {} · moe {} · {}", tasks.len(), a.setups.len(), a.repeat, commit.as_deref().unwrap_or("?"), root.display());
    let mut rows: Vec<(BenchRun, String)> = vec![];
    for task in &tasks {
        let name = task.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let spec: TaskSpec = serde_json::from_str(&std::fs::read_to_string(task.join("task.json"))?).map_err(|e| BenchError::Task { task: name.clone(), msg: e.to_string() })?;
        for setup in &a.setups {
            for n in 0..a.repeat {
                let dir = root.join(format!("{name}-{}-{n}", setup.label.replace([':', '+'], "_")));
                copy_dir(&task.join("repo"), &dir)?;
                git(&dir, &["init", "-q"]);
                git(&dir, &["add", "-A"]);
                git(&dir, &["-c", "user.name=moe-bench", "-c", "user.email=bench@moe.local", "commit", "-qm", "start"]);
                print!("  {name} · {} · run {} … ", setup.label, n + 1);
                let _ = std::io::Write::flush(&mut std::io::stdout());
                tracing::info!(task = %name, setup = %setup.label, dir = %dir.display(), "bench run");
                let o = run_agent(setup, &dir, &spec.prompt, Duration::from_secs(spec.timeout_secs));
                if task.join("hidden").is_dir() {
                    copy_dir(&task.join("hidden"), &dir)?;
                }
                let (passed, out) = sh(&dir, &spec.check, Duration::from_secs(300));
                let tail = out.lines().rev().take(6).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join(" | ");
                let note = o.error.clone().or_else(|| (!passed).then_some(tail));
                let r = BenchRun {
                    suite_run: suite_run.clone(),
                    at: moe_db::now(),
                    task: name.clone(),
                    agent: setup.label.clone(),
                    passed,
                    secs: o.secs,
                    tokens: o.tokens as i64,
                    cost: o.cost,
                    turns: i64::from(o.turns),
                    moe_commit: commit.clone(),
                    note,
                };
                db.add_bench_run(&r)?;
                let before = db.previous_bench(&name, &setup.label, &suite_run, 1)?;
                let d = delta(&r, before.first());
                let cost = r.cost.map_or_else(String::new, |c| format!(" {}", money(c)));
                let d_txt = if d.is_empty() { String::new() } else { format!(" ({d})") };
                println!("{} {:.0}s{cost}{d_txt}", if passed { "PASS" } else { "FAIL" }, o.secs);
                if let Some(n) = &r.note {
                    println!("      {n}");
                }
                rows.push((r, d));
            }
        }
    }
    println!("\nsummary");
    for setup in &a.setups {
        let mine: Vec<&BenchRun> = rows.iter().map(|(r, _)| r).filter(|r| r.agent == setup.label).collect();
        let pass = mine.iter().filter(|r| r.passed).count();
        let secs: f64 = mine.iter().map(|r| r.secs).sum::<f64>() / mine.len().max(1) as f64;
        let cost: f64 = mine.iter().filter_map(|r| r.cost).sum();
        let regressed = rows.iter().filter(|(r, d)| r.agent == setup.label && d.contains("REGRESSED")).count();
        let reg = if regressed > 0 { format!(" · {regressed} REGRESSED") } else { String::new() };
        println!("  {:<24} {pass}/{} passed · avg {secs:.0}s · {}{reg}", setup.label, mine.len(), money(cost));
    }
    let report = json!({"suite_run": suite_run, "moe": commit, "runs": rows.iter().map(|(r, d)| json!({"task": r.task, "agent": r.agent, "passed": r.passed, "secs": r.secs, "tokens": r.tokens, "cost": r.cost, "turns": r.turns, "vs_previous": d, "note": r.note})).collect::<Vec<Value>>()});
    std::fs::create_dir_all(&root)?;
    std::fs::write(root.join("report.json"), serde_json::to_string_pretty(&report).unwrap_or_default())?;
    println!("report: {}", root.join("report.json").display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setups_parse_model_and_harness() {
        let s = parse_setup("claude:sonnet+harness").unwrap();
        assert_eq!((s.kind, s.model.as_deref(), s.harness), (AgentKind::Claude, Some("sonnet"), true));
        assert_eq!(parse_setup("codex").unwrap().model, None);
        assert!(parse_setup("gpt").is_err());
    }

    #[test]
    fn delta_flags_regressions() {
        let now = BenchRun { passed: false, secs: 50., ..Default::default() };
        let before = BenchRun { passed: true, secs: 100., ..Default::default() };
        assert_eq!(delta(&now, Some(&before)), "REGRESSED, time -50%");
        assert_eq!(delta(&now, None), "new");
    }
}
