//! One-shot streaming prompt enhancer: rewrites a rough draft in the composer into a
//! concise, direct, plain-text prompt ready to run in an AI coding agent, using lightweight
//! project context (stack, `.moe/memory.md`, symbol map, and `@mentioned` files).

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use futures::StreamExt as _;
use moe_acp::{AgentKind, Event};
use serde::Deserialize;
use serde_json::{Value, json};

const MAX_MENTIONED_FILES: usize = 3;
const MAX_FILE_CHARS: usize = 1_200;
const TRIAGE_TIMEOUT: Duration = Duration::from_secs(45);
const ENHANCE_TIMEOUT: Duration = Duration::from_secs(60);
const COOLDOWN_TTL: Duration = Duration::from_secs(600);
const MAX_CUSTOM_INSTRUCTION_CHARS: usize = 2_000;

/// Speed/cost ranking for automatic Prompt Enhancer selection (fastest low-latency CLIs first).
pub const SPEED_ORDER: [AgentKind; 3] = [AgentKind::Claude, AgentKind::Codex, AgentKind::Agy];

static UNAVAILABLE_COOLDOWN: LazyLock<Mutex<HashMap<AgentKind, Instant>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

#[derive(Clone, Copy)]
struct StreamConfig {
    max_tokens: u32,
    temperature: f32,
    timeout: Duration,
}

fn mark_agent_cooldown(agent: AgentKind) {
    if let Ok(mut g) = UNAVAILABLE_COOLDOWN.lock() {
        g.insert(agent, Instant::now());
    }
}

fn is_agent_in_cooldown(agent: AgentKind) -> bool {
    UNAVAILABLE_COOLDOWN
        .lock()
        .is_ok_and(|g| g.get(&agent).is_some_and(|t| t.elapsed() < COOLDOWN_TTL))
}

/// Clears auth/quota cooldown after the user updates Enhancer settings.
pub fn clear_agent_cooldown(agent: Option<AgentKind>) {
    if let Ok(mut g) = UNAVAILABLE_COOLDOWN.lock() {
        match agent {
            Some(a) => {
                g.remove(&a);
            }
            None => g.clear(),
        }
    }
}

/// Detects auth/login/quota/rate-limit errors so Auto mode temporarily deprioritizes failing CLIs.
pub fn is_auth_or_quota_error(err: &str) -> bool {
    if moe_core::migrate::is_rate_limit_error(err) {
        return true;
    }
    let lower = err.to_ascii_lowercase();
    [
        "not logged in",
        "/login",
        "unauthorized",
        "authentication required",
        "invalid api key",
        "quota",
        "rate limit",
        "rate_limit",
        "429",
        "credit",
        "limit reached",
        "billing",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// Binary name for `agent` when probing `PATH`.
pub fn agent_binary(agent: AgentKind) -> &'static str {
    match agent {
        AgentKind::Claude => "claude",
        AgentKind::Codex => "codex",
        AgentKind::Agy => "agy",
    }
}

/// Pure candidate selector for Prompt Enhancer:
/// - Honors `preferred` when installed.
/// - Otherwise orders all installed agents by `SPEED_ORDER`, preferring signed-in CLIs first.
/// - Falls back to `fallback` when no CLI was detected.
pub fn select_agent_candidates(
    preferred: Option<AgentKind>,
    signed_in: &[AgentKind],
    installed: &[AgentKind],
    fallback: AgentKind,
) -> Vec<AgentKind> {
    if let Some(p) = preferred
        && installed.contains(&p)
    {
        return vec![p];
    }
    let mut out = Vec::new();
    for a in SPEED_ORDER {
        if signed_in.contains(&a) && !out.contains(&a) {
            out.push(a);
        }
    }
    for a in SPEED_ORDER {
        if installed.contains(&a) && !out.contains(&a) {
            out.push(a);
        }
    }
    if out.is_empty() {
        out.push(fallback);
    }
    out
}

/// Probes locally installed CLIs (`installed`) and those with detected credentials (`signed_in`).
pub fn detect_installed_and_signed_in() -> (Vec<AgentKind>, Vec<AgentKind>) {
    let mut installed = Vec::new();
    let mut signed_in = Vec::new();
    for a in SPEED_ORDER {
        if moe_acp::which(agent_binary(a)).is_some() {
            installed.push(a);
            if crate::accounts::agent_account(a).is_some() {
                signed_in.push(a);
            }
        }
    }
    (installed, signed_in)
}

/// Zero-I/O target resolver given pre-probed `installed` and `signed_in` CLIs.
pub fn resolve_enhancer_targets_with(
    installed: &[AgentKind],
    signed_in: &[AgentKind],
    preferred_agent: Option<AgentKind>,
    preferred_model: Option<&str>,
    models_for: impl Fn(AgentKind) -> Vec<crate::session::ModelOpt>,
    fallback: AgentKind,
) -> Vec<(AgentKind, Option<String>)> {
    let mut candidates = select_agent_candidates(preferred_agent, signed_in, installed, fallback);
    if preferred_agent.is_none() {
        candidates.sort_by_key(|a| is_agent_in_cooldown(*a));
    }
    let custom_model = preferred_model
        .map(str::trim)
        .filter(|m| !m.is_empty() && *m != "default")
        .map(str::to_string);
    candidates
        .into_iter()
        .enumerate()
        .map(|(idx, agent)| {
            let model = if idx == 0 {
                custom_model
                    .clone()
                    .or_else(|| fast_model_for(agent, &models_for(agent), None))
            } else {
                fast_model_for(agent, &models_for(agent), None)
            };
            (agent, model)
        })
        .collect()
}

/// Resolves ordered `(agent, model)` execution targets for Prompt Enhancer using availability,
/// sign-in status, auth/quota cooldown, optional user overrides, and discovered fast models.
pub fn resolve_enhancer_targets(
    preferred_agent: Option<AgentKind>,
    preferred_model: Option<&str>,
    models_for: impl Fn(AgentKind) -> Vec<crate::session::ModelOpt>,
    fallback: AgentKind,
) -> Vec<(AgentKind, Option<String>)> {
    let (installed, signed_in) = detect_installed_and_signed_in();
    resolve_enhancer_targets_with(
        &installed,
        &signed_in,
        preferred_agent,
        preferred_model,
        models_for,
        fallback,
    )
}

/// Lean triage budget for fast Stage-1 structured JSON classification.
pub const TRIAGE_MAX_TOKENS: u32 = 320;
/// Low temperature for crisp, deterministic Stage-1 JSON triage.
pub const TRIAGE_TEMPERATURE: f32 = 0.2;
/// Compact token ceiling for Stage-2 prompt enhancement (low latency, high technical precision).
pub const ENHANCE_MAX_TOKENS: u32 = 500;
/// Low temperature for accurate, deterministic technical prompt engineering.
pub const ENHANCE_TEMPERATURE: f32 = 0.35;

/// An alignment question returned by Stage-1 triage when a draft lacks key decisions.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct TriageQuestion {
    #[serde(default)]
    pub id: String,
    pub question: String,
    #[serde(default)]
    pub multi: bool,
    #[serde(default)]
    pub options: Vec<String>,
}

