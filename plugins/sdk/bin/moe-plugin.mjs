#!/usr/bin/env node
// moe-plugin: scaffold, check and build Moe plugins (TypeScript → wasm component).
//   moe-plugin new <name>     create ./<name> from the template
//   moe-plugin build          in a plugin folder: types, bundle, componentize → dist/plugin.wasm
//   moe-plugin install        copy dist/ + plugin.json into ~/Library/Application Support/Moe/plugins/<name>
import { execFileSync } from "node:child_process";
import { cpSync, existsSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const sdk = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const wit = resolve(sdk, "../../wit");
const bin = (name) => join(sdk, "node_modules/.bin", name);
const tool = (name) => (existsSync(bin(name)) ? bin(name) : join(sdk, "../node_modules/.bin", name));
const fail = (msg) => {
  console.error(`moe-plugin: ${msg}`);
  process.exit(1);
};
// Tools print their own errors; we only say which step failed.
const run = (cmd, args, opts = {}) => {
  try {
    execFileSync(tool(cmd), args, { stdio: "inherit", ...opts });
  } catch {
    fail(`${cmd} failed (see above)`);
  }
};

const [cmd, arg] = process.argv.slice(2);

function manifest(dir = ".") {
  const p = join(dir, "plugin.json");
  if (!existsSync(p)) fail("no plugin.json here; run inside a plugin folder");
  const m = JSON.parse(readFileSync(p, "utf8"));
  if (!/^[a-z0-9-]+$/.test(m.name ?? "")) fail("plugin.json name must be lowercase letters, digits and dashes");
  return m;
}

function build() {
  const m = manifest();
  // Fresh WIT types for the SDK, then a type check of this plugin.
  run("jco", ["guest-types", wit, "--world-name", "plugin", "-o", join(sdk, "src/wit"), "-q"]);
  run("tsc", ["-p", "tsconfig.json"]);
  mkdirSync("dist", { recursive: true });
  // Auto-register any locales/*.ftl into the component so standalone .wasm files carry their FTL.
  const ftlInit = [];
  if (existsSync("locales")) {
    const files = readdirSync("locales").filter((f) => f.endsWith(".ftl")).sort();
    for (const f of files) {
      const lang = f.slice(0, -4);
      const src = readFileSync(join("locales", f), "utf8");
      ftlInit.push(`addFtl(${JSON.stringify(lang)}, ${JSON.stringify(src)});`);
    }
    rmSync("dist/locales", { recursive: true, force: true });
    if (files.length > 0) cpSync("locales", "dist/locales", { recursive: true });
  }
  const entry =
    ftlInit.length > 0
      ? [
          'import { addFtl } from "moe:plugin/i18n@0.1.0";',
          'import plugin from "../src/index.ts";',
          "let ftlReady = false;",
          "export const handler = {",
          "  onEvent(event: Parameters<typeof plugin.onEvent>[0]) {",
          "    if (!ftlReady) {",
          "      ftlReady = true;",
          ...ftlInit.map((l) => `      ${l}`),
          "    }",
          "    return plugin.onEvent(event);",
          "  },",
          "};",
          "",
        ].join("\n")
      : 'import plugin from "../src/index.ts";\nexport const handler = plugin;\n';
  // The SDK is bundled in; the WIT imports stay external for componentize.
  writeFileSync("dist/entry.ts", entry);
  run("esbuild", ["dist/entry.ts", "--bundle", "--format=esm", "--platform=neutral", "--external:moe:plugin/*", "--outfile=dist/plugin.js", "--log-level=warning"]);
  // No HTTP or fetch: plugins get network only through declared host calls (none today).
  run("jco", ["componentize", "dist/plugin.js", "--wit", wit, "--world-name", "plugin", "--disable", "http", "--disable", "fetch-event", "--out", "dist/plugin.wasm"], { stdio: ["inherit", "ignore", "inherit"] });
  cpSync("plugin.json", "dist/plugin.json");
  rmSync("dist/entry.ts");
  console.log(`built ${m.name} ${m.version} → dist/plugin.wasm`);
}

function install() {
  const m = manifest();
  if (!existsSync("dist/plugin.wasm")) fail("build first (bun run build)");
  const to = join(homedir(), "Library/Application Support/Moe/plugins", m.name);
  mkdirSync(to, { recursive: true });
  cpSync("dist/plugin.wasm", join(to, "plugin.wasm"));
  cpSync("plugin.json", join(to, "plugin.json"));
  if (existsSync("locales")) {
    rmSync(join(to, "locales"), { recursive: true, force: true });
    cpSync("locales", join(to, "locales"), { recursive: true });
  }
  console.log(`installed ${m.name} → ${to} (restart Moe or toggle it in Settings → Plugins)`);
}

function scaffold(name) {
  if (!/^[a-z0-9-]+$/.test(name ?? "")) fail("usage: moe-plugin new <name> (lowercase, digits, dashes)");
  if (existsSync(name)) fail(`${name} already exists`);
  const tpl = join(sdk, "templates/basic");
  cpSync(tpl, name, { recursive: true });
  for (const f of ["package.json", "plugin.json", "src/index.ts"]) {
    const p = join(name, f);
    writeFileSync(p, readFileSync(p, "utf8").replaceAll("__NAME__", name));
  }
  console.log(`created ${name}/ — edit src/index.ts and plugin.json, then: cd ${name} && bun install && bun run build`);
}

switch (cmd) {
  case "new":
    scaffold(arg);
    break;
  case "build":
    build();
    break;
  case "install":
    install();
    break;
  default:
    console.log("usage: moe-plugin <new <name> | build | install>");
    process.exit(cmd ? 1 : 0);
}
