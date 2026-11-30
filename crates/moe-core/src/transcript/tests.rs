#[test]
fn commands_keep_descriptions_across_updates_and_old_saves_load() {
    let rich = json!([{"name": "review", "description": "Review a PR", "argumentHint": "[pr]"}]);
    let first = merge_commands(&[], &rich);
    assert_eq!(first, [Cmd { name: "review".into(), description: "Review a PR".into(), hint: "[pr]".into() }]);
    // Claude's init lists bare names afterwards: the descriptions stay.
    assert_eq!(merge_commands(&first, &json!([{"name": "review", "description": ""}, {"name": "init"}])).iter().map(|c| c.description.as_str()).collect::<Vec<_>>(), ["Review a PR", ""]);
    let old: Vec<Cmd> = serde_json::from_str(r#"["clear", {"name": "x", "description": "d"}]"#).unwrap();
    assert_eq!(old[0].name, "clear");
    assert_eq!(old[1].description, "d");
}

use super::*;

fn up(u: Value) -> Value {
    json!({"sessionId": "s", "update": u})
}

#[test]
fn one_line_keeps_the_first_line_of_a_heredoc() {
    let cmd = "cd /x; python3 - <<'EOF'\nimport re\np='a'\nEOF";
    assert_eq!(one_line(cmd), "cd /x; python3 - <<'EOF'…");
    assert_eq!(one_line("\n  \ncd /x; cargo test\n"), "cd /x; cargo test");
    assert_eq!(one_line("cd /x; cargo test"), "cd /x; cargo test");
    assert_eq!(one_line(""), "");
}

fn task(m: &Value) -> Value {
    up(json!({"sessionUpdate": "session_info_update", "_meta": {"moe": m}}))
}

#[test]
fn a_background_task_runs_then_finishes_with_its_elapsed_time() {
    let mut t = Transcript::default();
    t.apply(&task(&json!({"at": 1_000, "task": {"event": "started", "id": "b1", "kind": "local_bash", "title": "npm test"}})));
    let b = &t.tasks[0];
    assert_eq!((b.status, b.title.as_str(), b.kind.as_str(), b.started_at), (TaskStatus::Running, "npm test", "local_bash", 1_000));
    assert_eq!(b.elapsed_ms(4_500), 3_500, "live while running");
    assert!(t.tasks_running());
    t.apply(&task(&json!({"at": 2_000, "task": {"event": "progress", "id": "b1", "summary": "ran 3 of 9"}})));
    assert_eq!((t.tasks[0].status, t.tasks[0].summary.as_str(), t.tasks[0].title.as_str()), (TaskStatus::Running, "ran 3 of 9", "npm test"));
    t.apply(&task(&json!({"at": 6_000, "task": {"event": "done", "id": "b1", "status": "failed", "summary": "exit 1", "outputFile": "/tmp/b1.out"}})));
    let b = &t.tasks[0];
    assert_eq!((b.status, b.ended_at, b.output_file.as_deref(), b.summary.as_str()), (TaskStatus::Failed, Some(6_000), Some("/tmp/b1.out"), "exit 1"));
    assert_eq!(b.elapsed_ms(99_000), 5_000, "frozen at the end");
    assert!(!t.tasks_running());
    // The CLI's own duration wins over Moe's clock.
    t.apply(&task(&json!({"at": 7_000, "task": {"event": "started", "id": "a1", "kind": "local_agent", "title": "Explore"}})));
    t.apply(&task(&json!({"at": 9_000, "task": {"event": "done", "id": "a1", "status": "completed", "durationMs": 1_234}})));
    assert_eq!(t.tasks[1].elapsed_ms(99_000), 1_234);
    // Claude Desktop: killed after it completed reads as stopped; a kill of a failed one changes nothing.
    t.apply(&task(&json!({"task": {"event": "updated", "id": "a1", "status": "stopped"}})));
    t.apply(&task(&json!({"task": {"event": "updated", "id": "b1", "status": "stopped"}})));
    assert_eq!((t.tasks[1].status, t.tasks[0].status), (TaskStatus::Stopped, TaskStatus::Failed));
}

#[test]
fn tasks_seen_late_and_the_live_list() {
    let mut t = Transcript::default();
    // A notification for a task Moe never saw start (attached mid-way) still lists it, named by its summary.
    t.apply(&task(&json!({"at": 5, "task": {"event": "done", "id": "x", "status": "completed", "summary": "Background command \"ls\" completed\nmore"}})));
    assert_eq!((t.tasks[0].title.as_str(), t.tasks[0].status), ("Background command \"ls\" completed…", TaskStatus::Completed));
    t.apply(&task(&json!({"at": 10, "task": {"event": "started", "id": "gone", "title": "old"}})));
    t.apply(&task(&json!({"at": 20, "tasks": [{"id": "w1", "kind": "local_workflow", "title": "Review"}, {"id": "s1", "kind": "local_agent", "title": "step", "parent": "w1"}]})));
    let ids: Vec<(&str, TaskStatus)> = t.tasks.iter().map(|b| (b.id.as_str(), b.status)).collect();
    assert_eq!(ids, [("x", TaskStatus::Completed), ("gone", TaskStatus::Completed), ("w1", TaskStatus::Running), ("s1", TaskStatus::Running)]);
    assert_eq!((t.tasks[1].ended_at, t.tasks[3].parent.as_deref()), (Some(20), Some("w1")));
    t.agent_exited();
    assert!(!t.tasks_running(), "the agent's exit takes its tasks along");
    assert_eq!(t.tasks[2].status, TaskStatus::Stopped);
}

#[test]
fn a_tool_started_before_a_steer_is_closed_with_the_turn() {
    let mut t = Transcript::default();
    t.push_user("go".into(), vec![]);
    t.apply(&json!({"update": {"sessionUpdate": "tool_call", "toolCallId": "t1", "title": "sleep", "status": "in_progress"}}));
    t.push_user("steer".into(), vec![]);
    t.end_turn(&json!({"stopReason": "cancelled"}), 1);
    assert_eq!(t.tools().next().unwrap().status, ToolStatus::Failed);
}

#[test]
fn work_a_task_woke_shows_until_its_result() {
    let mut t = Transcript::default();
    t.push_user("oi".into(), vec![]);
    t.end_turn(&json!({"stopReason": "end_turn"}), 1);
    t.apply(&task(&json!({"at": 50, "task": {"event": "done", "id": "b1", "status": "completed"}, "awake": true})));
    assert_eq!(t.awake, Some(50));
    assert!(!t.awaiting_turn_end(), "still not a turn of Moe's (card #28)");
    t.apply(&task(&json!({"at": 90, "awake": false})));
    assert_eq!(t.awake, None);
    t.apply(&task(&json!({"awake": true})));
    t.push_user("again".into(), vec![]);
    assert_eq!(t.awake, None, "a new prompt's own turn takes over");
}

#[test]
fn a_turn_is_awaited_only_while_a_prompt_has_no_end() {
    let mut t = Transcript::default();
    assert!(!t.awaiting_turn_end(), "empty");
    t.push_user("oi".into(), vec![]);
    t.apply(&up(json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "..."}})));
    assert!(t.awaiting_turn_end(), "prompt sent, no end yet");
    t.end_turn(&json!({"stopReason": "end_turn"}), 1);
    assert!(!t.awaiting_turn_end());
    // The agent works on after its turn ended (a background task woke it): not a turn of Moe's.
    t.apply(&up(json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "done in background"}})));
    assert!(!t.awaiting_turn_end(), "output after a turn end with no new prompt");
    t.push_user("again".into(), vec![]);
    assert!(t.awaiting_turn_end());
    t.items.push(Item::Error { text: "agent exited".into() });
    assert!(!t.awaiting_turn_end(), "an error ends the turn too");
}

