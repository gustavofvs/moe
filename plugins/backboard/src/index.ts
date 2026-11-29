// Backboard as a Moe plugin. plugin.json grants only Backboard's app, its board file and UI.
import { app, definePlugin, fs, log, mcp, ui, type Session, type TurnEnd } from "@moe/plugin-sdk";

const BINS = [
  "/Applications/Backboard.app/Contents/MacOS/Backboard",
  "~/Applications/Backboard.app/Contents/MacOS/Backboard",
  "~/git/personal/backboard/dist/Backboard.app/Contents/MacOS/Backboard",
];
const BOARD = "~/Library/Application Support/Backboard/board.json";

let bin: string | undefined;
/** Moe session id → Backboard task id. */
const tasks = new Map<bigint, number>();

const board = (tool: string, input: Record<string, unknown>) => mcp.call(bin!, ["mcp"], tool, input);

function addTask(s: Session): number | undefined {
  const input: Record<string, unknown> = { board: "pessoal", title: s.title, project: s.project, requester: "Pessoal", status: "now" };
  if (s.branch) input.branch = s.branch;
  if (s.acpId) input.session = s.acpId;
  let out: string;
  try {
    out = board("add_task", input);
  } catch {
    // The board allows 3 "now" tasks; past that the task waits in the inbox.
    out = board("add_task", { ...input, status: "inbox" });
  }
  const id = /^added task (\d+)/.exec(out)?.[1];
  return id ? Number(id) : undefined;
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

  sessionStart(s) {
    if (!bin) return;
    const id = addTask(s);
    if (id !== undefined) {
      tasks.set(s.id, id);
      log.info(`session ${s.id} → task ${id}`);
    }
  },

  turnEnd({ session, decision, detail }: TurnEnd) {
    const id = tasks.get(session.id);
    if (!bin || id === undefined) return;
    if (decision === "done") board("update_task", { id, status: "done" });
    else if (decision === "loop") board("update_task", { id, status: "waiting", note: `loop: ${detail ?? ""}` });
  },

  tick() {
    const data = fs.readJson<{ tasks?: Task[] }>(BOARD);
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
