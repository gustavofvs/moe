// Run: node --test plugins/backboard
import assert from "node:assert/strict";
import { test } from "node:test";
import { STATUS, addedId, fitTitle, projectLabel, taskId } from "./src/logic.ts";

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
  assert.equal(projectLabel("pack", true), "Pack");
  assert.equal(projectLabel("moe", false), "Moe");
  assert.equal(projectLabel("pack", false), "Pack");
});

test("external ids round trip", () => {
  assert.equal(taskId("backboard:42"), 42);
  assert.equal(taskId("linear:42"), undefined);
  assert.equal(taskId(null), undefined);
  assert.equal(addedId("added task 7 on pessoal"), 7);
});