/// Outcome of Stage-1 fast triage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TriageOutcome {
    Ready(String),
    NeedsInfo(Vec<TriageQuestion>),
}

/// Picks a low-latency model for `agent` from discovered models, falling back sensibly.
pub fn fast_model_for(
    agent: AgentKind,
    discovered: &[crate::session::ModelOpt],
    fallback: Option<String>,
) -> Option<String> {
    let find_matching = |needles: &[&str]| -> Option<String> {
        for needle in needles {
            if let Some(m) = discovered.iter().find(|opt| {
                opt.id.to_ascii_lowercase().contains(needle)
                    || opt.name.to_ascii_lowercase().contains(needle)
            }) {
                return Some(m.id.clone());
            }
        }
        None
    };
    match agent {
        AgentKind::Agy => find_matching(&["flash-low", "flash-lite", "gemini-2.5-flash", "flash", "lite", "mini"]).or(fallback),
        AgentKind::Claude => find_matching(&["haiku"]).or_else(|| Some("haiku".into())),
        AgentKind::Codex => find_matching(&["mini", "spark", "fast", "nano"]).or(fallback),
    }
}

/// True when an `agy` model ID already encodes an effort suffix (so `--effort` must be omitted).
pub fn agy_model_has_effort(model: &str) -> bool {
    let lower = model.trim().to_ascii_lowercase();
    ["-low", "-medium", "-high", "-xhigh", "-max"]
        .iter()
        .any(|sfx| lower.ends_with(sfx))
}

fn enhancer_model_rank(agent: AgentKind, model_id: &str) -> u8 {
    let lower = model_id.to_ascii_lowercase();
    match agent {
        AgentKind::Agy => {
            if lower.contains("flash-low") || lower.contains("flash-lite") {
                0
            } else if lower.contains("flash-medium") {
                1
            } else if lower.contains("flash") {
                2
            } else if lower.ends_with("-low") {
                3
            } else {
                4
            }
        }
        AgentKind::Claude => {
            if lower.contains("haiku") {
                0
            } else if lower.contains("sonnet") {
                1
            } else {
                2
            }
        }
        AgentKind::Codex => {
            u8::from(!["mini", "spark", "fast", "nano"].iter().any(|n| lower.contains(n)))
        }
    }
}

/// Filters placeholders/internal orchestrators and orders fastest/low-cost enhancer models first.
pub fn enhancer_models_for(
    agent: AgentKind,
    models: Vec<crate::session::ModelOpt>,
) -> Vec<crate::session::ModelOpt> {
    let mut filtered: Vec<_> = models
        .into_iter()
        .filter(|m| {
            m.id != "default"
                && (agent != AgentKind::Agy || !m.id.to_ascii_lowercase().contains("orchestrator"))
        })
        .collect();
    filtered.sort_by_key(|m| enhancer_model_rank(agent, &m.id));
    filtered
}

/// Detects high-level project stack markers at `dir`.
pub fn detect_stack(dir: &Path) -> Vec<&'static str> {
    [
        ("Cargo.toml", "Rust (Cargo)"),
        ("package.json", "Node.js / JS"),
        ("tsconfig.json", "TypeScript"),
        ("pyproject.toml", "Python"),
        ("requirements.txt", "Python"),
        ("go.mod", "Go"),
        ("mix.exs", "Elixir"),
        ("Dockerfile", "Docker"),
    ]
    .into_iter()
    .filter(|(file, _)| dir.join(file).is_file())
    .map(|(_, label)| label)
    .collect()
}

/// Resolves `@relative/path` mentions safely inside `cwd`, rejecting `..` or escapes.
pub fn extract_mentions(text: &str, cwd: &Path) -> Vec<(String, String)> {
    let Ok(root) = std::fs::canonicalize(cwd) else {
        return vec![];
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for token in text.split_whitespace() {
        let Some(raw) = token.strip_prefix('@') else { continue };
        let clean = raw.trim_end_matches([',', '.', ';', ':', ')', ']']);
        if clean.is_empty() || !seen.insert(clean.to_string()) {
            continue;
        }
        let rel = Path::new(clean);
        if rel.is_absolute() || rel.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
            continue;
        }
        let Ok(canon) = std::fs::canonicalize(root.join(rel)) else { continue };
        if !canon.starts_with(&root) || !canon.is_file() {
            continue;
        }
        let Ok(content) = std::fs::read_to_string(&canon) else { continue };
        let clipped: String = content.chars().take(MAX_FILE_CHARS).collect();
        let body = if clipped.len() < content.len() { format!("{clipped}\n…") } else { clipped };
        out.push((clean.to_string(), body));
        if out.len() >= MAX_MENTIONED_FILES {
            break;
        }
    }
    out
}

fn build_context_block(
    cwd: &Path,
    memory: Option<&str>,
    repomap: Option<&str>,
    mentioned: &[(String, String)],
) -> String {
    let stack = detect_stack(cwd);
    let mut ctx = format!("Project folder: {}\n", cwd.display());
    if !stack.is_empty() {
        ctx.push_str(&format!("Stack: {}\n", stack.join(", ")));
    }
    if let Some(m) = memory.filter(|s| !s.trim().is_empty()) {
        let clipped: String = m.trim().chars().take(450).collect();
        ctx.push_str(&format!("Project rules: {clipped}\n"));
    }
    if let Some(rm) = repomap.filter(|s| !s.trim().is_empty()) {
        let clipped: String = rm.trim().chars().take(1_000).collect();
        ctx.push_str(&format!("Files: {clipped}\n"));
    }
    for (path, body) in mentioned {
        ctx.push_str(&format!("\nMentioned @{path}:\n{body}\n"));
    }
    ctx
}

