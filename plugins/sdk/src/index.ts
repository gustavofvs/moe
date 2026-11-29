/**
 * @moe/plugin-sdk — write Moe plugins in TypeScript.
 *
 * A plugin is a sandboxed WebAssembly component (wit/moe-plugin.wit). This SDK wraps the
 * raw WIT imports in small namespaces (`ui`, `fs`, `mcp`, `exec`, `app`, `board`, `log`), turns their
 * `result<_, string>` errors into `MoeError`, and routes events to named handlers.
 */
import * as rawApp from "moe:plugin/app@0.1.0";
import * as rawBoard from "moe:plugin/board@0.1.0";
import * as rawExec from "moe:plugin/exec@0.1.0";
import * as rawFs from "moe:plugin/fs@0.1.0";
import * as rawLog from "moe:plugin/log@0.1.0";
import * as rawMcp from "moe:plugin/mcp@0.1.0";
import * as rawUi from "moe:plugin/ui@0.1.0";
import type { ActionEvent, CardMoved, Event, Session, TurnEnd, Usage, Decision } from "moe:plugin/types@0.1.0";

export type { ActionEvent, CardMoved, Session, TurnEnd, Usage, Decision };
export type Card = rawBoard.Card;
/** Kanban lanes, in board order. */
export type Lane = "inbox" | "building" | "validating" | "needs_you" | "ready" | "done";
export type NewCard = Partial<Omit<rawBoard.NewCard, "project" | "title" | "lane">> & Pick<rawBoard.NewCard, "project" | "title"> & { lane?: Lane };
export type Band = Partial<rawUi.Band>;
export type Panel = rawUi.Panel;
export type PanelItem = rawUi.Item;
export type Color = rawUi.Color;
export type ExecOutput = rawExec.Output;
export type McpServer = Omit<rawMcp.Server, "env"> & { env?: Record<string, string> };

/** A host call was refused (missing permission) or failed. `message` says which. */
export class MoeError extends Error {
  constructor(call: string, reason: string) {
    super(`${call}: ${reason}`);
    this.name = "MoeError";
  }
}

/** Host calls throw `Error & { payload }` for `result::err`; rethrow them readable. */
function wrap<T>(call: string, f: () => T): T {
  try {
    return f();
  } catch (e) {
    const payload = (e as { payload?: unknown }).payload;
    throw new MoeError(call, typeof payload === "string" ? payload : String(e));
  }
}

/** Logs to Moe's log (~/Library/Logs/Moe/moe.log). */
export const log = {
  debug: (msg: string) => rawLog.write("debug", msg),
  info: (msg: string) => rawLog.write("info", msg),
  warn: (msg: string) => rawLog.write("warn", msg),
  error: (msg: string) => rawLog.write("error", msg),
};

/** The app around the plugin. */
export const app = {
  /** "en" or "pt-BR". */
  lang: (): string => rawApp.lang(),
  /** Picks the string for the UI language. */
  t: (strings: { en: string; "pt-BR"?: string }): string => (rawApp.lang().startsWith("pt") ? (strings["pt-BR"] ?? strings.en) : strings.en),
  home: (): string => rawApp.home(),
  /** Sends a message to a session as its next turn. Needs "send". */
  send: (session: bigint, text: string) => wrap("app.send", () => rawApp.send(session, text)),
  /** Needs "copy". */
  copy: (text: string) => wrap("app.copy", () => rawApp.copy(text)),
  /** Opens a file or app. Needs "open:<prefix>". */
  open: (path: string) => wrap("app.open", () => rawApp.open(path)),
};

/** Drawing in Moe. Needs "ui". */
export const ui = {
  /** Shows or replaces a band above the composer; omitted lists default to empty. */
  band(id: string, band: Band) {
    wrap("ui.band", () => rawUi.setBand(id, { chips: band.chips ?? [], buttons: band.buttons ?? [], metrics: band.metrics ?? [], notice: band.notice }));
  },
  clearBand: (id: string) => wrap("ui.band", () => rawUi.setBand(id, undefined)),
  /** Shows or replaces a sidebar section. */
  panel: (id: string, panel: Panel) => wrap("ui.panel", () => rawUi.setPanel(id, panel)),
  clearPanel: (id: string) => wrap("ui.panel", () => rawUi.setPanel(id, undefined)),
};

