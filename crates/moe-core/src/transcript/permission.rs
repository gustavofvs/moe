use super::{Deserialize, Item, Serialize, Transcript, Value, command_of};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum StepStatus {
    Pending,
    Running,
    Done,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Step {
    pub content: String,
    pub status: StepStatus,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PermOption {
    pub id: String,
    pub name: String,
    /// `allow_once`, `allow_always`, `reject_once`, `reject_always`.
    pub kind: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Permission {
    /// JSON-RPC id to answer.
    pub rpc_id: Value,
    pub title: String,
    pub command: Option<String>,
    /// Tool asking (`Bash`, `Edit`, ...) and its main argument, for persistent rules; absent in older transcripts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// The user chose "Always allow" for this tool earlier in the session: the app allows it unless a rule denies.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub session_always: bool,
    pub options: Vec<PermOption>,
    /// Name of the option picked, once answered.
    pub answer: Option<String>,
    /// Claude's `AskUserQuestion`: questions to answer instead of allow/reject.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub questions: Vec<Question>,
    /// Option indexes picked per question while answering; `options.len()` is "Other".
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub picked: Vec<Vec<usize>>,
    /// The question on screen (Claude shows one at a time).
    #[serde(default)]
    pub page: usize,
    /// "Other" text per question.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub other: Vec<String>,
    /// Questions the user skipped (answered "[No preference]").
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<bool>,
    /// Keyboard highlight on the page (multi-select: Enter toggles it).
    #[serde(default)]
    pub cursor: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Question {
    /// Never shown: Claude Desktop doesn't either.
    pub header: String,
    pub question: String,
    pub multi: bool,
    /// (label, description)
    pub options: Vec<(String, String)>,
    /// Markdown preview per option ("" = none), shown under the picked option on single-select.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub previews: Vec<String>,
}

/// What a skipped question answers, as in Claude Desktop.
pub const NO_PREFERENCE: &str = "[No preference]";

impl Permission {
    fn fit(&mut self) {
        let n = self.questions.len();
        self.picked.resize(n, vec![]);
        self.other.resize(n, String::new());
        self.skipped.resize(n, false);
    }

    /// Picks option `o` of question `q` (`options.len()` = "Other"): toggles it on a multi-select, replaces the pick otherwise.
    pub fn pick(&mut self, q: usize, o: usize) {
        let Some(x) = self.questions.get(q) else { return };
        let multi = x.multi;
        if o > x.options.len() {
            return;
        }
        self.fit();
        self.skipped[q] = false;
        self.cursor = o;
        let p = &mut self.picked[q];
        if !multi {
            *p = vec![o];
        } else if let Some(i) = p.iter().position(|&x| x == o) {
            p.remove(i);
        } else {
            p.push(o);
        }
    }

    pub fn is_picked(&self, q: usize, o: usize) -> bool {
        self.picked.get(q).is_some_and(|p| p.contains(&o))
    }

    /// Question `q` has a pick or was skipped.
    pub fn answered(&self, q: usize) -> bool {
        self.skipped.get(q).copied().unwrap_or(false) || self.picked.get(q).is_some_and(|p| !p.is_empty())
    }

    /// First question still without an answer.
    pub fn unanswered(&self) -> Option<usize> {
        (0..self.questions.len()).find(|&q| !self.answered(q))
    }

    pub fn set_other(&mut self, q: usize, text: &str) {
        if q < self.questions.len() {
            self.fit();
            self.other[q] = text.to_string();
        }
    }

    pub fn other_of(&self, q: usize) -> &str {
        self.other.get(q).map_or("", String::as_str)
    }

    /// Shows question `page` (ignored out of range).
    pub fn go(&mut self, page: usize) {
        if page < self.questions.len() && page != self.page {
            self.page = page;
            self.cursor = self.picked.get(page).and_then(|p| p.first().copied()).unwrap_or(0);
        }
    }

    pub fn is_last(&self) -> bool {
        self.page + 1 >= self.questions.len()
    }

    /// Next / Submit: moves on when the page is answered; true when it's time to send.
    pub fn next(&mut self) -> bool {
        if self.is_last() {
            return self.unanswered().is_none();
        }
        if self.answered(self.page) {
            self.go(self.page + 1);
        }
        false
    }

    /// Skip: this question answers "[No preference]"; moves on, and on the last page goes back to
    /// the first unanswered one or, with none left, returns true (send).
    pub fn skip(&mut self) -> bool {
        let q = self.page;
        if q >= self.questions.len() {
            return false;
        }
        self.fit();
        (self.picked[q], self.other[q], self.skipped[q]) = (vec![], String::new(), true);
        if !self.is_last() {
            self.go(q + 1);
            return false;
        }
        match self.unanswered() {
            Some(u) => {
                self.go(u);
                false
            }
            None => true,
        }
    }

    /// ↑/↓ over the page's options and "Other", wrapping; on a single-select the highlight picks.
    pub fn move_cursor(&mut self, down: bool) {
        let Some(x) = self.questions.get(self.page) else { return };
        let (n, multi) = (x.options.len() + 1, x.multi);
        self.cursor = if down { (self.cursor + 1) % n } else { (self.cursor + n - 1) % n };
        if !multi {
            self.pick(self.page, self.cursor);
        }
    }

    /// Markdown preview of the picked option of question `q` (single-select only, like Claude).
    pub fn preview(&self, q: usize) -> Option<&str> {
        let x = self.questions.get(q).filter(|x| !x.multi)?;
        let o = *self.picked.get(q)?.first()?;
        x.previews.get(o).map(String::as_str).filter(|s| !s.is_empty())
    }

    /// `AskUserQuestion`'s `answers` (`{question: label}`, multi-select labels joined by ", " as the CLI does).
    /// None until every question has a pick or was skipped; "Other" left empty answers "Something else".
    pub fn answers(&self) -> Option<serde_json::Map<String, Value>> {
        self.questions
            .iter()
            .enumerate()
            .map(|(q, x)| {
                if self.skipped.get(q).copied().unwrap_or(false) {
                    return Some((x.question.clone(), Value::String(NO_PREFERENCE.into())));
                }
                let mut picks = self.picked.get(q)?.clone();
                picks.sort_unstable();
                let labels: Vec<String> = picks
                    .iter()
                    .filter_map(|&o| match x.options.get(o) {
                        Some((l, _)) => Some(l.clone()),
                        None if o == x.options.len() => Some(Some(self.other_of(q).trim()).filter(|t| !t.is_empty()).unwrap_or("Something else").to_string()),
                        None => None,
                    })
                    .collect();
                (!labels.is_empty()).then(|| (x.question.clone(), Value::String(labels.join(", "))))
            })
            .collect()
    }
}

/// `AskUserQuestion`'s `questions` input → [`Question`]s.
pub(super) fn questions_of(v: &Value) -> Vec<Question> {
    let s = |v: &Value| v.as_str().unwrap_or_default().to_string();
    v.as_array()
        .into_iter()
        .flatten()
        .map(|q| Question {
            header: s(&q["header"]),
            question: s(&q["question"]),
            multi: q["multiSelect"].as_bool().unwrap_or(false),
            options: q["options"].as_array().into_iter().flatten().map(|o| (s(&o["label"]), s(&o["description"]))).collect(),
            previews: q["options"].as_array().into_iter().flatten().map(|o| s(&o["preview"])).collect(),
        })
        .collect()
}

impl Transcript {
    pub fn push_permission(&mut self, rpc_id: Value, params: &Value) {
        let tc = &params["toolCall"];
        let options = params["options"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|o| PermOption {
                        id: o["optionId"].as_str().unwrap_or_default().to_string(),
                        name: o["name"].as_str().unwrap_or_default().to_string(),
                        kind: o["kind"].as_str().unwrap_or_default().to_string(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let tool = tc["_meta"]["moe"]["tool"].as_str();
        self.items.push(Item::Permission(Permission {
            rpc_id,
            title: tc["title"].as_str().unwrap_or_default().to_string(),
            command: command_of(&tc["rawInput"]),
            tool: tool.map(str::to_string),
            target: tool.and_then(|t| crate::permrules::main_argument(t, &tc["rawInput"])),
            session_always: tc["_meta"]["moe"]["sessionAlways"].as_bool().unwrap_or(false),
            options,
            answer: None,
            questions: questions_of(&tc["_meta"]["moe"]["questions"]),
            picked: vec![],
            page: 0,
            other: vec![],
            skipped: vec![],
            cursor: 0,
        }));
    }
}
