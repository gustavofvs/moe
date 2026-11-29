// Pure rules of the Backboard sync (no host calls), so they can be tested with plain node.

/** Backboard status for each Moe kanban lane. */
export const STATUS: Record<string, string> = { inbox: "inbox", building: "now", validating: "now", needs_you: "waiting", ready: "now", done: "done" };

/** The product names Backboard's acme board accepts as project. */
const ACME = ["Pack", "Hub", "Portal", "Chat", "Data", "Input", "Mono", "Knot", "Uno", "Universo", "Sorte", "Disparador", "Infra", "Email"];

/** Backboard's convention: a short title, at most 70 characters. */
export const fitTitle = (t: string): string => {
  const s = t.trim().replace(/\s+/g, " ");
  return s.length <= 70 ? s : `${s.slice(0, 69).trimEnd()}…`;
};

/** Backboard's project name: the product on acme, the repo/app name (capitalised) on personal work. */
export const projectLabel = (project: string, acme: boolean): string =>
  (acme && ACME.find((p) => p.toLowerCase() === project.toLowerCase())) || project.charAt(0).toUpperCase() + project.slice(1);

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
