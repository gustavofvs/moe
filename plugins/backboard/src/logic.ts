// Pure rules of the Backboard sync (no host calls), so they can be tested with plain node.

/** Backboard status for each Moe kanban lane. */
export const STATUS: Record<string, string> = { inbox: "inbox", building: "now", validating: "now", needs_you: "waiting", ready: "now", done: "done" };

/** Optional ~/Library/Application Support/Moe/backboard.json: Backboard boards and the projects each one accepts. */
export interface Config {
  /** Board for projects no entry lists. */
  defaultBoard?: string;
  /** Board name → project names it accepts, e.g. { "work": ["Api", "Web"] }. */
  boards?: Record<string, string[]>;
}

export const DEFAULT_BOARD = "personal";

/** The board and Backboard project name for a Moe project: a listed project keeps the listed spelling. */
export function route(project: string, cfg: Config | undefined): { board: string; label: string; listed: boolean } {
  for (const [board, names] of Object.entries(cfg?.boards ?? {})) {
    const hit = names.find((n) => n.toLowerCase() === project.toLowerCase());
    if (hit) return { board, label: hit, listed: true };
  }
  return { board: cfg?.defaultBoard ?? DEFAULT_BOARD, label: project.charAt(0).toUpperCase() + project.slice(1), listed: false };
}

/** Backboard's convention: a short title, at most 70 characters. */
export const fitTitle = (t: string): string => {
  const s = t.trim().replace(/\s+/g, " ");
  return s.length <= 70 ? s : `${s.slice(0, 69).trimEnd()}…`;
};

export const sameProject = (a: string | undefined, b: string): boolean => (a ?? "").toLowerCase() === b.toLowerCase();

/** "backboard:42" → 42. */
export const taskId = (externalId: string | null | undefined): number | undefined => {
  const m = /^backboard:(\d+)$/.exec(externalId ?? "");
  return m ? Number(m[1]) : undefined;
};

/** The id in add_task's reply ("added task 42 ..."). */
export const addedId = (out: string): number | undefined => {
  const m = /^added task (\d+)/.exec(out);
  return m ? Number(m[1]) : undefined;
};

/** "<repo>:moe/card-N": the branch of a Moe worker (Session.branch, a task's branch). */
export const isWorkerBranch = (branch: string | null | undefined): boolean => /:moe\/card-\d+$/.test(branch ?? "");

// Combining marks by range: the plugin's JS engine has no \p{M} regex escapes (the build fails).
const normTitle = (t: string): string => fitTitle(t).normalize("NFD").replace(/[\u0300-\u036f]/g, "").toLowerCase();

export interface BackboardTask {
  id: number;
  title: string;
  project?: string;
  urgent?: boolean;
  note?: string;
  source?: string;
  branch?: string | null;
  session?: string | null;
}

/** A Backboard task becomes a card only when it is new work: not linked to a card, not made by a
 * Moe worker for its own card (ADR 0007), and not the title of a card still open in that project. */
export function importable(t: BackboardTask, project: string, cards: { title: string; lane: string; externalId?: string | null }[], workerSessions: Set<string>): boolean {
  if (!sameProject(t.project, project) || cards.some((c) => c.externalId === `backboard:${t.id}`)) return false;
  if (isWorkerBranch(t.branch) || (!!t.session && workerSessions.has(t.session))) return false;
  const title = normTitle(t.title);
  return !cards.some((c) => c.lane !== "done" && normTitle(c.title) === title);
}
