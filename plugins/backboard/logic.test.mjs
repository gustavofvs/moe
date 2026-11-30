// Run: node --test plugins/backboard
import assert from "node:assert/strict";
import { test } from "node:test";
import { STATUS, addedId, fitTitle, importable, isWorkerBranch, route, taskId } from "./src/logic.ts";

test("lanes map to Backboard statuses", () => {
  assert.deepEqual(["inbox", "building", "validating", "needs_you", "ready", "done"].map((l) => STATUS[l]), ["inbox", "now", "now", "waiting", "now", "done"]);
});

test("titles fit in 70 characters", () => {
  assert.equal(fitTitle("  Corrigir   login "), "Corrigir login");
  const long = fitTitle("x".repeat(100));
  assert.equal(long.length, 70);
  assert.ok(long.endsWith("…"));
});

test("project names follow the board", () => {
  const cfg = { boards: { work: ["Api", "Web"] }, defaultBoard: "home" };
  assert.deepEqual(route("api", cfg), { board: "work", label: "Api", listed: true });
  assert.deepEqual(route("moe", cfg), { board: "home", label: "Moe", listed: false });
  assert.deepEqual(route("api", undefined), { board: "personal", label: "Api", listed: false });
});

test("external ids round trip", () => {
  assert.equal(taskId("backboard:42"), 42);
  assert.equal(taskId("linear:42"), undefined);
  assert.equal(taskId(null), undefined);
  assert.equal(addedId("added task 7 on pessoal"), 7);
});

test("only new work is imported: no worker tasks, no titles of open cards", () => {
  const cards = [
    { title: "Corrigir login", lane: "building", externalId: "backboard:1" },
    { title: "Exportar relatório", lane: "done", externalId: null },
  ];
  const workers = new Set(["acp-worker"]);
  const task = (over) => ({ id: 9, title: "Nova tela", project: "Moe", ...over });
  assert.ok(importable(task({}), "moe", cards, workers));
  assert.ok(!importable(task({ project: "Pack" }), "moe", cards, workers), "other project");
  assert.ok(!importable(task({ id: 1 }), "moe", cards, workers), "already linked");
  assert.ok(!importable(task({ branch: "card-26:moe/card-26" }), "moe", cards, workers), "worker branch");
  assert.ok(!importable(task({ branch: "/Users/x/git/app.web:moe/card-14" }), "moe", cards, workers), "worker branch with a path");
  assert.ok(!importable(task({ session: "acp-worker" }), "moe", cards, workers), "worker session");
  assert.ok(importable(task({ session: "acp-chat", branch: "moe:main" }), "moe", cards, workers));
  assert.ok(!importable(task({ title: "  corrigir   LOGIN " }), "moe", cards, workers), "same title as an open card");
  assert.ok(importable(task({ title: "Exportar relatório" }), "moe", cards, workers), "a done card does not block");
  assert.ok(isWorkerBranch("moe:moe/card-2") && !isWorkerBranch("moe:moe/card-x") && !isWorkerBranch(null));
});
