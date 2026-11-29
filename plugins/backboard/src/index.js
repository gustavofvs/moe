"use strict";
var __assign = (this && this.__assign) || function () {
    __assign = Object.assign || function(t) {
        for (var s, i = 1, n = arguments.length; i < n; i++) {
            s = arguments[i];
            for (var p in s) if (Object.prototype.hasOwnProperty.call(s, p))
                t[p] = s[p];
        }
        return t;
    };
    return __assign.apply(this, arguments);
};
Object.defineProperty(exports, "__esModule", { value: true });
// Backboard as a Moe plugin. plugin.json grants only Backboard's app, its board file and UI.
var plugin_sdk_1 = require("@moe/plugin-sdk");
var BINS = [
    "/Applications/Backboard.app/Contents/MacOS/Backboard",
    "~/Applications/Backboard.app/Contents/MacOS/Backboard",
    "~/git/personal/backboard/dist/Backboard.app/Contents/MacOS/Backboard",
];
var BOARD = "~/Library/Application Support/Backboard/board.json";
var bin;
/** Moe session id → Backboard task id. */
var tasks = new Map();
var board = function (tool, input) { return plugin_sdk_1.mcp.call(bin, ["mcp"], tool, input); };
function addTask(s) {
    var _a;
    var input = { board: "pessoal", title: s.title, project: s.project, requester: "Pessoal", status: "now" };
    if (s.branch)
        input.branch = s.branch;
    if (s.acpId)
        input.session = s.acpId;
    var out;
    try {
        out = board("add_task", input);
    }
    catch (_b) {
        // The board allows 3 "now" tasks; past that the task waits in the inbox.
        out = board("add_task", __assign(__assign({}, input), { status: "inbox" }));
    }
    var id = (_a = /^added task (\d+)/.exec(out)) === null || _a === void 0 ? void 0 : _a[1];
    return id ? Number(id) : undefined;
}
exports.default = (0, plugin_sdk_1.definePlugin)({
    load: function () {
        bin = plugin_sdk_1.fs.firstExisting(BINS);
        if (!bin)
            return plugin_sdk_1.log.info("Backboard is not installed; staying idle");
        plugin_sdk_1.mcp.register({ name: "backboard", command: bin, args: ["mcp"] });
    },
    sessionStart: function (s) {
        if (!bin)
            return;
        var id = addTask(s);
        if (id !== undefined) {
            tasks.set(s.id, id);
            plugin_sdk_1.log.info("session ".concat(s.id, " \u2192 task ").concat(id));
        }
    },
    turnEnd: function (_a) {
        var session = _a.session, decision = _a.decision, detail = _a.detail;
        var id = tasks.get(session.id);
        if (!bin || id === undefined)
            return;
        if (decision === "done")
            board("update_task", { id: id, status: "done" });
        else if (decision === "loop")
            board("update_task", { id: id, status: "waiting", note: "loop: ".concat(detail !== null && detail !== void 0 ? detail : "") });
    },
    tick: function () {
        var _a;
        var data = plugin_sdk_1.fs.readJson(BOARD);
        if (!data)
            return plugin_sdk_1.ui.clearPanel("now");
        var items = ((_a = data.tasks) !== null && _a !== void 0 ? _a : [])
            .filter(function (t) { return t.status === "now"; })
            .map(function (t) { return ({ text: (t.project ? "".concat(t.project, " \u00B7 ") : "") + t.title, color: t.urgent ? "red" : "accent", action: "open" }); });
        plugin_sdk_1.ui.panel("now", { title: plugin_sdk_1.app.t({ en: "Backboard · now", "pt-BR": "Backboard · agora" }), items: items, action: "open" });
    },
    action: function (_a) {
        var action = _a.action;
        if (action === "open" && bin)
            plugin_sdk_1.app.open(bin.replace(/\/Contents\/MacOS\/Backboard$/, ""));
    },
});