fn tool(kind: &str, title: &str, status: ToolStatus) -> Tool {
    Tool { id: String::new(), title: title.into(), kind: kind.into(), status, command: None, output: String::new(), diffs: vec![], images: vec![], server: None, name: None, input: None, activity: None, subagent_steps: vec![] }
}

#[test]
fn step_counts_group_by_verb_in_first_seen_order() {
    let ok = ToolStatus::Done;
    let mut mcp = tool("other", "backboard: list tasks", ok);
    mcp.server = Some("backboard".into());
    let ts = [tool("execute", "ls", ok), tool("read", "Read a", ok), tool("execute", "cargo test", ToolStatus::Failed), tool("read", "Read b", ok), tool("other", "ToolSearch", ok), mcp];
    let refs: Vec<&Tool> = ts.iter().collect();
    let (parts, more) = step_counts(&refs);
    let got: Vec<(StepWork, usize, usize)> = parts.into_iter().map(|p| (p.work, p.n, p.failed)).collect();
    assert_eq!(got, vec![(StepWork::Commands, 2, 1), (StepWork::Reads, 2, 0), (StepWork::Tools, 1, 0), (StepWork::Server("backboard".into()), 1, 0)]);
    assert_eq!(more, None, "4 parts: one left over is shown, not folded");
}

