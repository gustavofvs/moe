// Example of plugin UI: a band with the open session's numbers, localized via Fluent (locales/*.ftl).
import { app, definePlugin, i18n, ui, type Session } from "@moe/plugin-sdk";

let last: Session | undefined;

const tokens = (n: bigint) => {
  const v = Number(n);
  return v >= 1e6 ? `${(v / 1e6).toFixed(1)}M` : v >= 1e3 ? `${(v / 1e3).toFixed(1)}k` : String(v);
};

function draw(s: Session) {
  last = s;
  const u = s.usage;
  const secs = Number(u.agentSecs);
  ui.band("stats", {
    metrics: [
      { label: i18n.t("cost"), value: u.costUsd === undefined ? "—" : `$${u.costUsd.toFixed(2)}` },
      { label: i18n.t("tokens"), value: tokens(u.tokens), sub: i18n.t("turns", { n: u.turns }) },
      { label: i18n.t("agent-time"), value: `${Math.floor(secs / 60)}m${String(secs % 60).padStart(2, "0")}s` },
      { label: i18n.t("context"), value: `${Math.round(u.context * 100)}%` },
    ],
    buttons: [{ label: i18n.t("copy"), action: "copy" }],
  });
}

export default definePlugin({
  focus: draw,
  turnEnd: ({ session }) => draw(session),
  langChanged: () => {
    if (last) draw(last);
  },
  action({ action }) {
    if (action === "copy" && last?.lastMessage) app.copy(last.lastMessage);
  },
});
