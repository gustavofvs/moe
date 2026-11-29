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