#[test]
fn step_counts_fold_the_rest_into_more_actions() {
    let f = ToolStatus::Failed;
    let ts = [tool("execute", "ls", ToolStatus::Done), tool("read", "Read a", ToolStatus::Done), tool("edit", "Edit a", ToolStatus::Done), tool("search", "Grep x", f), tool("fetch", "Fetch u", ToolStatus::Done), tool("fetch", "Fetch v", f), tool("other", "Agent: look around", ToolStatus::Done)];
    let refs: Vec<&Tool> = ts.iter().collect();
    let (parts, more) = step_counts(&refs);
    assert_eq!(parts.iter().map(|p| p.work.clone()).collect::<Vec<_>>(), vec![StepWork::Commands, StepWork::Reads, StepWork::Edits]);
    let more = more.unwrap();
    assert_eq!((more.n, more.failed), (4, 2));
}

#[test]
fn subagent_activity_rides_on_the_agent_row() {
    let mut t = Transcript::default();
    t.apply(&up(json!({"sessionUpdate": "tool_call", "toolCallId": "a", "title": "Agent: look", "kind": "other", "status": "in_progress"})));
    t.apply(&up(json!({"sessionUpdate": "tool_call_update", "toolCallId": "a", "_meta": {"moe": {"subagent": {
        "latest": "Read", "count": 1, "call": {"id": "c1", "name": "Read", "detail": "src/main.rs"}
    }}}})));
    t.apply(&up(json!({"sessionUpdate": "tool_call_update", "toolCallId": "a", "_meta": {"moe": {"subagent": {
        "result": {"id": "c1", "failed": false}
    }}}})));
    t.apply(&up(json!({"sessionUpdate": "tool_call_update", "toolCallId": "a", "_meta": {"moe": {"subagent": {
        "latest": "Bash", "count": 2, "call": {"id": "c2", "name": "Bash", "detail": "cargo test"}
    }}}})));
    let a = t.tools().next().unwrap();
    assert_eq!((a.activity.clone(), a.status), (Some(("Bash".into(), 2)), ToolStatus::Running));
    assert_eq!(a.subagent_steps.len(), 2);
    assert_eq!((a.subagent_steps[0].name.as_str(), a.subagent_steps[0].detail.as_deref(), a.subagent_steps[0].done, a.subagent_steps[0].failed), ("Read", Some("src/main.rs"), true, false));
    assert_eq!((a.subagent_steps[1].name.as_str(), a.subagent_steps[1].done), ("Bash", false));
}

#[test]
fn chunks_merge_and_tools_update_in_place() {
    let mut t = Transcript::default();
    t.push_user("oi".into(), vec![]);
    t.apply(&up(json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "Vou "}})));
    t.apply(&up(json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "instalar"}})));
    t.apply(&up(json!({"sessionUpdate": "tool_call", "toolCallId": "1", "title": "Install", "kind": "execute", "status": "in_progress", "rawInput": {"command": "bun add pdf-lib"}})));
    t.apply(&up(json!({"sessionUpdate": "tool_call_update", "toolCallId": "1", "status": "completed", "content": [{"type": "content", "content": {"type": "text", "text": "installed pdf-lib@1.17.1"}}]})));
    t.apply(&up(json!({"sessionUpdate": "tool_call_update", "toolCallId": "nope", "status": "completed"})));
    assert_eq!(t.items.len(), 3);
    assert_eq!(t.last_agent_text(), Some("Vou instalar"));
    let tool = t.tools().next().unwrap();
    assert_eq!((tool.status, tool.command.as_deref(), tool.output.as_str()), (ToolStatus::Done, Some("bun add pdf-lib"), "installed pdf-lib@1.17.1"));
    assert_eq!(tool.server, None);
    // An MCP call keeps its server through updates that do not repeat it.
    t.apply(&up(json!({"sessionUpdate": "tool_call", "toolCallId": "2", "title": "backboard: list tasks", "kind": "other", "status": "in_progress", "_meta": {"moe": {"server": "backboard"}}})));
    t.apply(&up(json!({"sessionUpdate": "tool_call_update", "toolCallId": "2", "status": "completed"})));
    assert_eq!(t.tools().nth(1).unwrap().server.as_deref(), Some("backboard"));
    // Moe's own tools keep their name and raw input for the card view.
    t.apply(&up(json!({"sessionUpdate": "tool_call", "toolCallId": "3", "title": "moe: integrate", "kind": "other", "status": "in_progress", "rawInput": {"card": 33}, "_meta": {"moe": {"server": "moe", "tool": "integrate"}}})));
    t.apply(&up(json!({"sessionUpdate": "tool_call_update", "toolCallId": "3", "status": "completed"})));
    let moe = t.tools().nth(2).unwrap();
    assert_eq!((moe.name.as_deref(), moe.input.as_ref().map(|i| i["card"].clone())), (Some("integrate"), Some(json!(33))));
    assert_eq!(t.tools().next().unwrap().name, None);
}

