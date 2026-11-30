// Pure parsing of git/gh/glab output; no host calls, so logic.test.mjs runs it in node.
export type Color = "accent" | "red" | "amber" | "green" | "muted";
export type Provider = "github" | "gitlab";
/** A pull/merge request, the same for both providers. */
export type Mr = { iid: number; title: string; branch: string; target: string; author: string; draft: boolean; url: string; updated: number };
/** A CI run (GitHub Actions run / GitLab pipeline); `status` uses GitLab's words. */
export type Pipeline = { id: number; status: string; ref: string; sha: string; url: string; updated: number };

const time = (s: unknown): number => (typeof s === "string" ? Date.parse(s) || 0 : 0);

/** Provider from `git remote -v`: origin, else the first remote.
 * shortcut: goes by the host name containing github/gitlab; a self-hosted forge under another name shows as unknown. */
export const detectProvider = (remotes: string): Provider | undefined => {
  const lines = remotes.split("\n").filter((l) => l.trim());
  const url = (lines.find((l) => l.startsWith("origin\t")) ?? lines[0])?.split(/\s+/)[1] ?? "";
  const host = url.replace(/^[a-z+]+:\/\//, "").replace(/^[^@/]*@/, "").split(/[:/]/)[0].toLowerCase();
  return host.includes("github") ? "github" : host.includes("gitlab") ? "gitlab" : undefined;
};

/** argv for listing open PRs/MRs and recent CI runs. */
export const commands = (p: Provider): { mrs: string[]; runs: string[] } =>
  p === "github"
    ? {
        mrs: ["pr", "list", "--state", "open", "--json", "number,title,headRefName,baseRefName,author,isDraft,url,updatedAt"],
        runs: ["run", "list", "-L", "8", "--json", "databaseId,status,conclusion,headBranch,headSha,url,updatedAt"],
      }
    : { mrs: ["mr", "list", "-F", "json"], runs: ["ci", "list", "-F", "json", "-P", "8"] };

export const parseMrs = (p: Provider, json: string): Mr[] =>
  (JSON.parse(json) as any[]).map((m) =>
    p === "github"
      ? { iid: m.number, title: m.title ?? "", branch: m.headRefName ?? "", target: m.baseRefName ?? "", author: m.author?.login ?? "", draft: !!m.isDraft, url: m.url ?? "", updated: time(m.updatedAt) }
      : { iid: m.iid, title: m.title ?? "", branch: m.source_branch ?? "", target: m.target_branch ?? "", author: m.author?.username ?? "", draft: !!m.draft, url: m.web_url ?? "", updated: time(m.updated_at) },
  );

/** GitHub run status/conclusion → GitLab pipeline status. */
const ghStatus = (status: string, conclusion: string): string =>
  status !== "completed"
    ? status === "in_progress"
      ? "running"
      : "pending"
    : ({ success: "success", failure: "failed", timed_out: "failed", startup_failure: "failed", cancelled: "canceled", skipped: "skipped", action_required: "manual" } as Record<string, string>)[conclusion] ?? (conclusion || "unknown");

export const parsePipelines = (p: Provider, json: string): Pipeline[] =>
  (JSON.parse(json) as any[]).map((r) =>
    p === "github"
      ? { id: r.databaseId, status: ghStatus(r.status ?? "", r.conclusion ?? ""), ref: r.headBranch ?? "", sha: (r.headSha ?? "").slice(0, 8), url: r.url ?? "", updated: time(r.updatedAt) }
      : { id: r.id, status: r.status ?? "", ref: r.ref ?? "", sha: (r.sha ?? "").slice(0, 8), url: r.web_url ?? "", updated: time(r.updated_at) },
  );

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

/** The newest run on `branch`, else the newest overall. */
export const headline = (pipes: Pipeline[], branch: string | undefined): Pipeline | undefined => pipes.find((p) => p.ref === branch) ?? pipes[0];

/** The CLI's failure, minus glab's banner padding. */
export const errorText = (stdout: string, stderr: string): string =>
  (stderr || stdout)
    .split("\n")
    .map((l) => l.trim())
    .filter((l) => l && l !== "ERROR")
    .join(" ")
    .slice(0, 200);

/** Toast for the CI run on `branch`: sticky + indeterminate while it runs, then green/red once it ends. `prev` is the
 * status the plugin last saw for that run, so a run that was already finished when the plugin started stays quiet. */
export type CiToast = { state: "running" | "success" | "failed"; id: number };
export const ciToast = (run: Pipeline | undefined, prev: CiToast | undefined, refreshFailed = false): CiToast | undefined => {
  if (refreshFailed) return prev; // no fresh data: keep the toast and the remembered run until a refresh works
  if (!run) return undefined;
  if (["running", "pending", "created", "preparing", "waiting_for_resource", "scheduled"].includes(run.status)) return { state: "running", id: run.id };
  if ((run.status === "success" || run.status === "failed") && prev?.state === "running" && prev.id === run.id) return { state: run.status, id: run.id };
  return undefined;
};
