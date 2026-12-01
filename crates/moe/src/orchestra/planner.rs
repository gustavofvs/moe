//! Spec-to-Board DAG planner: turns a free-form feature specification into an acyclic
//! dependency graph of inbox cards that Moe can dispatch in parallel up to the WIP limit.

use std::path::Path;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

use futures::StreamExt as _;
use moe_acp::{AgentKind, Event};
use serde::Deserialize;
use serde_json::{Value, json};

const PLANNER_TIMEOUT: Duration = Duration::from_secs(60);

/// A single card produced by the Spec-to-Board planner before persistence.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PlannedCard {
    pub title: String,
    #[serde(default)]
    pub spec: String,
    /// Zero-based indices into the enclosing plan slice of prerequisite cards.
    #[serde(default)]
    pub depends_on: Vec<usize>,
    #[serde(default)]
    pub budget_tokens: Option<i64>,
}

fn strip_code_fences(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("```") {
        let after_lang = rest.find('\n').map_or(rest, |i| &rest[i + 1..]);
        if let Some(inner) = after_lang.strip_suffix("```") {
            return inner.trim().to_string();
        }
    }
    trimmed.to_string()
}

fn extract_json_array(raw: &str) -> String {
    let stripped = strip_code_fences(raw);
    if let (Some(start), Some(end)) = (stripped.find('['), stripped.rfind(']'))
        && start < end
    {
        return stripped[start..=end].to_string();
    }
    stripped
}

fn visit_dag(i: usize, cards: &[PlannedCard], state: &mut [u8]) -> Result<(), String> {
    match state[i] {
        1 => return Err(format!("dependency cycle detected at card index {i}")),
        2 => return Ok(()),
        _ => {}
    }
    state[i] = 1;
    for &dep in &cards[i].depends_on {
        visit_dag(dep, cards, state)?;
    }
    state[i] = 2;
    Ok(())
}

/// Parses and validates a planner JSON array, rejecting empty plans, bad dependency indices,
/// self-dependencies, and cycles.
pub fn parse_plan(raw: &str) -> Result<Vec<PlannedCard>, String> {
    let json_text = extract_json_array(raw);
    let mut cards: Vec<PlannedCard> = serde_json::from_str(&json_text).map_err(|e| format!("invalid planner JSON: {e}"))?;
    let total = cards.len();
    if total == 0 {
        return Err("planner returned zero cards".into());
    }
    for (idx, card) in cards.iter_mut().enumerate() {
        card.title = card.title.trim().to_string();
        card.spec = card.spec.trim().to_string();
        if card.title.is_empty() {
            return Err(format!("planned card #{idx} has an empty title"));
        }
        for &dep in &card.depends_on {
            if dep >= total {
                return Err(format!("planned card #{idx} depends on out-of-range index {dep}"));
            }
            if dep == idx {
                return Err(format!("planned card #{idx} cannot depend on itself"));
            }
        }
    }
    // 3-color cycle detection: 0 = unvisited, 1 = visiting, 2 = done.
    let mut state = vec![0u8; cards.len()];
    for i in 0..cards.len() {
        visit_dag(i, &cards, &mut state)?;
    }
    Ok(cards)
}

/// Builds a concise prompt instructing an agent to decompose `spec` into a JSON card DAG.
pub fn build_planner_prompt(spec: &str, cwd: &Path, memory: Option<&str>) -> String {
    let mut ctx = format!("Project root: {}\n", cwd.display());
    if let Some(m) = memory {
        ctx.push_str("\nProject memory:\n");
        ctx.push_str(m);
        ctx.push('\n');
    }
    format!(
        "Break the following feature specification into a minimal, parallelizable DAG of kanban implementation cards.\n\
         Output ONLY a raw JSON array (no prose or markdown outside the JSON) where each item matches:\n\
         {{\"title\":\"short imperative title\",\"spec\":\"concrete acceptance criteria and files/modules to edit\",\"depends_on\":[],\"budget_tokens\":null}}\n\
         Rules:\n\
         - `depends_on` holds 0-based indices into THIS array of prerequisite cards that must finish before this card starts.\n\
         - Never overlap the same edited files in two independent (parallel) cards unless ordered by `depends_on`.\n\
         - Keep between 2 and 8 cohesive cards.\n\n\
         {ctx}\n\
         Feature specification:\n{spec}"
    )
}

fn reject_permission(client: &moe_acp::Client, id: Value, params: &Value) {
    let reject_id = params["options"].as_array().and_then(|opts| {
        opts.iter()
            .find(|o| o["kind"].as_str().is_some_and(|k| k.starts_with("reject")))
            .and_then(|o| o["optionId"].as_str())
    });
    let reply = match reject_id {
        Some(opt) => moe_acp::permission_selected(opt),
        None => json!({"outcome": {"outcome": "cancelled"}}),
    };
    client.respond(id, reply);
}