#[test]
fn suggestion_arrives_after_a_turn_and_the_next_prompt_clears_it() {
    let mut t = Transcript::default();
    t.apply(&task(&json!({"suggestion": " run the tests "})));
    assert_eq!(t.suggestion.as_deref(), Some("run the tests"));
    t.apply(&task(&json!({"suggestion": ""})));
    assert_eq!(t.suggestion, None);
    t.apply(&task(&json!({"suggestion": "x"})));
    t.push_user("go".into(), vec![]);
    assert_eq!(t.suggestion, None);
}

#[test]
fn plan_is_replaced_within_a_turn_and_usage_adds_up() {
    let mut t = Transcript::default();
    t.push_user("x".into(), vec![]);
    let plan = |s: &str| up(json!({"sessionUpdate": "plan", "entries": [{"content": "a", "priority": "high", "status": s}, {"content": "b", "priority": "low", "status": "pending"}]}));
    t.apply(&plan("pending"));
    t.apply(&plan("completed"));
    assert_eq!(t.items.iter().filter(|i| matches!(i, Item::Plan(_))).count(), 1);
    assert_eq!(t.plan().unwrap()[0].status, StepStatus::Done);
    t.apply(&up(json!({"sessionUpdate": "compaction", "status": "in_progress"})));
    t.apply(&up(json!({"sessionUpdate": "compaction", "status": "completed", "preTokens": 150_000, "postTokens": 32_000})));
    assert_eq!(t.items.iter().filter(|i| matches!(i, Item::Compact { .. })).count(), 1);
    assert!(t.items.contains(&Item::Compact { done: true, from: 150_000, to: Some(32_000), idle: false }));
    t.apply(&up(json!({"sessionUpdate": "session_info_update", "_meta": {"moe": {"cacheTtlSecs": 3600}}})));
    assert_eq!(t.cache_ttl_secs, Some(3600));
    t.apply(&up(json!({"sessionUpdate": "usage_update", "used": 5000, "size": 200_000, "cost": {"amount": 0.42, "currency": "USD"}})));
    let stop = t.end_turn(&json!({"stopReason": "end_turn", "usage": {"inputTokens": 10, "outputTokens": 5}}), 12);
    assert_eq!(stop, "end_turn");
    assert_eq!((t.usage.tokens, t.usage.turns, t.usage.agent_secs, t.usage.ctx_size), (15, 1, 12, 200_000));
    assert_eq!(t.usage.cost, Some((0.42, "USD".into())));
}

#[test]
fn artifacts_version_up() {
    let mut t = Transcript::default();
    let a = t.publish(None, "markdown", "Plano", "v1".into());
    let b = t.publish(Some(&a.id), "", "", "v2".into());
    assert_eq!((b.version, b.kind.as_str(), b.title.as_str()), (2, "markdown", "Plano"));
    assert_eq!(t.artifact(&a.id, Some(1)).unwrap().content, "v1");
    assert_eq!(t.artifact(&a.id, None).unwrap().content, "v2");
    assert_eq!(t.items.len(), 2);
}