/// Builds the adaptive Senior Architect & Prompt Engineer prompt for plain-text rewriting.
#[cfg(test)]
pub fn build_prompt(
    draft: &str,
    cwd: &Path,
    memory: Option<&str>,
    repomap: Option<&str>,
    mentioned: &[(String, String)],
) -> String {
    let ctx = build_context_block(cwd, memory, repomap, mentioned);
    format!(
        "Act as a Senior Software Architect and Senior Prompt Engineer. Transform the user's draft below into a high-precision technical prompt ready to be executed directly by a software development AI.\n\n\
First, evaluate how clear and well-scoped the draft is:\n\
(a) If the draft is vague, ambiguous, or omits essential decisions (such as target audience, key features, visual/design direction, or integration with the existing project): produce a structured prompt instructing the executing AI NOT to guess and NOT to write code blindly. The generated prompt must command the AI to ask 3 to 5 short, direct alignment questions, offering practical architecture and design direction suggestions (palette, layout, typography, UX) alongside each question, and explicitly instruct it to wait for the user's answers before implementing.\n\
(b) If the draft already has sufficient context and a clear objective: produce the complete technical prompt directly with NO alignment questions, covering objective, functional requirements, visual/UX direction, edge cases, and quality criteria.\n\n\
Strict rules:\n\
- Write in the EXACT SAME language as the user's draft.\n\
- Preserve any @file mentions from the draft and reference real files or symbols from the project context when relevant.\n\
- STRICTLY NO MARKDOWN: Output plain text ONLY. Zero asterisks (* or **), zero hashtags (# or ###), zero backticks (` or ```), and zero code blocks. Use ONLY uppercase section titles or titles followed by a colon, short paragraphs, and simple hyphens (-) for list items.\n\
- Output ONLY the final rewritten prompt with zero preamble, meta-commentary, or closing notes.\n\n\
{ctx}\n\
Draft prompt:\n\
{draft}"
    )
}

fn custom_instructions_block(custom: Option<&str>) -> String {
    let Some(raw) = custom.map(str::trim).filter(|s| !s.is_empty()) else {
        return String::new();
    };
    let clipped: String = raw.chars().take(MAX_CUSTOM_INSTRUCTION_CHARS).collect();
    format!(
        "\nUser custom instructions (apply these preferences alongside the base rules above; always preserve the required JSON format in triage and plain text with zero Markdown in final prompts):\n{clipped}\n"
    )
}

/// Stage-1 fast JSON triage prompt: returns compact `{"status":"ready","prompt":"..."}`
/// or `{"status":"needs_info","questions":[{"id":"q1","question":"...","options":["..."]}]}`.
pub fn build_triage_prompt(
    draft: &str,
    cwd: &Path,
    memory: Option<&str>,
    mentioned: &[(String, String)],
    custom_instructions: Option<&str>,
) -> String {
    let ctx = build_context_block(cwd, memory, None, mentioned);
    let custom = custom_instructions_block(custom_instructions);
    format!(
        "Triage the user's draft prompt using the project context. Respond ONLY with ONE compact valid JSON object (no markdown fences, no prose).\n\n\
If the draft is already clear and has enough technical/design context:\n\
{{\"status\":\"ready\",\"prompt\":\"<complete execution-ready plain-text prompt in the draft's language with ZERO Markdown: no *, #, `, or code blocks; use uppercase/colon titles and hyphens - for lists>\"}}\n\n\
If the draft is vague, ambiguous, or omits essential decisions (audience, core features, visual/design style, stack, or project integration):\n\
{{\"status\":\"needs_info\",\"questions\":[{{\"id\":\"q1\",\"question\":\"<short direct question in the draft's language>\",\"multi\":false,\"options\":[\"<Option A (practical architecture/design suggestion)>\",\"<Option B (practical suggestion)>\"]}}]}}\n\
Limit to 3 or 4 short objective questions, each with 2 or 3 practical options (architecture, palette, layout, typography, or UX suggestions).\n\
{custom}\n\
{ctx}\n\
Draft:\n\
{draft}"
    )
}

/// Stage-2 prompt: combines the user's original draft and interactive answers into the final plain-text prompt.
pub fn build_prompt_with_answers(
    draft: &str,
    answers: &[(String, String)],
    cwd: &Path,
    memory: Option<&str>,
    mentioned: &[(String, String)],
    custom_instructions: Option<&str>,
) -> String {
    let ctx = build_context_block(cwd, memory, None, mentioned);
    let custom = custom_instructions_block(custom_instructions);
    let mut qa = String::new();
    for (q, a) in answers {
        qa.push_str(&format!("- {q}: {a}\n"));
    }
    format!(
        "Act as a Senior Software Architect and Senior Prompt Engineer. Rewrite the draft below together with the user's alignment answers into ONE cohesive, complete, execution-ready technical prompt (zero questions).\n\
Cover objective, functional requirements, architecture/integration, visual/UX direction, edge cases, and quality criteria.\n\
Strict rules:\n\
- Write in the EXACT SAME language as the user's draft.\n\
- Preserve any @file mentions from the draft and reference real files or symbols from context when helpful.\n\
- STRICTLY NO MARKDOWN: Output plain text ONLY. Zero asterisks (* or **), zero hashtags (# or ###), zero backticks (` or ```), and zero code blocks. Use ONLY uppercase section titles or titles followed by a colon, short paragraphs, and simple hyphens (-) for lists.\n\
- Output ONLY the final prompt text with zero preamble or closing notes.\n\
{custom}\n\
{ctx}\n\
Draft:\n\
{draft}\n\n\
Alignment answers:\n\
{qa}"
    )
}

#[derive(Deserialize)]
struct TriagePayload {
    status: String,
    #[serde(default)]
    prompt: String,
    #[serde(default)]
    questions: Vec<TriageQuestion>,
}

/// Parses Stage-1 compact triage JSON (`ready` vs `needs_info`).
pub fn parse_triage_response(raw: &str) -> Option<TriageOutcome> {
    let clean = strip_wrapper(raw);
    let start = clean.find('{')?;
    let end = clean.rfind('}')?;
    if start >= end {
        return None;
    }
    let payload: TriagePayload = serde_json::from_str(&clean[start..=end]).ok()?;
    match payload.status.trim().to_ascii_lowercase().as_str() {
        "ready" => {
            let text = sanitize_plain_text(&payload.prompt);
            (!text.is_empty()).then_some(TriageOutcome::Ready(text))
        }
        "needs_info" => {
            let qs: Vec<TriageQuestion> = payload
                .questions
                .into_iter()
                .enumerate()
                .filter_map(|(i, mut q)| {
                    q.id = if q.id.trim().is_empty() { format!("q{}", i + 1) } else { q.id.trim().to_string() };
                    q.question = q.question.trim().to_string();
                    q.options = q
                        .options
                        .into_iter()
                        .map(|o| o.trim().to_string())
                        .filter(|o| !o.is_empty())
                        .take(3)
                        .collect();
                    (!q.question.is_empty() && !q.options.is_empty()).then_some(q)
                })
                .take(4)
                .collect();
            (!qs.is_empty()).then_some(TriageOutcome::NeedsInfo(qs))
        }
        _ => None,
    }
}

