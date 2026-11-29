import { app, definePlugin, log, ui } from "@moe/plugin-sdk";

export default definePlugin({
  load() {
    log.info("__NAME__ loaded");
  },

  turnEnd({ session, decision }) {
    ui.band("status", {
      metrics: [{ label: app.t({ en: "last turn", "pt-BR": "último turno" }), value: decision, sub: session.title }],
    });
  },
});