#[test]
fn transcripts_survive_a_save() {
    let mut t = Transcript::default();
    t.push_user("oi".into(), vec![Img::new("image/png", vec![9, 8, 7])]);
    t.apply(&up(json!({"sessionUpdate": "tool_call", "toolCallId": "1", "title": "x", "kind": "edit", "status": "completed", "content": [{"type": "diff", "path": "a", "oldText": "1", "newText": "2"}]})));
    t.items.push(Item::Orchestrator { decision: crate::Decision::Continue(crate::Next::Verify), sent: true });
    let back: Transcript = serde_json::from_str(&serde_json::to_string(&t).unwrap()).unwrap();
    assert_eq!(back.items, t.items);
}

#[test]
fn images_decode_and_round_trip() {
    let img = Img::new("image/png", vec![1, 2, 3]);
    let b = img.to_block();
    assert_eq!(block_image(&b), Some(img));
    assert_eq!(Img::from_b64("image/png", "%%%"), None);
    assert_eq!(Img::mime_for(std::path::Path::new("a/B.JPG")), Some("image/jpeg"));
}

#[test]
fn permission_items_keep_options() {
    let mut t = Transcript::default();
    t.push_permission(json!(7), &json!({"toolCall": {"title": "rm -rf build", "rawInput": {"command": ["rm", "-rf", "build"]}}, "options": [{"optionId": "a", "name": "Allow", "kind": "allow_once"}]}));
    let Item::Permission(p) = &t.items[0] else { panic!() };
    assert_eq!((p.command.as_deref(), p.options[0].kind.as_str(), &p.rpc_id), (Some("rm -rf build"), "allow_once", &json!(7)));
    assert_eq!(command_of(&json!({"CommandLine": "echo hi"})).as_deref(), Some("echo hi"));
}

#[test]
fn permission_reads_tool_target_and_session_always() {
    let mut t = Transcript::default();
    t.push_permission(json!(1), &json!({"toolCall": {"title": "x", "rawInput": {"command": "ls"}, "_meta": {"moe": {"tool": "Bash", "sessionAlways": true}}}, "options": []}));
    t.push_permission(json!(2), &json!({"toolCall": {"title": "y", "rawInput": {"command": "ls"}}, "options": []}));
    let (Item::Permission(a), Item::Permission(b)) = (&t.items[0], &t.items[1]) else { panic!() };
    assert_eq!((a.tool.as_deref(), a.target.as_deref(), a.session_always), (Some("Bash"), Some("ls"), true));
    assert_eq!((b.tool.as_deref(), b.session_always), (None, false));
}

fn ask(qs: Value) -> Permission {
    let mut t = Transcript::default();
    t.push_permission(json!(1), &json!({"toolCall": {"title": "AskUserQuestion", "_meta": {"moe": {"questions": qs}}}, "options": []}));
    let Some(Item::Permission(p)) = t.items.pop() else { panic!() };
    p
}

fn two() -> Permission {
    ask(json!([
        {"header": "Base", "question": "Which branch?", "multiSelect": false, "options": [{"label": "develop", "description": "d", "preview": "# dev"}, {"label": "main", "description": "m"}]},
        {"header": "Do", "question": "What?", "multiSelect": true, "options": [{"label": "a", "description": "", "preview": "ignored"}, {"label": "b", "description": ""}]}
    ]))
}

#[test]
fn questions_pick_and_answer() {
    let mut p = two();
    assert_eq!((p.questions.len(), p.questions[1].multi, p.questions[0].options[1].0.as_str()), (2, true, "main"));
    assert_eq!(p.answers(), None);
    p.pick(0, 0);
    p.pick(0, 1);
    p.pick(1, 1);
    p.pick(1, 0);
    p.pick(1, 1);
    p.pick(1, 1);
    let a = p.answers().unwrap();
    // Multi-select labels in option order, joined like the CLI does.
    assert_eq!((a["Which branch?"].as_str(), a["What?"].as_str()), (Some("main"), Some("a, b")));
    p.pick(1, 9);
    assert!(!p.is_picked(1, 9));
}

