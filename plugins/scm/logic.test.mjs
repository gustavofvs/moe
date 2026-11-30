// Run: node logic.test.mjs (from plugins/scm). Shapes follow `gh pr/run list --json` and `glab mr/ci list -F json`.
import assert from "node:assert/strict";
import { test } from "node:test";
import { ago, branchOf, commands, detectProvider, errorText, headline, ciToast, parseMrs, parsePipelines, statusColor } from "./src/logic.ts";

test("detects the provider from git remote -v", () => {
  assert.equal(detectProvider("origin\thttps://github.com/ry-diffusion/backboard.git (fetch)\n"), "github");
  assert.equal(detectProvider("origin\tgit@gitlab.example.com:team/app.git (fetch)\n"), "gitlab");
  assert.equal(detectProvider("up\tgit@github.com:a/b.git (fetch)\norigin\tssh://git@gitlab.com/a/b.git (fetch)\n"), "gitlab");
  assert.equal(detectProvider("fork\tgit@github.com:a/b.git (fetch)\n"), "github");
  assert.equal(detectProvider("origin\thttps://bitbucket.org/a/b.git (fetch)\n"), undefined);
  assert.equal(detectProvider(""), undefined);
  assert.equal(commands("github").mrs[0], "pr");
  assert.equal(commands("gitlab").runs[0], "ci");
});

test("parses GitLab MRs and pipelines", () => {
  const [m] = parseMrs("gitlab", JSON.stringify([{ iid: 9, title: "feat", source_branch: "feat/x", target_branch: "develop", author: { username: "zesmoi" }, draft: true, web_url: "https://g/9", updated_at: "2026-11-14T09:45:49.5-03:00" }]));
  assert.deepEqual([m.iid, m.branch, m.target, m.author, m.draft], [9, "feat/x", "develop", "zesmoi", true]);
  assert.ok(m.updated > 0);
  const pipes = parsePipelines("gitlab", JSON.stringify([
    { id: 3, status: "running", ref: "main", sha: "6dce01c75cf4", web_url: "u3", updated_at: "2026-11-21T13:49:04-03:00" },
    { id: 2, status: "failed", ref: "feat", sha: "58153f5c7243", web_url: "u2", updated_at: "2026-11-21T12:00:00-03:00" },
  ]));
  assert.equal(pipes[0].sha, "6dce01c7");
  assert.equal(headline(pipes, "feat").id, 2);
  assert.equal(headline(pipes, "other").id, 3);
  assert.equal(headline([], "x"), undefined);
});

test("parses GitHub PRs and runs into the same shapes", () => {
  const [m] = parseMrs("github", JSON.stringify([{ number: 4, title: "fix", headRefName: "fix/y", baseRefName: "main", author: { login: "ry" }, isDraft: false, url: "https://github.com/a/b/pull/4", updatedAt: "2026-11-20T10:00:00Z" }]));
  assert.deepEqual([m.iid, m.branch, m.target, m.author, m.draft, m.url], [4, "fix/y", "main", "ry", false, "https://github.com/a/b/pull/4"]);
  const runs = parsePipelines("github", JSON.stringify([
    { databaseId: 11, status: "completed", conclusion: "failure", headBranch: "main", headSha: "abcdef0123", url: "r11", updatedAt: "2026-11-20T10:00:00Z" },
    { databaseId: 12, status: "in_progress", conclusion: "", headBranch: "fix/y", headSha: "1234567890", url: "r12", updatedAt: "2026-11-20T10:00:00Z" },
    { databaseId: 13, status: "queued", conclusion: "", headBranch: "x", headSha: "", url: "", updatedAt: "" },
    { databaseId: 14, status: "completed", conclusion: "cancelled", headBranch: "x", headSha: "", url: "", updatedAt: "" },
  ]));
  assert.deepEqual(runs.map((r) => r.status), ["failed", "running", "pending", "canceled"]);
  assert.equal(runs[0].sha, "abcdef01");
  assert.equal(runs[2].updated, 0);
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

test("CI toast: running → outcome, quiet for runs that were already finished", () => {
  const run = (status, id = 1) => ({ id, status, ref: "b", sha: "", url: "", updated: 0 });
  assert.deepEqual(ciToast(run("pending"), undefined), { state: "running", id: 1 });
  assert.deepEqual(ciToast(run("success"), { state: "running", id: 1 }), { state: "success", id: 1 });
  assert.deepEqual(ciToast(run("failed"), { state: "running", id: 1 }), { state: "failed", id: 1 });
  assert.equal(ciToast(run("failed"), undefined), undefined);
  assert.equal(ciToast(run("success", 2), { state: "running", id: 1 }), undefined);
  assert.equal(ciToast(run("canceled"), { state: "running", id: 1 }), undefined);
  assert.equal(ciToast(undefined, undefined), undefined);
  // A failed refresh must not dismiss the toast or forget the run, so the red result still shows later.
  const running = { state: "running", id: 1 };
  assert.deepEqual(ciToast(undefined, running, true), running);
  assert.deepEqual(ciToast(run("failed"), ciToast(undefined, running, true)), { state: "failed", id: 1 });
});
