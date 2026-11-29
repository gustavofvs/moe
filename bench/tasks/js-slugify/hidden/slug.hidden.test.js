import { test } from "node:test";
import assert from "node:assert/strict";
import { slugify } from "./slug.js";

test("edge cases", () => {
  assert.equal(slugify("Ação & Reação --- 2026"), "acao-reacao-2026");
  assert.equal(slugify("---"), "");
  assert.equal(slugify("Ünïcödé"), "unicode");
  assert.equal(slugify("a__b..c"), "a-b-c");
});
