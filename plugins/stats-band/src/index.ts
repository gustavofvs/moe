// Example of plugin UI: a band with the open session's numbers, the way Claude Code
// plugins draw status bands.
import { app, definePlugin, ui, type Session } from "@moe/plugin-sdk";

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
      { label: "cost", value: u.costUsd === undefined ? "—" : `$${u.costUsd.toFixed(2)}` },
      { label: "tokens", value: tokens(u.tokens), sub: `${u.turns} turns` },
      { label: "agent time", value: `${Math.floor(secs / 60)}m${String(secs % 60).padStart(2, "0")}s` },
      { label: "context", value: `${Math.round(u.context * 100)}%` },
    ],
    buttons: [{ label: "Copy", action: "copy" }],
  });
}

export default definePlugin({
  focus: draw,
  turnEnd: ({ session }) => draw(session),
  action({ action }) {
    if (action === "copy" && last?.lastMessage) app.copy(last.lastMessage);
  },
});
