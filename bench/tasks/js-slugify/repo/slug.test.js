import { test } from "node:test";
import assert from "node:assert/strict";
import { slugify } from "./slug.js";

test("basics", () => {
  assert.equal(slugify("Hello World"), "hello-world");
  assert.equal(slugify("  Olá, Mundo!  "), "ola-mundo");
});
