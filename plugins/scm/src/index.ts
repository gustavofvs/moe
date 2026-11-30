// Source control in Moe: open PRs/MRs and recent CI runs of the focused session's repo, in a
// sidebar panel (headline run + open count) and a side-dock pane whose icon is the forge's logo.
// The forge comes from `git remote -v`: GitHub goes through gh, GitLab through glab, run in the
// session's folder. Read-only; a click opens the PR/MR or run in the browser.
import { app, definePlugin, exec, i18n, log, ui, type Session, type ViewBlock } from "@moe/plugin-sdk";
import { ago, branchOf, ciToast, type CiToast, commands, detectProvider, errorText, headline, parseMrs, parsePipelines, statusColor, type Mr, type Pipeline, type Provider } from "./logic.ts";

const GIT = "/usr/bin/git";
// shortcut: Apple Silicon Homebrew paths only; add /usr/local/bin/* to plugin.json for Intel Macs.
const CLI: Record<Provider, { name: string; path: string; title: string; icon: string }> = {
  github: { name: "gh", path: "/opt/homebrew/bin/gh", title: "GitHub", icon: "github-logo" },
  gitlab: { name: "glab", path: "/opt/homebrew/bin/glab", title: "GitLab", icon: "gitlab-logo" },
};
const VIEW_ID = "scm";

let cwd: string | undefined;
let branch: string | undefined;
let provider: Provider | undefined;
let mrs: Mr[] = [];
let pipes: Pipeline[] = [];
let error: string | undefined;
let ci: CiToast | undefined;
let ciRun: Pipeline | undefined;

/** Runs a CLI in the session's folder; a failure sets `error`. */
function run(path: string, args: string[], missing: string): string | undefined {
  try {
    const r = exec.run(path, args, cwd);
    if (r.code === 0) return r.stdout;
    error = errorText(r.stdout, r.stderr) || `${args[0]}: ${r.code}`;
  } catch (e) {
    log.warn(e instanceof Error ? e.message : String(e));
    error = missing;
  }
  return undefined;
}

function refresh() {
  error = undefined;
  mrs = [];
  pipes = [];
  if (cwd) {
    const remotes = run(GIT, ["remote", "-v"], "git not found");
    provider = remotes === undefined ? undefined : detectProvider(remotes);
    if (provider) {
      const cli = CLI[provider];
      const missing = i18n.t("err-cli", { cli: cli.name, path: cli.path });
      const cmd = commands(provider);
      try {
        const m = run(cli.path, cmd.mrs, missing);
        const p = m === undefined ? undefined : run(cli.path, cmd.runs, missing);
        if (m !== undefined) mrs = parseMrs(provider, m);
        if (p !== undefined) pipes = parsePipelines(provider, p);
      } catch (e) {
        log.error(`${cli.name} json: ${e instanceof Error ? e.message : String(e)}`);
        error = `${cli.name}: unexpected output`;
      }
    }
  }
  notifyCi();
  render();
}

/** A sticky "CI running" toast while the focused branch's newest run is going, then its outcome. */
function notifyCi() {
  const run = error ? undefined : headline(pipes, branch);
  const next = ciToast(run, ci?.id === run?.id ? ci : undefined);
  if (!next) {
    if (ci?.state === "running") ui.dismiss("ci");
  } else if (!ci || ci.state !== next.state || ci.id !== next.id) {
    const args = { branch: run?.ref ?? "" };
    const view = [{ label: i18n.t("toast-view"), action: run?.url ? `open:${run.url}` : "open-view" }];
    if (next.state === "running") ui.notify("ci", { title: i18n.t("toast-ci-running", args), body: run?.sha, progress: "indeterminate", sticky: true });
    else if (next.state === "success") ui.notify("ci", { title: i18n.t("toast-ci-success", args), color: "green", buttons: view });
    else ui.notify("ci", { title: i18n.t("toast-ci-failed", args), color: "red", sticky: true, buttons: view });
  }
  ci = next;
}

function render() {
  const now = Date.now();
  const head = headline(pipes, branch);
  const cli = provider && CLI[provider];
  const title = cli?.title ?? "SCM";
  const args = { provider: provider ?? "other" };
  const sigil = provider === "github" ? "#" : "!";

  if (!cwd || !provider) ui.clearPanel("status");
  else
    ui.panel("status", {
      title,
      action: "open-view",
      items: error
        ? [{ text: error, color: "amber" }]
        : [
            ...(head ? [{ text: `${head.status} · ${head.ref}`, color: statusColor(head.status), action: `open:${head.url}` }] : []),
            { text: i18n.t("panel-mrs", { n: mrs.length }), color: mrs.length ? "accent" : "muted" },
          ],
    });

  const text = (val: string): ViewBlock => ({ tag: "text", val });
  ui.view(VIEW_ID, {
    title,
    subtitle: cwd,
    icon: cli?.icon ?? "git-branch",
    badge: head && !error ? { text: head.status, color: statusColor(head.status) } : undefined,
    headerActions: [{ label: i18n.t("refresh"), action: "refresh", icon: "arrow-clockwise", style: "ghost" }],
    sections: !cwd
      ? [{ blocks: [text(i18n.t("no-session"))] }]
      : error
        ? [
            {
              blocks: [
                {
                  tag: "empty",
                  val: {
                    icon: "warning-circle",
                    title: i18n.t("err-title", args),
                    body: error,
                    actions: [{ label: i18n.t("retry"), action: "refresh", style: "primary", icon: "arrow-clockwise" }],
                  },
                },
              ],
            },
          ]
        : !provider
          ? [{ blocks: [text(i18n.t("no-provider"))] }]
          : [
              {
                title: i18n.t("mrs", args),
                meta: String(mrs.length),
                blocks: [
                  mrs.length
                    ? {
                        tag: "rows",
                        val: mrs.map((m) => ({
                          title: `${sigil}${m.iid} ${m.title}`,
                          subtitle: `${m.branch} → ${m.target} · @${m.author}`,
                          meta: ago(m.updated, now),
                          badge: m.draft ? { text: i18n.t("draft"), color: "muted" as const } : undefined,
                          dot: m.branch === branch ? ("accent" as const) : undefined,
                          action: `open:${m.url}`,
                        })),
                      }
                    : text(i18n.t("no-mrs")),
                ],
              },
              {
                title: i18n.t("pipelines", args),
                blocks: [
                  pipes.length
                    ? {
                        tag: "rows",
                        val: pipes.map((p) => ({
                          title: `#${p.id} ${p.ref}`,
                          subtitle: p.sha,
                          meta: ago(p.updated, now),
                          badge: { text: p.status, color: statusColor(p.status) },
                          action: `open:${p.url}`,
                        })),
                      }
                    : text(i18n.t("no-pipelines")),
                ],
              },
            ],
  });
}

function focusOn(s: Session) {
  if (s.cwd === cwd) return;
  cwd = s.cwd;
  branch = branchOf(s.branch);
  refresh();
}

export default definePlugin({
  load: render,
  focus: focusOn,
  sessionStart: (s) => cwd ?? focusOn(s),
  tick: () => cwd && refresh(),
  turnEnd: ({ session }) => {
    if (session.cwd !== cwd) return;
    branch = branchOf(session.branch);
    refresh();
  },
  langChanged: render,
  action({ action }) {
    if (action === "refresh") refresh();
    else if (action === "open-view") ui.openView(VIEW_ID);
    else if (action.startsWith("open:")) app.open(action.slice(5));
  },
});