/// Runs an ephemeral one-shot ACP turn (no holder, no persisted session) to generate a card DAG.
pub fn run_planner_oneshot(
    agent: AgentKind,
    model: Option<String>,
    cwd: &Path,
    prompt: String,
    cancel: Arc<AtomicBool>,
) -> Result<String, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("cancelled".into());
    }
    let (tx, mut rx) = futures::channel::mpsc::unbounded();
    let client = moe_acp::Client::spawn(agent, cwd, tx).map_err(|e| e.to_string())?;
    let watch_cancel = cancel.clone();
    let watch_client = client.clone();
    let done = Arc::new(AtomicBool::new(false));
    let watch_done = done.clone();
    std::thread::spawn(move || {
        let deadline = Instant::now() + PLANNER_TIMEOUT;
        while !watch_done.load(Ordering::Relaxed) {
            if watch_cancel.load(Ordering::Relaxed) || Instant::now() >= deadline {
                watch_client.terminate();
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    });

    let out = Arc::new(std::sync::Mutex::new(String::new()));
    let reader_out = out.clone();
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
                            && let Ok(mut g) = reader_out.lock()
                        {
                            g.push_str(chunk);
                        }
                    }
                    Event::Permission { id, params } => {
                        reject_permission(&reader_client, id, &params);
                    }
                    _ => {}
                }
            }
        });
    });

    let meta = model.map_or_else(|| json!({}), |m| json!({"model": m}));
    let res = futures::executor::block_on(async {
        let (sid, _) = client.open_session(cwd, vec![], meta.clone()).await.map_err(|e| e.to_string())?;
        moe_acp::flat(client.prompt(&sid, vec![json!({"type": "text", "text": prompt})], meta).await)
            .map_err(|e| e.to_string())
    });
    done.store(true, Ordering::Relaxed);
    client.terminate();
    drop(client);
    let _ = reader.join();

    if cancel.load(Ordering::Relaxed) {
        return Err("cancelled".into());
    }
    res?;

    let raw = out.lock().map_or_else(|_| String::new(), |g| g.clone());
    if raw.trim().is_empty() {
        Err("empty response from agent".into())
    } else {
        Ok(raw)
    }
}

/// Persists validated planned cards into `db`'s inbox and wires their dependency edges.
pub fn commit_plan(db: &mut moe_db::Db, project: &str, cards: &[PlannedCard]) -> moe_db::Result<Vec<i64>> {
    let mut ids = Vec::with_capacity(cards.len());
    for card in cards {
        let id = db.add_card(&moe_db::NewCard {
            project: project.to_string(),
            title: card.title.clone(),
            spec: card.spec.clone(),
            budget_tokens: card.budget_tokens,
            ..Default::default()
        })?;
        ids.push(id);
    }
    for (idx, card) in cards.iter().enumerate() {
        if card.depends_on.is_empty() {
            continue;
        }
        let dep_ids: Vec<i64> = card.depends_on.iter().filter_map(|&d| ids.get(d).copied()).collect();
        db.set_card_deps(ids[idx], &dep_ids)?;
    }
    Ok(ids)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_plan_handles_fenced_json_and_rejects_cycles() {
        let fenced = "Here is the plan:\n```json\n[\n  {\"title\":\"Add schema\",\"spec\":\"Create tables\",\"depends_on\":[]},\n  {\"title\":\"Build API\",\"spec\":\"Expose endpoints\",\"depends_on\":[0]},\n  {\"title\":\"Wire UI\",\"spec\":\"Connect view\",\"depends_on\":[0,1]}\n]\n```";
        let plan = parse_plan(fenced).expect("valid DAG");
        assert_eq!(plan.len(), 3);
        assert_eq!(plan[2].depends_on, vec![0, 1]);

        let cyclic = r#"[
          {"title":"A","depends_on":[1]},
          {"title":"B","depends_on":[0]}
        ]"#;
        assert!(parse_plan(cyclic).unwrap_err().contains("cycle"));
        assert!(parse_plan(r#"[{"title":"A","depends_on":[5]}]"#).unwrap_err().contains("out-of-range"));
    }

    #[test]
    fn commit_plan_persists_dag_and_drives_dispatchable_order() {
        let mut db = moe_db::Db::memory().unwrap();
        let plan = parse_plan(
            r#"[
              {"title":"Core types","spec":"Define models","depends_on":[]},
              {"title":"DB layer","spec":"SQLite queries","depends_on":[]},
              {"title":"UI screen","spec":"Render list","depends_on":[0,1]}
            ]"#,
        )
        .unwrap();
        let ids = commit_plan(&mut db, "/proj", &plan).unwrap();
        assert_eq!(ids.len(), 3);

        let disp0: Vec<i64> = db.dispatchable_cards("/proj").unwrap().into_iter().map(|c| c.id).collect();
        assert_eq!(disp0, vec![ids[0], ids[1]]);

        db.move_card(ids[0], "done", None, None).unwrap();
        let disp1: Vec<i64> = db.dispatchable_cards("/proj").unwrap().into_iter().map(|c| c.id).collect();
        assert_eq!(disp1, vec![ids[1]], "UI still waits for DB layer");

        db.move_card(ids[1], "done", None, None).unwrap();
        let disp2: Vec<i64> = db.dispatchable_cards("/proj").unwrap().into_iter().map(|c| c.id).collect();
        assert_eq!(disp2, vec![ids[2]], "UI unblocks once both deps are done");
    }
}