/// Incremental streaming sanitizer that removes Markdown tokens (`**`, `*`, `###`, `` ` ``,
/// ```` ```lang ````) on the fly across chunk boundaries while emitting plain text smoothly.
#[derive(Default)]
pub struct PlainTextSanitizer {
    started: bool,
    at_line_start: bool,
    in_heading: bool,
    pending_star_bol: bool,
    pending_ticks: u8,
    skip_fence_info: bool,
    newlines: u8,
}

impl PlainTextSanitizer {
    pub fn new() -> Self {
        Self {
            at_line_start: true,
            ..Self::default()
        }
    }

    fn flush_pending_star(&mut self, out: &mut String, followed_by_space: bool) {
        if self.pending_star_bol {
            self.pending_star_bol = false;
            if followed_by_space {
                self.started = true;
                self.at_line_start = false;
                self.newlines = 0;
                out.push_str("- ");
            }
        }
    }

    pub fn push(&mut self, chunk: &str) -> String {
        let mut out = String::with_capacity(chunk.len());
        for ch in chunk.chars() {
            if ch == '\r' {
                continue;
            }
            if self.skip_fence_info {
                if ch == '\n' {
                    self.skip_fence_info = false;
                    self.at_line_start = true;
                }
                continue;
            }
            if ch == '`' {
                self.flush_pending_star(&mut out, false);
                self.pending_ticks = self.pending_ticks.saturating_add(1);
                if self.pending_ticks == 3 {
                    self.pending_ticks = 0;
                    self.skip_fence_info = true;
                }
                continue;
            }
            if self.pending_ticks > 0 {
                // Consume orphan inline backticks without opening a fence-language skip.
                self.pending_ticks = 0;
            }
            if ch == '*' {
                if self.at_line_start && !self.in_heading && !self.pending_star_bol {
                    self.pending_star_bol = true;
                }
                // Drop '*' (whether **bold**, *italic*, or a second '*').
                continue;
            }
            if self.pending_star_bol {
                let is_bullet = ch == ' ';
                self.flush_pending_star(&mut out, is_bullet);
                if is_bullet {
                    continue;
                }
            }
            if self.at_line_start && ch == '#' {
                self.in_heading = true;
                continue;
            }
            if self.in_heading {
                if ch == '#' || ch == ' ' || ch == '\t' {
                    continue;
                }
                self.in_heading = false;
            }
            if ch == '\n' {
                if !self.started {
                    continue;
                }
                if self.newlines < 2 {
                    out.push('\n');
                    self.newlines += 1;
                }
                self.at_line_start = true;
                continue;
            }
            if !self.started && ch.is_whitespace() {
                continue;
            }
            self.started = true;
            self.at_line_start = false;
            self.newlines = 0;
            out.push(ch);
        }
        out
    }

    pub fn finish(&mut self) -> String {
        self.pending_ticks = 0;
        self.skip_fence_info = false;
        self.in_heading = false;
        self.pending_star_bol = false;
        String::new()
    }
}

/// Sanitizes a complete string into plain text with zero Markdown formatting.
pub fn sanitize_plain_text(raw: &str) -> String {
    let mut s = PlainTextSanitizer::new();
    let mut out = s.push(raw);
    out.push_str(&s.finish());
    out.trim().to_string()
}

/// Strips outer whitespace and any accidental top-level markdown fence.
pub fn strip_wrapper(raw: &str) -> String {
    let s = raw.trim();
    if let Some(rest) = s.strip_prefix("```") {
        let after_lang = rest.split_once('\n').map_or(rest, |(_, body)| body);
        if let Some(inner) = after_lang.trim_end().strip_suffix("```") {
            return inner.trim().to_string();
        }
    }
    s.to_string()
}