/** Read-only files. Needs "read:<prefix>"; "~/" is expanded by the host. */
export const fs = {
  readText: (path: string): string | undefined => wrap("fs.readText", () => rawFs.readText(path)),
  readJson<T = unknown>(path: string): T | undefined {
    const text = fs.readText(path);
    return text === undefined ? undefined : (JSON.parse(text) as T);
  },
  exists: (path: string): boolean => wrap("fs.exists", () => rawFs.exists(path)),
  /** First path that exists, ignoring ones the plugin may not read. */
  firstExisting(paths: string[]): string | undefined {
    return paths.find((p) => {
      try {
        return rawFs.exists(p);
      } catch {
        return false;
      }
    });
  },
};

/** MCP servers. Needs "mcp:<command prefix>". */
export const mcp = {
  /** Gives every new agent session this stdio MCP server. */
  register(server: McpServer) {
    wrap("mcp.register", () => rawMcp.register({ ...server, env: Object.entries(server.env ?? {}) }));
  },
  /** Calls one tool on a stdio MCP server and returns its text. */
  call(command: string, args: string[], tool: string, input: Record<string, unknown> = {}): string {
    return wrap(`mcp.call ${tool}`, () => rawMcp.call(command, args, tool, JSON.stringify(input)));
  },
};

/** Runs a program, no shell. Needs "exec:<command prefix>" (an exact path, "~/" expanded). */
export const exec = {
  /** Runs `command` with `args` as argv in `cwd` (default: home); killed after 120 s, 1 MB per stream. Throws only when it could not run. */
  run: (command: string, args: string[] = [], cwd?: string): ExecOutput => wrap(`exec.run ${command}`, () => rawExec.run(command, args, cwd)),
};

/** Moe's kanban. Needs "board". */
export const board = {
  /** Cards of a project, or of every project; urgent first, then oldest. */
  list: (project?: string): Card[] => wrap("board.list", () => rawBoard.listCards(project)),
  /** Creates a card, or updates the title, spec, urgent and note of the one with the same `externalId` (never its lane). Returns the card id. */
  upsert: (card: NewCard): bigint => wrap("board.upsert", () => rawBoard.upsert({ spec: "", urgent: false, ...card })),
  /** Gives a card without an external id one, e.g. "backboard:42". */
  link: (id: bigint, externalId: string) => wrap("board.link", () => rawBoard.link(id, externalId)),
  /** Moves a card to a lane, optionally setting its note. */
  move: (id: bigint, lane: Lane, note?: string): Card => wrap("board.move", () => rawBoard.moveTo(id, lane, note)),
};

/** Event handlers; implement the ones you need. Errors are caught and logged. */
export interface Plugin {
  load?(): void;
  /** Every `every` seconds from plugin.json. */
  tick?(secondsSinceStart: bigint): void;
  sessionStart?(session: Session): void;
  turnEnd?(turn: TurnEnd): void;
  /** The user switched to this session. */
  focus?(session: Session): void;
  /** A click on a chip, button, panel or item this plugin drew. */
  action?(event: ActionEvent): void;
  /** A card changed lane. Needs "board". */
  cardMoved?(event: CardMoved): void;
}

/** Turns handlers into the component's `handler` export. */
export function definePlugin(p: Plugin): { onEvent(event: Event): void } {
  return {
    onEvent(event: Event) {
      try {
        switch (event.tag) {
          case "load":
            return p.load?.();
          case "tick":
            return p.tick?.(event.val);
          case "session-start":
            return p.sessionStart?.(event.val);
          case "turn-end":
            return p.turnEnd?.(event.val);
          case "focus":
            return p.focus?.(event.val);
          case "action":
            return p.action?.(event.val);
          case "card-moved":
            return p.cardMoved?.(event.val);
        }
      } catch (e) {
        log.error(`${event.tag}: ${e instanceof Error ? e.message : String(e)}`);
      }
    },
  };
}
