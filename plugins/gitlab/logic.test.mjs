// Run: node logic.test.mjs (from plugins/gitlab). Shapes follow `glab mr list -F json` / `glab ci list -F json`.
import assert from "node:assert/strict";
import { test } from "node:test";
import { ago, branchOf, errorText, headline, parseMrs, parsePipelines, statusColor } from "./src/logic.ts";

test("parses merge requests", () => {
  const [m] = parseMrs(JSON.stringify([{ iid: 9, title: "feat", source_branch: "feat/x", target_branch: "develop", author: { username: "zesmoi" }, draft: true, web_url: "https://g/9", updated_at: "2026-11-14T09:45:49.5-03:00" }]));
  assert.equal(m.iid, 9);
  assert.equal(m.branch, "feat/x");
  assert.equal(m.author, "zesmoi");
  assert.equal(m.draft, true);
  assert.ok(m.updated > 0);
});

test("parses pipelines and picks the branch's newest", () => {
  const pipes = parsePipelines(JSON.stringify([
    { id: 3, status: "running", ref: "main", sha: "6dce01c75cf4", web_url: "u3", updated_at: "2026-11-21T13:49:04-03:00" },
    { id: 2, status: "failed", ref: "feat", sha: "58153f5c7243", web_url: "u2", updated_at: "2026-11-21T12:00:00-03:00" },
  ]));
  assert.equal(pipes[0].sha, "6dce01c7");
  assert.equal(headline(pipes, "feat").id, 2);
  assert.equal(headline(pipes, "other").id, 3);
  assert.equal(headline([], "x"), undefined);
});

test("colors, ages, branch, errors", () => {
  assert.equal(statusColor("success"), "green");
  assert.equal(statusColor("failed"), "red");
  assert.equal(statusColor("running"), "amber");
  assert.equal(statusColor("canceled"), "muted");
  assert.equal(ago(0, 30_000), "now");
  assert.equal(ago(0, 5 * 60_000), "5m");
  assert.equal(ago(0, 3 * 3_600_000), "3h");
  assert.equal(ago(0, 2 * 86_400_000), "2d");
  assert.equal(branchOf("moe:feat/a:b"), "feat/a:b");
  assert.equal(branchOf(undefined), undefined);
  assert.equal(errorText("", "          \n   ERROR  \n          \n  No git remotes found.   \n"), "No git remotes found.");
});