/// Fast direct streaming via `claude --print --output-format stream-json --tools "" ...`, skipping
/// MCP server startup, slash-command discovery, and session persistence for crisp low latency.
/// Returns `Ok(false)` when direct invocation is unavailable/unsupported so caller falls back to ACP.
fn stream_claude_direct(
    model: Option<&str>,
    cwd: &Path,
    prompt: &str,
    timeout: Duration,
    cancel: &Arc<AtomicBool>,
    on_raw: &mut dyn FnMut(&str),
) -> Result<bool, String> {
    let Some(bin) = moe_acp::which("claude") else {
        return Ok(false);
    };
    let mut cmd = Command::new(&bin);
    crate::platform::configure_background_command(&mut cmd);
    cmd.args([
        "--print",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--model",
        model.filter(|m| !m.trim().is_empty() && *m != "default").unwrap_or("haiku"),
        "--effort",
        "low",
        "--tools",
        "",
        "--strict-mcp-config",
        "--disable-slash-commands",
        "--no-session-persistence",
        "--system-prompt",
        "You are a concise senior software architect and prompt engineer. Follow the instructions in the user message strictly.",
    ])
    .current_dir(cwd)
    .env("PATH", moe_acp::search_path())
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());

    let Ok(mut child) = cmd.spawn() else {
        return Ok(false);
    };
    let child_arc = Arc::new(std::sync::Mutex::new(Some(child.id())));
    let mut stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let prompt_bytes = prompt.as_bytes().to_vec();
    std::thread::spawn(move || {
        if let Some(mut s) = stdin.take() {
            let _ = s.write_all(&prompt_bytes);
            let _ = s.flush();
        }
    });

    let stderr_buf = Arc::new(std::sync::Mutex::new(String::new()));
    let stderr_cap = stderr_buf.clone();
    std::thread::spawn(move || {
        if let Some(err) = stderr {
            for line in BufReader::new(err).lines().map_while(Result::ok) {
                if let Ok(mut g) = stderr_cap.lock()
                    && g.len() < 1_000
                {
                    if !g.is_empty() {
                        g.push('\n');
                    }
                    g.push_str(&line);
                }
            }
        }
    });

    let done = Arc::new(AtomicBool::new(false));
    let watch_done = done.clone();
    let watch_cancel = cancel.clone();
    let pid = *child_arc.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    std::thread::spawn(move || {
        let deadline = Instant::now() + timeout;
        while !watch_done.load(Ordering::Relaxed) {
            if watch_cancel.load(Ordering::Relaxed) || Instant::now() >= deadline {
                if let Some(p) = pid {
                    kill_pid(p);
                }
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    });

    let mut streamed_any = false;
    let mut is_err_result = None::<String>;
    if let Some(out) = stdout {
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            let Ok(v) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            match v["type"].as_str().unwrap_or_default() {
                "stream_event" => {
                    let e = &v["event"];
                    if e["type"] == "content_block_delta"
                        && e["delta"]["type"] == "text_delta"
                        && let Some(t) = e["delta"]["text"].as_str()
                        && !t.is_empty()
                    {
                        streamed_any = true;
                        on_raw(t);
                    }
                }
                "assistant" if !streamed_any => {
                    for b in v["message"]["content"].as_array().into_iter().flatten() {
                        if b["type"] == "text"
                            && let Some(t) = b["text"].as_str()
                            && !t.is_empty()
                        {
                            streamed_any = true;
                            on_raw(t);
                        }
                    }
                }
                "result" if v["is_error"] == true => {
                    if let Some(msg) = v["result"].as_str() {
                        is_err_result = Some(msg.to_string());
                    }
                }
                _ => {}
            }
        }
    }

    let status = child.wait();
    done.store(true, Ordering::Relaxed);
    *child_arc.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;

    if cancel.load(Ordering::Relaxed) {
        return Err("cancelled".into());
    }
    if let Some(err) = is_err_result {
        return Err(err);
    }
    let ok = status.is_ok_and(|s| s.success());
    if !ok && !streamed_any {
        tracing::debug!(err = %stderr_buf.lock().map_or_else(|_| String::new(), |g| g.clone()), "direct claude enhance fallback to ACP");
        return Ok(false);
    }
    if !streamed_any {
        return Err("empty response from agent".into());
    }
    Ok(true)
}

fn kill_pid(pid: u32) {
    #[cfg(windows)]
    {
        let mut cmd = Command::new("taskkill");
        crate::platform::configure_background_command(&mut cmd);
        let _ = cmd.args(["/PID", &pid.to_string(), "/T", "/F"]).output();
    }
    #[cfg(unix)]
    {
        let _ = Command::new("kill").args(["-TERM", &pid.to_string()]).output();
    }
}

#[derive(Debug, PartialEq, Eq)]
enum AgyStreamEvent {
    Text(String),
    ResultFallback(String),
    Error(String),
    Ignore,
}

fn parse_agy_stream_line(line: &str) -> AgyStreamEvent {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return AgyStreamEvent::Ignore;
    };
    match v["event"].as_str().unwrap_or_default() {
        "step_update" => {
            let su = &v["step_update"];
            if su["step_type"] == "agent_response"
                && let Some(delta) = su["text_delta"].as_str()
                && !delta.is_empty()
            {
                return AgyStreamEvent::Text(delta.to_string());
            }
        }
        "result" => {
            let r = &v["result"];
            if r["status"].as_str().is_some_and(|s| s.eq_ignore_ascii_case("ERROR"))
                || r["error"].as_str().is_some_and(|e| !e.trim().is_empty())
            {
                let msg = r["error"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| r["response"].as_str().filter(|s| !s.trim().is_empty()))
                    .unwrap_or("Antigravity returned an error");
                return AgyStreamEvent::Error(msg.to_string());
            }
            if let Some(resp) = r["response"].as_str()
                && !resp.is_empty()
            {
                return AgyStreamEvent::ResultFallback(resp.to_string());
            }
        }
        _ => {}
    }
    AgyStreamEvent::Ignore
}

