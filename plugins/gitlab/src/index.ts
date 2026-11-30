// GitLab in Moe: open merge requests and recent pipelines of the focused session's repo,
// in a sidebar panel (headline pipeline + MR count) and a side-dock pane. Read-only;
// everything goes through the glab CLI in the session's folder, a click opens it in the browser.
import { app, definePlugin, exec, i18n, log, ui, type ExecOutput, type Session, type ViewBlock } from "@moe/plugin-sdk";
import { ago, branchOf, errorText, headline, parseMrs, parsePipelines, statusColor, type Mr, type Pipeline } from "./logic.ts";

// shortcut: Apple Silicon Homebrew path only; add /usr/local/bin/glab to plugin.json for Intel Macs.
const GLAB = "/opt/homebrew/bin/glab";
const VIEW_ID = "gitlab";

let cwd: string | undefined;
let branch: string | undefined;
let mrs: Mr[] = [];
let pipes: Pipeline[] = [];
let error: string | undefined;

/** Runs glab in the session's folder; a failure becomes `error`. */
function glab(args: string[]): string | undefined {
  let r: ExecOutput;
  try {
    r = exec.run(GLAB, args, cwd);
  } catch (e) {
    log.warn(e instanceof Error ? e.message : String(e));
    error = i18n.t("err-glab");
    return undefined;
  }
  if (r.code !== 0) {
    error = errorText(r.stdout, r.stderr) || `glab ${args[0]}: ${r.code}`;
    return undefined;
  }
  return r.stdout;
}

function refresh() {
  error = undefined;
  if (cwd) {
    try {
      const m = glab(["mr", "list", "-F", "json"]);
      const p = m === undefined ? undefined : glab(["ci", "list", "-F", "json", "-P", "8"]);
      mrs = m === undefined ? [] : parseMrs(m);
      pipes = p === undefined ? [] : parsePipelines(p);
    } catch (e) {
      log.error(`glab json: ${e instanceof Error ? e.message : String(e)}`);
      error = "glab: unexpected output";
    }
  }
  render();
}

function render() {
  const now = Date.now();
  const head = headline(pipes, branch);
  ui.panel("status", {
    title: "GitLab",
    action: "open-view",
    items: error
      ? [{ text: error, color: "amber" }]
      : [
          ...(head ? [{ text: `${head.status} · ${head.ref}`, color: statusColor(head.status), action: `open:${head.url}` }] : []),
          { text: i18n.t("panel-mrs", { n: mrs.length }), color: mrs.length ? "accent" : "muted" },
        ],
  });

  const empty = (title: string, body?: string): ViewBlock => ({
    tag: "empty",
    val: { icon: "warning-circle", title, body, actions: [{ label: i18n.t("retry"), action: "refresh", style: "primary", icon: "arrow-clockwise" }] },
  });
  ui.view(VIEW_ID, {
    title: "GitLab",
    subtitle: cwd,
    icon: "git-merge",
    badge: head && !error ? { text: head.status, color: statusColor(head.status) } : undefined,
    headerActions: [{ label: i18n.t("refresh"), action: "refresh", icon: "arrow-clockwise", style: "ghost" }],
    sections: !cwd
      ? [{ blocks: [{ tag: "text", val: i18n.t("no-session") }] }]
      : error
        ? [{ blocks: [empty(i18n.t("err-title"), error)] }]
        : [
            {
              title: i18n.t("mrs"),
              meta: String(mrs.length),
              blocks: [
                mrs.length
                  ? {
                      tag: "rows",
                      val: mrs.map((m) => ({
                        title: `!${m.iid} ${m.title}`,
                        subtitle: `${m.branch} → ${m.target} · @${m.author}`,
                        meta: ago(m.updated, now),
                        badge: m.draft ? { text: i18n.t("draft"), color: "muted" as const } : undefined,
                        dot: m.branch === branch ? ("accent" as const) : undefined,
                        action: `open:${m.url}`,
                      })),
                    }
                  : { tag: "text", val: i18n.t("no-mrs") },
              ],
            },
            {
              title: i18n.t("pipelines"),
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
                  : { tag: "text", val: i18n.t("no-pipelines") },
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
