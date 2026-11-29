// Backboard as a Moe plugin: Moe's kanban cards <-> Backboard tasks. Plain chats never
// create tasks. plugin.json grants the board, Backboard's app and its data file, and the UI.
import { app, board, definePlugin, fs, log, mcp, ui, type Card, type CardMoved, type Session, type TurnEnd } from "@moe/plugin-sdk";
import { STATUS, addedId, fitTitle, importable, isWorkerBranch, projectLabel, taskId, type BackboardTask } from "./logic.ts";

const BINS = [
  "/Applications/Backboard.app/Contents/MacOS/Backboard",
  "~/Applications/Backboard.app/Contents/MacOS/Backboard",
  "~/git/personal/backboard/dist/Backboard.app/Contents/MacOS/Backboard",
];
const BOARD_FILE = "~/Library/Application Support/Backboard/board.json";
const ACME_DIR = "~/git/acme";
/** Seconds between two pulls of the same project: sync runs on session events, not in a loop. */
const PULL_EVERY = 20;
const ACTIVE = ["building", "validating", "needs_you", "ready"];

let bin: string | undefined;
/** Projects of the sessions seen: the only ones whose Backboard tasks become cards. */
const projects = new Set<string>();
const lastPull = new Map<string, number>();
/** Cards a task was already tried for: a failed link must not add a task on every sync. */
const attempted = new Set<bigint>();
let focused: Session | undefined;
/** Agent session ids of Moe workers seen: a task they made for their own card is not new work. */
const workerSessions = new Set<string>();
const seen = (s: Session) => {
  if (s.acpId && isWorkerBranch(s.branch)) workerSessions.add(s.acpId);
};

const call = (tool: string, input: Record<string, unknown>) => mcp.call(bin!, ["mcp"], tool, input);
const isAcme = (project: string) => fs.exists(`${ACME_DIR}/${project}`);
const boardOf = (project: string) => (isAcme(project) ? "acme" : "pessoal");

/** Runs an add/update with status; "now" holds at most 3 per board, so past that the task waits in the inbox. */
function withStatus(status: string, note: string | undefined, f: (status: string, note?: string) => string): string {
  try {
    return f(status, note);
  } catch (e) {
    if (status !== "now") throw e;
    log.warn(`Backboard refused "now" (${e instanceof Error ? e.message : e}); leaving the task in inbox`);
    const full = app.t({ en: "Backboard 'now' is full (3); waiting in inbox", "pt-BR": "'agora' do Backboard está cheio (3); fica no inbox" });
    return f("inbox", note ? `${note} · ${full}` : full);
  }
}

/** Moe card → new Backboard task, then the card remembers its id. */
function createTask(c: Card) {
  if (attempted.has(c.id) || c.lane === "done") return;
  attempted.add(c.id);
  const acme = isAcme(c.project);
  const input: Record<string, unknown> = { board: acme ? "acme" : "pessoal", title: fitTitle(c.title), project: projectLabel(c.project, acme) };
  if (!acme) input.requester = "Pessoal";
  if (c.urgent) input.urgent = true;
  if (c.branch) input.branch = `${c.project}:${c.branch}`;
  const out = withStatus(STATUS[c.lane] ?? "inbox", c.note ?? undefined, (status, note) => call("add_task", { ...input, status, ...(note ? { note } : {}) }));
  const id = addedId(out);
  if (id === undefined) return log.error(`card ${c.id}: could not read the new task id from "${out.slice(0, 80)}"`);
  board.link(c.id, `backboard:${id}`);
  log.info(`card ${c.id} → task ${id}`);
}

/** Backboard task → Moe card in the inbox, for the orchestrator to pick up. */
function pull(project: string, cards: Card[]) {
  const now = Math.floor(Date.now() / 1000);
  if (now - (lastPull.get(project) ?? 0) < PULL_EVERY) return;
  lastPull.set(project, now);
  const b = boardOf(project);
  for (const status of ["inbox", "now"]) {
    const tasks = JSON.parse(call("list_tasks", { board: b, status }) || "[]") as BackboardTask[];
    for (const t of tasks.filter((t) => importable(t, project, cards, workerSessions))) {
      board.upsert({ project, title: t.title, spec: [t.note, t.source].filter(Boolean).join("\n\n"), urgent: !!t.urgent, externalId: `backboard:${t.id}` });
      log.info(`task ${t.id} → card in ${project}`);
    }
  }
}

/** Both directions for one project. */
function sync(project: string) {
  if (!bin) return;
  projects.add(project);
  const cards = board.list(project);
  cards.filter((c) => !c.externalId).forEach(createTask);
  pull(project, cards);
  showLinked();
}

/** The band above the composer: the Backboard task of the card the open session is working. */
function showLinked() {
  const s = focused;
  if (!s) return;
  const linked = board.list(s.project).filter((c) => taskId(c.externalId) !== undefined && ACTIVE.includes(c.lane));
  const mine = linked.find((c) => c.branch && s.branch?.endsWith(`:${c.branch}`)) ?? (linked.length === 1 ? linked[0] : undefined);
  if (!mine) return ui.clearBand("task");
  ui.band("task", { chips: [{ label: `Backboard #${taskId(mine.externalId)} · ${STATUS[mine.lane]} · ${mine.title}`, on: true, action: "open" }] });
}

interface Task {
  title: string;
  status: string;
  project?: string;
  urgent?: boolean;
}

export default definePlugin({
  load() {
    bin = fs.firstExisting(BINS);
    if (!bin) return log.info("Backboard is not installed; staying idle");
    mcp.register({ name: "backboard", command: bin, args: ["mcp"] });
  },

  sessionStart(s: Session) {
    seen(s);
    focused = s;
    sync(s.project);
  },

  focus(s: Session) {
    seen(s);
    focused = s;
    projects.add(s.project);
    if (bin) showLinked();
  },

  turnEnd({ session }: TurnEnd) {
    seen(session);
    focused ??= session;
    sync(session.project);
  },

  /** Moe → Backboard: a moved card updates its task, or gets one. */
  cardMoved(ev: CardMoved) {
    if (!bin) return;
    projects.add(ev.project);
    const id = taskId(ev.externalId);
    if (id === undefined) return sync(ev.project);
    const note = board.list(ev.project).find((c) => c.id === ev.id)?.note ?? undefined;
    withStatus(STATUS[ev.toLane] ?? "inbox", note, (status, n) => call("update_task", { id, status, ...(n ? { note: n } : {}) }));
    log.info(`card ${ev.id}: ${ev.fromLane} → ${ev.toLane}, task ${id} → ${STATUS[ev.toLane]}`);
    showLinked();
  },

  tick() {
    const data = fs.readJson<{ tasks?: Task[] }>(BOARD_FILE);
    if (!data) return ui.clearPanel("now");
    const items = (data.tasks ?? [])
      .filter((t) => t.status === "now")
      .map((t) => ({ text: (t.project ? `${t.project} · ` : "") + t.title, color: t.urgent ? ("red" as const) : ("accent" as const), action: "open" }));
    ui.panel("now", { title: app.t({ en: "Backboard · now", "pt-BR": "Backboard · agora" }), items, action: "open" });
  },

  action({ action }) {
    if (action === "open" && bin) app.open(bin.replace(/\/Contents\/MacOS\/Backboard$/, ""));
  },
});