#[test]
fn questions_navigate_one_page_at_a_time() {
    let mut p = two();
    assert_eq!(p.page, 0);
    // Next waits for an answer.
    assert!(!p.next());
    assert_eq!(p.page, 0);
    p.pick(0, 1);
    assert!(!p.next());
    assert_eq!(p.page, 1);
    assert!(p.is_last());
    // Submit waits for every question.
    assert!(!p.next());
    p.pick(1, 0);
    assert!(p.next());
    p.go(0);
    assert_eq!((p.page, p.cursor), (0, 1));
    p.go(5);
    assert_eq!(p.page, 0);
    // ↑/↓ wrap over the options and "Other"; a single-select picks as it moves.
    p.move_cursor(true);
    assert_eq!((p.cursor, p.picked[0].clone()), (2, vec![2]));
    p.move_cursor(true);
    assert_eq!((p.cursor, p.picked[0].clone()), (0, vec![0]));
    p.move_cursor(false);
    assert_eq!(p.cursor, 2);
    // A multi-select only moves the highlight.
    p.go(1);
    p.move_cursor(true);
    assert_eq!((p.cursor, p.picked[1].clone()), (1, vec![0]));
}

#[test]
fn questions_other_has_its_own_text_per_question() {
    let mut p = two();
    p.pick(0, 2);
    p.set_other(0, "  feature  ");
    p.pick(1, 2);
    p.pick(1, 1);
    let a = p.answers().unwrap();
    assert_eq!((a["Which branch?"].as_str(), a["What?"].as_str()), (Some("feature"), Some("b, Something else")));
    p.set_other(1, "c");
    assert_eq!(p.answers().unwrap()["What?"], "b, c");
    assert_eq!((p.other_of(0), p.other_of(7)), ("  feature  ", ""));
}

#[test]
fn questions_skip_answers_no_preference() {
    let mut p = two();
    p.pick(0, 0);
    assert!(!p.skip());
    assert_eq!((p.page, p.picked[0].clone(), p.skipped[0]), (1, vec![], true));
    // Last page: skipping goes back to the first unanswered question, then sends.
    p.go(0);
    p.go(1);
    assert!(p.skip());
    let a = p.answers().unwrap();
    assert_eq!((a["Which branch?"].as_str(), a["What?"].as_str()), (Some(NO_PREFERENCE), Some(NO_PREFERENCE)));
    // Picking again undoes the skip.
    p.pick(0, 1);
    assert_eq!(p.answers().unwrap()["Which branch?"], "main");
    let mut p = two();
    p.go(1);
    assert!(!p.skip());
    assert_eq!(p.page, 0);
}

#[test]
fn questions_preview_only_on_single_select() {
    let mut p = two();
    assert_eq!(p.preview(0), None);
    p.pick(0, 0);
    assert_eq!(p.preview(0), Some("# dev"));
    p.pick(0, 1);
    assert_eq!(p.preview(0), None);
    p.pick(1, 0);
    assert_eq!(p.preview(1), None);
    // Saved transcripts from before previews still load.
    let old = json!({"header": "h", "question": "q", "multi": false, "options": [["a", ""]]});
    assert_eq!(serde_json::from_value::<Question>(old).unwrap().previews, [] as [std::string::String; 0]);
}

#[test]
fn empty_thoughts_are_ignored_and_errors_deduplicate_preceding_agent_text() {
    let mut t = Transcript::default();
    t.apply(&json!({"update": {"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": ""}}}));
    assert!(t.items.is_empty(), "empty thought chunk must not push an empty Thought item");
    t.apply(&json!({"update": {"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": "Checking files..."}}}));
    assert_eq!(t.items, vec![Item::Thought { text: "Checking files...".into() }]);

    let msg = "You've hit your 5-hour limit · resets 9pm";
    t.apply(&json!({"update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": msg}}}));
    t.apply(&json!({"update": {"sessionUpdate": "error", "message": msg}}));
    assert_eq!(t.items.len(), 2);
    assert_eq!(t.items[1], Item::Error { text: msg.into() });
    // Repeated identical error is ignored.
    t.apply(&json!({"update": {"sessionUpdate": "error", "message": msg}}));
    assert_eq!(t.items.len(), 2);
}

#[test]
fn diff_stats_count_lines_missing_from_the_other_side() {
    let d = Diff { path: "a".into(), old: Some("a\nb\nc\nc".into()), new: "b\nc\nd\nd".into() };
    assert_eq!(d.stats(), (1, 2));
    assert_eq!(Diff { path: "a".into(), old: None, new: "x\ny".into() }.stats(), (0, 2));
}
