// Pure parsing of `glab ... -F json` output; no host calls, so logic.test.mjs runs it in node.
export type Color = "accent" | "red" | "amber" | "green" | "muted";
export type Mr = { iid: number; title: string; branch: string; target: string; author: string; draft: boolean; url: string; updated: number };
export type Pipeline = { id: number; status: string; ref: string; sha: string; url: string; updated: number };

const time = (s: unknown): number => (typeof s === "string" ? Date.parse(s) || 0 : 0);

export const parseMrs = (json: string): Mr[] =>
  (JSON.parse(json) as any[]).map((m) => ({
    iid: m.iid,
    title: m.title ?? "",
    branch: m.source_branch ?? "",
    target: m.target_branch ?? "",
    author: m.author?.username ?? "",
    draft: !!m.draft,
    url: m.web_url ?? "",
    updated: time(m.updated_at),
  }));

export const parsePipelines = (json: string): Pipeline[] =>
  (JSON.parse(json) as any[]).map((p) => ({
    id: p.id,
    status: p.status ?? "",
    ref: p.ref ?? "",
    sha: (p.sha ?? "").slice(0, 8),
    url: p.web_url ?? "",
    updated: time(p.updated_at),
  }));

export const statusColor = (s: string): Color =>
  s === "success" ? "green" : s === "failed" ? "red" : ["running", "pending", "created", "preparing", "waiting_for_resource", "scheduled"].includes(s) ? "amber" : "muted";

/** Compact age: "now", "5m", "3h", "2d". */
export const ago = (at: number, now: number): string => {
  const m = Math.floor(Math.max(0, now - at) / 60_000);
  return m < 1 ? "now" : m < 60 ? `${m}m` : m < 1440 ? `${Math.floor(m / 60)}h` : `${Math.floor(m / 1440)}d`;
};

/** Branch from Moe's "repo:branch". */
export const branchOf = (repoBranch: string | undefined): string | undefined => {
  const i = repoBranch?.indexOf(":") ?? -1;
  return i >= 0 ? repoBranch!.slice(i + 1) : undefined;
};

/** The newest pipeline on `branch`, else the newest overall. */
export const headline = (pipes: Pipeline[], branch: string | undefined): Pipeline | undefined => pipes.find((p) => p.ref === branch) ?? pipes[0];

/** glab's failure, minus its banner padding. */
export const errorText = (stdout: string, stderr: string): string =>
  (stderr || stdout)
    .split("\n")
    .map((l) => l.trim())
    .filter((l) => l && l !== "ERROR")
    .join(" ")
    .slice(0, 200);