/// Fast direct streaming via `agy --output-format stream-json --disable-slash-commands --print=...`,
/// honoring `--model` (which `agy acp` ignores) and omitting `--effort` when encoded in the model id.
fn stream_agy_direct(
    model: Option<&str>,
    cwd: &Path,
    prompt: &str,
    timeout: Duration,
    cancel: &Arc<AtomicBool>,
    on_raw: &mut dyn FnMut(&str),
) -> Result<bool, String> {
    let Some(bin) = moe_acp::which("agy") else {
        return Ok(false);
    };
    let mut cmd = Command::new(&bin);
    crate::platform::configure_background_command(&mut cmd);
    cmd.args(["--output-format", "stream-json", "--disable-slash-commands"]);
    if let Some(m) = model.map(str::trim).filter(|m| !m.is_empty() && *m != "default") {
        cmd.args(["--model", m]);
        if !agy_model_has_effort(m) {
            cmd.args(["--effort", "low"]);
        }
    } else {
        cmd.args(["--effort", "low"]);
    }
    cmd.arg(format!("--print={prompt}"))
        .current_dir(cwd)
        .env("PATH", moe_acp::search_path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let Ok(mut child) = cmd.spawn() else {
        return Ok(false);
    };
    let child_arc = Arc::new(Mutex::new(Some(child.id())));
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let stderr_buf = Arc::new(Mutex::new(String::new()));
    let stderr_cap = stderr_buf.clone();
    std::thread::spawn(move || {
        if let Some(err) = stderr {
            for line in BufReader::new(err).lines().map_while(Result::ok) {
                if let Ok(mut g) = stderr_cap.lock()
                    && g.len() < 1_000
                {
                    if !g.is_empty() {
                        g.push('\n');
                    }
                    g.push_str(&line);
                }
            }
        }
    });

    let done = Arc::new(AtomicBool::new(false));
    let watch_done = done.clone();
    let watch_cancel = cancel.clone();
    let pid = *child_arc.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    std::thread::spawn(move || {
        let deadline = Instant::now() + timeout;
        while !watch_done.load(Ordering::Relaxed) {
            if watch_cancel.load(Ordering::Relaxed) || Instant::now() >= deadline {
                if let Some(p) = pid {
                    kill_pid(p);
                }
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    });

    let mut streamed_any = false;
    let mut is_err_result = None::<String>;
    if let Some(out) = stdout {
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            match parse_agy_stream_line(&line) {
                AgyStreamEvent::Text(t) => {
                    streamed_any = true;
                    on_raw(&t);
                }
                AgyStreamEvent::ResultFallback(resp) if !streamed_any => {
                    streamed_any = true;
                    on_raw(&resp);
                }
                AgyStreamEvent::Error(err) => {
                    is_err_result = Some(err);
                }
                AgyStreamEvent::ResultFallback(_) | AgyStreamEvent::Ignore => {}
            }
        }
    }

    let status = child.wait();
    done.store(true, Ordering::Relaxed);
    *child_arc.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;

    if cancel.load(Ordering::Relaxed) {
        return Err("cancelled".into());
    }
    if let Some(err) = is_err_result {
        return Err(err);
    }
    let ok = status.is_ok_and(|s| s.success());
    if !ok && !streamed_any {
        let err = stderr_buf.lock().map_or_else(|_| String::new(), |g| g.trim().to_string());
        if !err.is_empty() {
            return Err(err);
        }
        tracing::debug!("direct agy enhance fallback to ACP");
        return Ok(false);
    }
    if !streamed_any {
        return Err("empty response from agent".into());
    }
    Ok(true)
}

/// Immediately rejects tool/permission requests during headless prompt enhancement so ACP
/// agents never deadlock waiting for interactive approval.
fn reject_acp_permission(client: &moe_acp::Client, id: Value, params: &Value) {
    let reject_id = params["options"].as_array().and_then(|opts| {
        opts.iter().find_map(|o| {
            let kind = o["kind"].as_str()?;
            (kind == "reject_once" || kind == "reject_always")
                .then(|| o["optionId"].as_str().map(str::to_string))
                .flatten()
        })
    });
    let reply = match reject_id {
        Some(opt_id) => moe_acp::permission_selected(&opt_id),
        None => json!({"outcome": {"outcome": "cancelled"}}),
    };
    client.respond(id, reply);
}

/// Runs raw chunk streaming via direct zero-tool `claude` CLI when available, falling back
/// to live ACP streaming (`moe_acp::Client`) for Codex, Antigravity, or custom setups.
fn run_raw_stream(
    agent: AgentKind,
    model: Option<String>,
    cwd: &Path,
    prompt: &str,
    cfg: StreamConfig,
    cancel: &Arc<AtomicBool>,
    on_raw: &mut (dyn FnMut(&str) + Send),
) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("cancelled".into());
    }

    if agent == AgentKind::Claude
        && stream_claude_direct(model.as_deref(), cwd, prompt, cfg.timeout, cancel, on_raw)?
    {
        return Ok(());
    }
    if agent == AgentKind::Agy
        && stream_agy_direct(model.as_deref(), cwd, prompt, cfg.timeout, cancel, on_raw)?
    {
        return Ok(());
    }

    let emitted = Arc::new(AtomicBool::new(false));
    let reader_emitted = emitted.clone();
    let (tx, mut rx) = futures::channel::mpsc::unbounded();
    let client = moe_acp::Client::spawn(agent, cwd, tx).map_err(|e| e.to_string())?;
    let watch_cancel = cancel.clone();
    let watch_client = client.clone();
    let done = Arc::new(AtomicBool::new(false));
    let watch_done = done.clone();
    std::thread::spawn(move || {
        let deadline = Instant::now() + cfg.timeout;
        while !watch_done.load(Ordering::Relaxed) {
            if watch_cancel.load(Ordering::Relaxed) || Instant::now() >= deadline {
                watch_client.terminate();
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    });

    let (chunk_tx, chunk_rx) = std::sync::mpsc::channel::<String>();
    let reader_client = client.clone();
    let reader = std::thread::spawn(move || {
        futures::executor::block_on(async {
            while let Some(ev) = rx.next().await {
                match ev {
                    Event::Update(v)
                        if v["update"]["sessionUpdate"] == "agent_message_chunk"
                            && v["update"]["content"]["type"] == "text" =>
                    {
                        if let Some(chunk) = v["update"]["content"]["text"].as_str()
                            && !chunk.is_empty()
                        {
                            reader_emitted.store(true, Ordering::Relaxed);
                            let _ = chunk_tx.send(chunk.to_string());
                        }
                    }
                    Event::Permission { id, params } => {
                        reject_acp_permission(&reader_client, id, &params);
                    }
                    _ => {}
                }
            }
        });
    });

    let mut meta = json!({
        "effort": "low",
        "max_tokens": cfg.max_tokens,
        "temperature": cfg.temperature,
    });
    if let Some(m) = model.as_deref().map(str::trim).filter(|m| !m.is_empty() && *m != "default") {
        meta["model"] = json!(m);
    }

    let worker_client = client.clone();
    let worker_cwd = cwd.to_path_buf();
    let worker_prompt = prompt.to_string();
    let worker_done = done.clone();
    let (res_tx, res_rx) = std::sync::mpsc::channel::<Result<(), String>>();
    let worker = std::thread::spawn(move || {
        let res = futures::executor::block_on(async {
            let (sid, _) = worker_client
                .open_session(&worker_cwd, vec![], meta.clone())
                .await
                .map_err(|e| e.to_string())?;
            moe_acp::flat(
                worker_client
                    .prompt(&sid, vec![json!({"type": "text", "text": worker_prompt})], meta)
                    .await,
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
        });
        worker_done.store(true, Ordering::Relaxed);
        worker_client.terminate();
        let _ = res_tx.send(res);
    });

    for chunk in chunk_rx {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        on_raw(&chunk);
    }

    let _ = worker.join();
    drop(client);
    let _ = reader.join();

    if cancel.load(Ordering::Relaxed) {
        return Err("cancelled".into());
    }
    res_rx.recv().map_err(|_| "agent exited".to_string())??;
    if !emitted.load(Ordering::Relaxed) {
        return Err("empty response from agent".into());
    }
    Ok(())
}

/// Stage 1: runs ultra-fast triage sequentially across `targets`, falling back on failure.
pub fn run_triage_targets(
    targets: &[(AgentKind, Option<String>)],
    cwd: &Path,
    prompt: &str,
    cancel: &Arc<AtomicBool>,
) -> Result<TriageOutcome, String> {
    let mut last_err = None;
    for (idx, (agent, model)) in targets.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        tracing::info!(agent = agent.code(), ?model, "enhance triage target");
        let mut raw = String::new();
        let res = run_raw_stream(
            *agent,
            model.clone(),
            cwd,
            prompt,
            StreamConfig {
                max_tokens: TRIAGE_MAX_TOKENS,
                temperature: TRIAGE_TEMPERATURE,
                timeout: TRIAGE_TIMEOUT,
            },
            cancel,
            &mut |chunk| raw.push_str(chunk),
        );
        match res {
            Ok(()) => {
                if let Some(outcome) = parse_triage_response(&raw) {
                    return Ok(outcome);
                }
                let clean = sanitize_plain_text(&raw);
                if !clean.is_empty() {
                    return Ok(TriageOutcome::Ready(clean));
                }
                last_err = Some("empty response from agent".to_string());
            }
            Err(e) if cancel.load(Ordering::Relaxed) || e == "cancelled" => {
                return Err("cancelled".into());
            }
            Err(e) => {
                tracing::warn!(agent = agent.code(), ?model, err = %e, "enhance target failed");
                if is_auth_or_quota_error(&e) {
                    mark_agent_cooldown(*agent);
                }
                last_err = Some(e);
            }
        }
        if idx + 1 < targets.len() {
            tracing::warn!(agent = agent.code(), err = ?last_err, "enhance triage failed; trying fallback target");
        }
    }
    Err(last_err.unwrap_or_else(|| "no agent available".into()))
}

/// Stage 2: streams the final plain-text prompt across `targets`, falling back only if no output started.
pub fn run_final_stream_targets(
    targets: &[(AgentKind, Option<String>)],
    cwd: &Path,
    prompt: &str,
    cancel: &Arc<AtomicBool>,
    mut on_text: impl FnMut(&str) + Send,
) -> Result<(), String> {
    let mut last_err = None;
    for (idx, (agent, model)) in targets.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        tracing::info!(agent = agent.code(), ?model, "enhance final target");
        let mut sanitizer = PlainTextSanitizer::new();
        let mut emitted = false;
        let res = run_raw_stream(
            *agent,
            model.clone(),
            cwd,
            prompt,
            StreamConfig {
                max_tokens: ENHANCE_MAX_TOKENS,
                temperature: ENHANCE_TEMPERATURE,
                timeout: ENHANCE_TIMEOUT,
            },
            cancel,
            &mut |chunk| {
                let clean = sanitizer.push(chunk);
                if !clean.is_empty() {
                    emitted = true;
                    on_text(&clean);
                }
            },
        );
        match res {
            Ok(()) => {
                let tail = sanitizer.finish();
                if !tail.is_empty() {
                    emitted = true;
                    on_text(&tail);
                }
                if emitted {
                    return Ok(());
                }
                last_err = Some("empty response from agent".to_string());
            }
            Err(e) if cancel.load(Ordering::Relaxed) || e == "cancelled" => {
                return Err("cancelled".into());
            }
            Err(e) => {
                tracing::warn!(agent = agent.code(), ?model, err = %e, "enhance target failed");
                if is_auth_or_quota_error(&e) {
                    mark_agent_cooldown(*agent);
                }
                if emitted {
                    return Err(e);
                }
                last_err = Some(e);
            }
        }
        if idx + 1 < targets.len() {
            tracing::warn!(agent = agent.code(), err = ?last_err, "enhance stream failed before output; trying fallback target");
        }
    }
    Err(last_err.unwrap_or_else(|| "no agent available".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_stack_and_mentions_safely() {
        let dir = std::env::temp_dir().join(format!("moe-enhance-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("Cargo.toml"), "[package]").unwrap();
        std::fs::write(dir.join("src/lib.rs"), "pub fn ok() {}").unwrap();

        assert_eq!(detect_stack(&dir), ["Rust (Cargo)"]);

        let outside = std::env::temp_dir().join("moe-enhance-outside.txt");
        std::fs::write(&outside, "secret").unwrap();
        let mentions = extract_mentions("check @src/lib.rs and @../moe-enhance-outside.txt and @/etc/passwd", &dir);
        assert_eq!(mentions.len(), 1);
        assert_eq!(mentions[0].0, "src/lib.rs");
        assert_eq!(mentions[0].1, "pub fn ok() {}");

        let prompt = build_prompt("add healthcheck", &dir, Some("- keep pure"), Some("src/lib.rs\n  - pub fn ok()"), &mentions);
        assert!(prompt.contains("Rust (Cargo)"));
        assert!(prompt.contains("keep pure"));
        assert!(prompt.contains("add healthcheck"));

        let _ = std::fs::remove_file(&outside);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn strip_wrapper_removes_outer_markdown_fence() {
        assert_eq!(strip_wrapper("```markdown\nhello\n```"), "hello");
        assert_eq!(strip_wrapper("  plain prompt  "), "plain prompt");
    }

    #[test]
    fn fast_model_prefers_flash_haiku_and_mini() {
        let agy = vec![
            crate::session::ModelOpt { id: "claude-opus-4-6".into(), name: "Opus".into(), efforts: vec![] },
            crate::session::ModelOpt { id: "gemini-3.8-flash-high".into(), name: "Gemini 3.8 Flash (High)".into(), efforts: vec![] },
            crate::session::ModelOpt { id: "gemini-3.8-flash-medium".into(), name: "Gemini 3.8 Flash (Medium)".into(), efforts: vec![] },
            crate::session::ModelOpt { id: "gemini-3.8-flash-low".into(), name: "Gemini 3.8 Flash (Low)".into(), efforts: vec![] },
        ];
        assert_eq!(fast_model_for(AgentKind::Agy, &agy, None).as_deref(), Some("gemini-3.8-flash-low"));
        assert_eq!(fast_model_for(AgentKind::Agy, &[], None), None);
        assert_eq!(fast_model_for(AgentKind::Agy, &[], Some("fallback".into())).as_deref(), Some("fallback"));

        let claude = vec![crate::session::ModelOpt { id: "claude-haiku-4-5".into(), name: "Haiku".into(), efforts: vec![] }];
        assert_eq!(fast_model_for(AgentKind::Claude, &claude, None).as_deref(), Some("claude-haiku-4-5"));
        assert_eq!(fast_model_for(AgentKind::Claude, &[], None).as_deref(), Some("haiku"));

        let codex = vec![crate::session::ModelOpt { id: "gpt-5-mini".into(), name: "Mini".into(), efforts: vec![] }];
        assert_eq!(fast_model_for(AgentKind::Codex, &codex, Some("fallback".into())).as_deref(), Some("gpt-5-mini"));
    }

    #[test]
    fn select_agent_candidates_prefers_fast_signed_in_and_respects_override() {
        use AgentKind::{Agy, Claude, Codex};
        assert_eq!(
            select_agent_candidates(None, &[Agy, Claude], &[Agy, Claude, Codex], Agy),
            vec![Claude, Agy, Codex]
        );
        assert_eq!(
            select_agent_candidates(Some(Codex), &[Claude], &[Claude, Codex], Agy),
            vec![Codex]
        );
        // Preferred engine that isn't installed falls back to fastest available CLI.
        assert_eq!(
            select_agent_candidates(Some(Codex), &[Claude], &[Claude], Agy),
            vec![Claude]
        );
        // Installed but unsigned falls in behind signed-in, or alone if none signed in.
        assert_eq!(
            select_agent_candidates(None, &[], &[Agy, Codex], Claude),
            vec![Codex, Agy]
        );
        // Nothing installed returns fallback.
        assert_eq!(select_agent_candidates(None, &[], &[], Agy), vec![Agy]);
    }

    #[test]
    fn plain_text_sanitizer_strips_markdown_across_streaming_chunks() {
        let sample = "\n\n### Objetivo\nUse **texto puro** em `src/main.rs`.\n* Primeiro passo\n```rust\nfn x() {}\n```\n";
        let whole = sanitize_plain_text(sample);
        assert!(!whole.contains('*') && !whole.contains('#') && !whole.contains('`'), "{whole}");
        assert!(whole.contains("- Primeiro passo"), "{whole}");
        assert!(whole.contains("fn x() {}"), "{whole}");

        let mut st = PlainTextSanitizer::new();
        let mut streamed = String::new();
        for ch in sample.chars() {
            let mut buf = [0u8; 4];
            streamed.push_str(&st.push(ch.encode_utf8(&mut buf)));
        }
        streamed.push_str(&st.finish());
        assert_eq!(streamed.trim(), whole);
    }

    #[test]
    fn prompt_builder_is_adaptive_plain_text_and_config_matches_spec() {
        assert_eq!(TRIAGE_MAX_TOKENS, 320);
        assert!((TRIAGE_TEMPERATURE - 0.2).abs() < 1e-6);
        assert_eq!(ENHANCE_MAX_TOKENS, 500);
        assert!((ENHANCE_TEMPERATURE - 0.35).abs() < 1e-6);
        let p = build_prompt("melhore a tela de login", Path::new("."), None, None, &[]);
        assert!(p.contains("Senior Software Architect"));
        assert!(p.contains("STRICTLY NO MARKDOWN"));

        let t = build_triage_prompt("criar blog para academia", Path::new("."), None, &[], None);
        assert!(t.contains("\"needs_info\""));
        assert!(t.contains("\"ready\""));
        assert!(!t.contains("User custom instructions"));

        let t_custom = build_triage_prompt(
            "criar blog para academia",
            Path::new("."),
            None,
            &[],
            Some("  Usar Next.js + Tailwind  "),
        );
        assert!(t_custom.contains("User custom instructions"));
        assert!(t_custom.contains("Usar Next.js + Tailwind"));

        let w = build_prompt_with_answers(
            "criar blog para academia",
            &[("Paleta".into(), "Grafite + limão".into())],
            Path::new("."),
            None,
            &[],
            Some("Manter respostas curtas"),
        );
        assert!(w.contains("Grafite + limão"));
        assert!(w.contains("STRICTLY NO MARKDOWN"));
        assert!(w.contains("User custom instructions"));
        assert!(w.contains("Manter respostas curtas"));
    }

    #[test]
    fn parse_triage_response_handles_ready_and_needs_info() {
        let ready = r#"{"status":"ready","prompt":"Objetivo: **criar** API `v1`"}"#;
        assert_eq!(
            parse_triage_response(ready),
            Some(TriageOutcome::Ready("Objetivo: criar API v1".into()))
        );

        let needs = "```json\n{\"status\":\"needs_info\",\"questions\":[{\"id\":\"q1\",\"question\":\"Qual stack?\",\"options\":[\"Astro (SEO)\",\"Next.js (React)\"]},{\"id\":\"q2\",\"question\":\"Vazia\",\"options\":[]}]}\n```";
        let Some(TriageOutcome::NeedsInfo(qs)) = parse_triage_response(needs) else {
            panic!("expected NeedsInfo");
        };
        assert_eq!(qs.len(), 1);
        assert_eq!(qs[0].id, "q1");
        assert_eq!(qs[0].question, "Qual stack?");
        assert_eq!(qs[0].options, vec!["Astro (SEO)", "Next.js (React)"]);

        assert!(parse_triage_response("texto solto sem json").is_none());
    }

    #[test]
    fn agy_effort_detection_stream_parsing_models_and_cooldown_match_spec() {
        assert!(agy_model_has_effort("gemini-4-argon-medium"));
        assert!(agy_model_has_effort("gemini-3.8-flash-low"));
        assert!(!agy_model_has_effort("gemini-2.5-flash"));

        assert_eq!(
            parse_agy_stream_line(r#"{"event":"step_update","step_update":{"step_type":"agent_response","text_delta":"ola"}}"#),
            AgyStreamEvent::Text("ola".into())
        );
        assert_eq!(
            parse_agy_stream_line(r#"{"event":"result","result":{"status":"SUCCESS","response":"ok"}}"#),
            AgyStreamEvent::ResultFallback("ok".into())
        );
        assert_eq!(
            parse_agy_stream_line(r#"{"event":"result","result":{"status":"ERROR","error":"bad model"}}"#),
            AgyStreamEvent::Error("bad model".into())
        );

        let models = vec![
            crate::session::ModelOpt { id: "default".into(), name: "Default".into(), efforts: vec![] },
            crate::session::ModelOpt { id: "gemini-pro-orchestrator-neon".into(), name: "Orchestrator".into(), efforts: vec![] },
            crate::session::ModelOpt { id: "gemini-4-neon-high".into(), name: "Gemini 4 Neon".into(), efforts: vec![] },
            crate::session::ModelOpt { id: "gemini-3.8-flash-low".into(), name: "Gemini 3.8 Flash (Low)".into(), efforts: vec![] },
        ];
        let filtered = enhancer_models_for(AgentKind::Agy, models);
        let ids: Vec<_> = filtered.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["gemini-3.8-flash-low", "gemini-4-neon-high"]);

        assert!(is_auth_or_quota_error("Not logged in · Please run /login"));
        assert!(is_auth_or_quota_error("Rate limit exceeded (429)"));
        assert!(!is_auth_or_quota_error("empty response from agent"));
    }
}
