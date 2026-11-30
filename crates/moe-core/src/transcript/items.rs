use super::*;

/// An image in the chat, from the user or the agent. `bytes` is shared so clones are cheap
/// and the UI can cache its decoded texture by pointer.
#[derive(Clone, Debug, PartialEq)]
pub struct Img {
    pub mime: String,
    pub bytes: Arc<[u8]>,
}

/// Saved as `{mime, data: base64}` so session files stay JSON.
impl Serialize for Img {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        json!({"mime": self.mime, "data": base64::engine::general_purpose::STANDARD.encode(&self.bytes)}).serialize(s)
    }
}

impl<'de> Deserialize<'de> for Img {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        Img::from_b64(v["mime"].as_str().unwrap_or("image/png"), v["data"].as_str().unwrap_or("")).ok_or_else(|| serde::de::Error::custom("bad image data"))
    }
}

impl Img {
    pub fn new(mime: impl Into<String>, bytes: Vec<u8>) -> Self {
        Img { mime: mime.into(), bytes: bytes.into() }
    }

    pub fn from_b64(mime: &str, data: &str) -> Option<Self> {
        match base64::engine::general_purpose::STANDARD.decode(data.trim()) {
            Ok(b) => Some(Img::new(mime, b)),
            Err(e) => {
                tracing::warn!(%mime, error = %e, "dropping image with invalid base64");
                None
            }
        }
    }

    /// ACP prompt content block.
    pub fn to_block(&self) -> Value {
        json!({"type": "image", "mimeType": self.mime, "data": base64::engine::general_purpose::STANDARD.encode(&self.bytes)})
    }

    /// Guesses the MIME type from the file extension; None for non-images.
    pub fn mime_for(path: &std::path::Path) -> Option<&'static str> {
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "png" => Some("image/png"),
            "jpg" | "jpeg" => Some("image/jpeg"),
            "gif" => Some("image/gif"),
            "webp" => Some("image/webp"),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Item {
    User {
        text: String,
        images: Vec<Img>,
        /// Unix seconds when sent (0 for replayed history).
        #[serde(default)]
        at: u64,
        /// Sent by Moe, not typed: "orchestrator" (coordinator instructions), "worker" (a
        /// card's brief) or "note" ([moe] updates). Shown as a compact row, not a bubble.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        system: Option<String>,
    },
    Agent { text: String, images: Vec<Img> },
    Thought { text: String },
    Tool(Tool),
    Plan(Vec<Step>),
    Permission(Permission),
    /// What the orchestrator decided after a turn; `sent` once its prompt went out.
    Orchestrator { decision: Decision, sent: bool },
    /// A chapter marker (sessions MCP `mark_chapter`).
    Chapter { title: String },
    /// An artifact version the agent published (card in the chat).
    Artifact { id: String, version: u32 },
    Error { text: String },
    /// Context compaction: running until `done`, then a marker (`from` = tokens before, `to` = after).
    Compact {
        done: bool,
        #[serde(default)]
        from: u64,
        #[serde(default)]
        to: Option<u64>,
        #[serde(default)]
        idle: bool,
    },
    /// Session migrated from one model/engine to another without losing the visible transcript.
    Migrated { from: String, to: String },
    TurnEnd { secs: u64, stop: String },
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    pub cost: Option<(f64, String)>,
    pub tokens: u64,
    pub ctx_used: u64,
    pub ctx_size: u64,
    pub turns: u32,
    pub agent_secs: u64,
}

/// A slash command or skill the agent advertises (ACP `available_commands_update`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(from = "CmdRepr")]
pub struct Cmd {
    pub name: String,
    pub description: String,
    /// What the command takes ("[args]"); empty: it runs without an argument.
    pub hint: String,
}

/// Saved transcripts hold commands as plain names; accept both shapes.
#[derive(Deserialize)]
#[serde(untagged)]
enum CmdRepr {
    Name(String),
    Full { name: String, #[serde(default)] description: String, #[serde(default)] hint: String },
}

impl From<CmdRepr> for Cmd {
    fn from(r: CmdRepr) -> Self {
        match r {
            CmdRepr::Name(name) => Cmd { name, ..Cmd::default() },
            CmdRepr::Full { name, description, hint } => Cmd { name, description, hint },
        }
    }
}

/// The agent's new list; a name sent without a description keeps the one already known
/// (Claude's init lists bare names, its `initialize` reply carries the descriptions).
pub(super) fn merge_commands(old: &[Cmd], update: &Value) -> Vec<Cmd> {
    let mut out: Vec<Cmd> = vec![];
    for c in update.as_array().into_iter().flatten() {
        let Some(name) = c["name"].as_str() else { continue };
        let text = |k: &str| c[k].as_str().unwrap_or_default().to_string();
        let mut cmd = Cmd { name: name.to_string(), description: text("description"), hint: c["input"]["hint"].as_str().map_or_else(|| text("argumentHint"), str::to_string) };
        if cmd.description.is_empty()
            && let Some(o) = old.iter().find(|o| o.name == cmd.name)
        {
            cmd.description.clone_from(&o.description);
            if cmd.hint.is_empty() {
                cmd.hint.clone_from(&o.hint);
            }
        }
        if !out.iter().any(|o| o.name == cmd.name) {
            out.push(cmd);
        }
    }
    out
}
