# Moe — English

composer-placeholder = Describe a task or ask a question
pick-folder = Choose the project folder
attach = Attach images (⇧⌘A)
connect-hint = If the agent needs a login, run it once in a terminal (claude, codex or agy) and try again.
lang-tip = Language (⇧⌘L)
untitled = New session
new-session = New session
sessions = Sessions
hero-title = What are we making today?
sug-build = Fix the build and show it passing
sug-review = Review my uncommitted changes
sug-audit = Audit this repo for bugs and dead code
sug-feature = Plan and build the next feature
connecting = Starting { $name }…
working = Working… { $secs }
worked-for = Worked for { $secs }
steps = { $done }/{ $total } steps
tool-failed = Failed
tool-input = Input
tool-expand = Expand
tool-output = Output
tool-no-output = No output
tool-waiting = Waiting for the result
# An MCP tool row, as Claude says it; label is "server: tool".
mcp-used = Used { $label }
mcp-using = Using { $label }
mcp-use-failed = Failed to use { $label }
plan = Plan
ask-next = Next
ask-submit = Submit
ask-skip = Skip
ask-other = Other
ask-other-placeholder = Type your own answer here
ask-of = { $position } of { $count }
ask-prev-q = Show previous question
ask-next-q = Show next question
ask-skipped = Skipped
ask-dismiss = Dismiss question
band-more = More options
u-send = Send
queue-send = Steer the current turn · ⌘↵ to queue
queue-count = { $n ->
    [one] One message pending
   *[other] { $n } messages pending
    }
queue-steering = Waiting for the next step
queue-deferred = Waiting for the turn to finish
queue-images = { $n ->
    [one] [Image]
   *[other] [{ $n } images]
    }
queue-actions = Pending message actions
queue-edit = Edit in composer
queue-now = Send now
queue-remove = Remove from queue
queue-expand = Expand pending messages
queue-collapse = Collapse pending messages
queue-change-failed = Couldn’t change that message. It may already be on its way.
queue-take-back-failed = Couldn’t take back the message. Press Stop or Esc again to interrupt the turn.
chat-latest = Jump to latest
ask-unanswered = Question { $n } is unanswered
ask-choose = Choose an option or skip this question
permission = Permission
orch-send = Send
orch-done = Orchestrator: verified, done.
orch-fix = Orchestrator: fix now — { $what }
orch-verify = Orchestrator: files changed without a check — verifying before calling it done.
orch-next = Orchestrator: next step ({ $done }/{ $total }) — { $step }
orch-resume = Orchestrator: cut off mid-work — resuming.
orch-loop = Orchestrator: stopped — "{ $what }" failed { $n } times. Needs you.
orch-limit = Orchestrator: round limit reached. Send the suggestion to keep going.
orch-cancelled = Orchestrator: you stopped this turn.
orch-refused = Orchestrator: the agent refused. Rephrase or switch agents.
lvl-off = No orchestrator
lvl-lite = Suggests the next move; you send it
lvl-full = Sends follow-ups by itself (up to 6 rounds)
lvl-ultra = Up to 20 rounds and approves "allow once" prompts
st-tokens = tokens
st-turns = { $n ->
    [one] 1 turn
   *[other] { $n } turns
}
st-context = context
m-new = New Session
m-open-folder = Open Folder…
m-attach = Attach Images…
m-stop = Stop
m-copy-last = Copy Last Answer
m-quit = Quit Moe
m-hide = Hide Moe
m-hide-others = Hide Others
m-show-all = Show All
m-file = File
m-edit = Edit
m-view = View
m-undo = Undo
m-redo = Redo
m-cut = Cut
m-copy = Copy
m-paste = Paste
m-select-all = Select All
m-lang = Switch Language
m-focus = Focus Composer
projects = Projects
add-project = Add project folder
lvl-name-off = Orchestrator off
lvl-name-lite = Suggests
lvl-name-full = Auto
lvl-name-ultra = Ultra
settings = Settings
overview = Overview
env = Environment
this-computer = This computer
review = Review
subagents = Subagents · { $n }
subagents-more = More · { $n }
subagents-less = Less
subagent-steps = Steps · { $n }
agents-more = More · { $n } { $n ->
    [one] agent
   *[other] agents
}
agents-less = Fewer agents
thinking = Thinking…
hero-sub-in = In { $name }. Pick the agent and model below and describe the result; the orchestrator handles the follow-ups.
wt-hidden = Hiding { $n } discovered worktrees
wt-showing = { $n } discovered worktrees
pick-agent = Agent
pick-model = Model
pick-effort = Effort
boot = Starting…
boot-plugin = Loading plugin { $name }…
set-general = General
set-about = About
set-language = Language
set-orchestrator = Orchestrator
set-thinking = Show thinking expanded
set-thinking-hint = Thinking always streams open; this keeps it open after the turn too.
set-notifications = Notifications
set-notifications-hint = A macOS notification and a Dock badge when a turn ends, a card needs you or an agent asks something, unless you are looking at it.
set-plugins = Plugins
set-plugins-hint = Sandboxed WebAssembly plugins. Each one can only do what its permissions allow. Toggling one reloads plugins.
set-builtin = built-in
set-plugin-error = Failed to load
set-permissions = permissions:
set-open-plugins = Open plugins folder
set-new-plugin = New plugin: npx moe-plugin new <name> (plugins/sdk)
set-agents = Agents
set-agents-hint = Claude Code and Codex run through Moe's own ACP adapters; Antigravity speaks ACP itself.
m-settings = Settings…
thought = Thought
sidebar = Sidebar
context-title = Context
worked-steps = Worked for { $secs } · { $n ->
    [one] 1 step
   *[other] { $n } steps
}
effort-low = Low
effort-medium = Medium
effort-high = High
effort-xhigh = Extra high
effort-max = Max
effort-minimal = Minimal
effort-none = None
set-thinking-display = Thinking from Claude Code
set-thinking-display-hint = How much of Claude's thinking it sends. Applies to new sessions.
thinking-summarized = Summarized
thinking-highlights = Highlights
thinking-omitted = Hidden
steps-n = { $n ->
    [one] 1 step
   *[other] { $n } steps
}
m-open-in = Open in
m-rename = Rename
m-fork = Fork
m-share = Copy as Markdown
m-keep-awake = Keep computer awake
m-keep-awake-hint = While Moe is open
m-archive = Archive
m-delete = Delete
view-normal = Normal
view-thinking = Thinking
view-verbose = Detailed
finder = Finder
terminal = Terminal
connectors = Connectors
connectors-n = { $n } servers
changes = Changes
files-n = { $n } files
commit-changes = Commit changes
archived = Archived
archived-n = Archived · { $n }
art-markdown = Document
art-chart = Chart
art-svg = Diagram
art-diff = Diff
art-code = Code
art-html = HTML
art-mermaid = Mermaid
art-bad-chart = This chart's JSON could not be read.
art-open-browser = Open in browser
act-copy-content = Copy
artifacts-n = Artifacts · { $n }
sum-ran = { $n ->
    [one] ran a command
   *[other] ran { $n } commands
}
sum-read = { $n ->
    [one] read a file
   *[other] read { $n } files
}
sum-edited = { $n ->
    [one] edited a file
   *[other] edited { $n } files
}
sum-searched = searched code
sum-fetched = { $n ->
    [one] fetched a page
   *[other] fetched { $n } pages
}
sum-agents = { $n ->
    [one] ran a subagent
   *[other] ran { $n } subagents
}
sum-used = { $n ->
    [one] used { $name }
   *[other] used { $name } { $n } times
}
sum-other = { $n ->
    [one] used a tool
   *[other] used { $n } tools
}
sum-more = { $n ->
    [one] and { $n } more action
   *[other] and { $n } more actions
}
sum-failed = { $meta } ({ $n } failed)
perm-default = Manual
perm-acceptEdits = Accept edits
perm-plan = Plan
perm-auto = Auto
perm-bypassPermissions = Bypass permissions
ago = { $t } ago
u-fork = Fork from here
u-retry = Retry
u-edit = Edit
u-copy = Copy
verb-read = Read
verb-read-live = Reading
verb-read-failed = Failed to read
verb-edited = Edited
verb-edited-live = Editing
verb-edited-failed = Failed to edit
verb-ran = Ran
verb-ran-live = Running
verb-ran-failed = Failed to run
verb-agent = Ran subagent
verb-agent-live = Running subagent
verb-agent-failed = Failed to run subagent
m-go = Go
m-back = Back
m-forward = Forward
m-window = Window
m-minimize = Minimize
m-zoom = Zoom
m-help = Help
m-logs = Open Logs
m-plugins-dir = Open Plugins Folder
compacting = Compacting session…
compacting-idle = Compacting while idle…
compacted = Compacted session
compacted-from = Compacted session · from { $tokens } tokens
compacted-saved = Compacted session · saved { $tokens } tokens
compacted-idle = Compacted while idle
compacted-idle-from = Compacted while idle · from { $tokens } tokens
compacted-idle-saved = Compacted while idle · saved { $tokens } tokens
idle-compact-label = Idle compaction
idle-compact-in = in { $t }
idle-compact-soon = shortly
idle-compact-running = compacting…
idle-compact-at = at ≥ { $tokens }
idle-compact-near-limit = paused (limit)
idle-compact-done = done
idle-compact-off = off
mode = Mode
perm-auto-d = Claude handles permission decisions
perm-default-d = Always ask before making changes
perm-acceptEdits-d = Automatically accept all file edits
perm-plan-d = Create a plan before making changes
perm-bypassPermissions-d = Accepts all permissions
thinking-verbs = Thinking|Noodling|Razzmatazzing|Cogitating|Pondering|Contemplating|Brewing|Cooking|Flibbertigibbeting|Percolating|Mulling|Ruminating|Simmering|Marinating|Tinkering|Puttering|Doodling|Moseying|Schlepping|Finagling|Discombobulating|Bamboozling|Hornswoggling|Lollygagging|Dillydallying|Kerfuffling|Wrangling|Conjuring|Concocting|Whittling|Spelunking|Moonwalking|Boondoggling|Gallivanting|Hullaballooing|Skedaddling|Zigzagging|Jitterbugging|Shimmying|Bebopping|Kneading|Fermenting|Distilling|Alchemizing|Transmuting|Tessellating|Untangling|Unfurling|Crystallizing|Synthesizing|Scheming|Plotting|Hatching|Cerebrating|Deliberating|Woolgathering|Daydreaming|Philosophizing|Gesticulating|Befuddling|Frolicking|Canoodling|Hobnobbing|Shenaniganing|Tomfoolering|Whatchamacalliting
m-unarchive = Unarchive
board = Board
board-title = Board · { $name }
board-wip = { $n }/{ $max } working{ $waiting ->
        [0] {""}
       *[other] {" · "}{ $waiting } waiting on you
    }
board-add = New demand (start with ! if urgent)
orch-start = Start orchestrator
orch-open = Open orchestrator
orch-session = Orchestrator · { $name }
lane-inbox = Inbox
lane-building = Building
lane-validating = Validating
lane-needs_you = Needs you
lane-ready = Ready to merge
lane-done = Done
badge-review = Review
badge-integrating = Integrating
badge-failed = Back to building
card-urgent = Urgent
card-waits-for = Waits for { $deps }
card-attempt = attempt { $n }
card-move = Move to
card-click-open = Click to open
m-board = Project Board
m-restart = Restart Moe
sys-orchestrator = Orchestrator instructions
sys-worker = Card brief
board-ask = Ask the orchestrator (start with ! if urgent)
board-empty = Nothing on the board yet
board-empty-hint = Talk to the orchestrator (Orchestrator, right under the project). It decides the cards, splits the work and puts workers on it in their own worktrees; whatever needs you shows up in "Needs you".
orch-off = Orchestrator off
orch-off-hint = starts by itself when you ask for something
orch-starting = Starting the orchestrator…
orch-working = Orchestrator working
orch-idle = Orchestrator waiting
orch-error = Orchestrator error
lane-empty-inbox = The orchestrator puts here what it decides to do.
lane-empty-building = Working workers show up here.
lane-empty-validating = Moe runs the project's tests here.
lane-empty-needs_you = Nothing waiting on you.
lane-empty-ready = Ready to merge, one at a time.
lane-empty-done = Merged and verified.
worker-starting = starting
worker-working = working
worker-working-for = working for { $m } min
worker-idle = stopped
proj-branch = Switch branch
proj-remove = Remove from list
branch-switched = Now on { $branch }
orchestrator = Orchestrator
orch-wip = Workers at once
orch-stop = Stop orchestrator
proj-edit = Edit project
proj-edit-menu = Edit project…
proj-name = Name
proj-icon = Icon
proj-icon-pick = Choose icon…
proj-icon-auto = Use the detected one
proj-save = Save
proj-cancel = Cancel
cmd-clear = Start over: clears the conversation and stops the agent
orch-empty-sub = Tell it what you want in this project. It triages (urgent first), records decisions as ADRs, creates the cards and puts workers on them in their own worktrees.
orch-sug-state = Show me the state of the project
orch-sug-fix = Is something broken? Check and fix it
orch-sug-plan = Let's plan the next feature
orch-sug-review = Review what is pending on the board
orch-base = Base branch
tip-detail = Detailed view (shows every step)
connectors-attention = { $n } to reconnect
mcp-needs-auth = needs login
mcp-failed = failed
mcp-disabled = off
mcp-pending = starting
show-more = Show more
show-less = Show less
ctx-used = { $pct }% used
ctx-after-turn = The breakdown shows up after the first turn.
ctx-messages = Messages
ctx-mcp-tools = MCP tools
ctx-system-tools = System tools
ctx-skills = Skills
ctx-system-prompt = System prompt
ctx-mcp-server-instructions = MCP server instructions
ctx-memory-files = Memory files
ctx-custom-agents = Custom agents
ctx-autocompact-buffer = Autocompact buffer
ctx-free-space = Free space
ctx-mcp-tools--deferred = MCP tools (deferred)
ctx-system-tools--deferred = System tools (deferred)
panel-terminal = Terminal
panel-browser = Browser
panel-side = Side chat
side-empty = A conversation next to the main one: ask about it, explore, without touching what the main one is doing.
side-placeholder = Ask something without interrupting the main conversation
panel-tasks = Background tasks
panel-pick = Panes
session-menu = Session options
panel-artifact = Artifacts
panel-plugin = Plugin
panel-plugins-section = Plugins
panel-plugin-empty = No plugin views available.
panel-plugin-loading = Loading plugin…
panel-plugin-updating = Updating…
panel-dock-split = Split side-by-side
panel-dock-tabs = Tabs
search-sidebar-ph = Search conversations…
search-chat-ph = Find in conversation…
search-no-results = No matching conversations
u-rewind = Rewind to here
rewind-title = Rewind to this message
rewind-body-files = Restoring files saves a safety backup ref first (refs/moe/checkpoints/) and never touches ignored build files or your branch history.
rewind-body-chat = No file checkpoint was recorded for this message. You can still rewind the conversation to this point.
rewind-both = Rewind chat & files
rewind-chat-only = Chat only
rewind-cancel = Cancel
panel-add = Add panel
panel-close = Close panel
panel-show = Show panels
panel-hide = Hide panels
art-switch = Switch artifact
art-versions = Artifact versions
panes = Panes
activity-panel = Activity panel
changes-none = No changes since the last commit.
changes-comment = Add a comment on this line
changes-comment-placeholder = Comment for the agent
changes-comment-save = Save
changes-comment-cancel = Cancel
changes-comment-remove = Remove
changes-send-review = Send review ({ $n })
tasks-none = No background tasks
tasks-running = Running
tasks-finished = Finished
tasks-failed = Failed
tasks-stopped = Stopped
tasks-no-output-yet = No output yet
tasks-no-output = No output captured.
term-exited = [the shell ended: press any key for a new one]
orch-agent = Main agent
orch-agent-next = Applies the next time the orchestrator starts
orch-restart = Restart orchestrator now
orch-workers = Workers
orch-workers-auto = Same as orchestrator
role-worker = Worker
role-reviewer = Reviewer
set-default-engine = Default chat engine
set-default-engine-hint = Engine used for new conversations.
set-role-engines = Roles & models
set-role-engines-hint = Default engine and model for each role (can be overridden per project on the board).
set-cli-status = Installed CLIs
set-cli-found = Installed
set-cli-missing = Not found
set-account-none = Not signed in
set-account-add = Add account
set-account-signin = Sign in
set-account-remove = Remove
set-account-default = Default
model-default = Orchestrator's choice
ctx-window = Context window
ctx-send-hint = Send a message to see context usage.
limits-title = Usage limits
limits-5h = 5-hour session
limits-7d = Weekly (7d)
limits-7d-opus = Weekly · Opus
limits-7d-sonnet = Weekly · Sonnet
limits-resets-in = resets in { $t }
err-rate-limit = Usage limit reached
err-connection = Connection error
err-generic = Something went wrong
sel-count = { $n ->
    [one] 1 selected
   *[other] { $n } selected
    }
sel-clear = Clear selection
set-copy-cmd = Copy command
set-perm-ui = UI
set-perm-board = Board
set-perm-copy = Clipboard
set-perm-read = Read
set-perm-mcp = MCP
set-perm-open = Open
set-perm-exec = Exec

toast-more = +{ $n } more
# Moe's own tools as cards in the conversation
mc-board_add = Card {$n} created
mc-board_add-live = Creating card…
mc-board_move = {$n} moved
mc-board_move-live = Moving {$n}…
mc-board_decide = Decision on {$n}
mc-board_decide-live = Logging decision on {$n}…
mc-board_list = Board read
mc-board_list-live = Reading the board…
mc-spawn_worker = Worker started on {$what}
mc-spawn_worker-live = Starting worker on {$what}…
mc-integrate = Integrated {$n}
mc-integrate-live = Integrating {$n}…
mc-send_message = Message sent to {$n} {$what}
mc-send_message-live = Sending message to {$n}…
mc-adr = ADR written
mc-adr-live = Writing ADR…
mc-set_base_branch = Base branch set to {$what}
mc-set_base_branch-live = Setting base branch…
mc-start_session = Session started
mc-start_session-live = Starting session…
mc-stop_session = Session {$n} stopped
mc-stop_session-live = Stopping session {$n}…
mc-get_session = Checked session {$n}
mc-get_session-live = Checking session {$n}…
mc-wrap_up = Turn wrapped up
mc-wrap_up-live = Wrapping up…
mc-update_plan = Plan updated · {$done}/{$total}
mc-update_plan-live = Updating plan…
mc-name-board_add = add card
mc-name-board_move = move card
mc-name-board_decide = log decision
mc-name-board_list = read board
mc-name-spawn_worker = start worker
mc-name-integrate = integrate
mc-name-send_message = send message
mc-name-adr = write ADR
mc-name-set_base_branch = set base branch
mc-name-start_session = start session
mc-name-stop_session = stop session
mc-name-get_session = check session
mc-name-wrap_up = wrap up
mc-name-update_plan = update plan
mc-failed = Could not {$what}
mc-moved = {$n} moved
mc-how-sent = {""}
mc-how-steered = (steering)
mc-how-queued = (queued)
mc-how-interrupted = (interrupting)


tray-header = { $n ->
    [one] 1 session running
   *[other] { $n } sessions running
} · { $w }/{ $l } workers
tray-idle = No sessions running
tray-needs = Needs you: #{ $id } { $title }
tray-session-needs = Waiting for you: { $title }
tray-open = Open Moe
tray-quit-all = Quit Moe and all agents…
tray-confirm-title = Quit Moe and stop all agents?
tray-confirm-body = { $n ->
    [one] 1 running turn or worker will be interrupted.
   *[other] { $n } running turns or workers will be interrupted.
} Their cards stay where they are; the leases will expire.
tray-confirm-quit = Quit and stop agents
tray-confirm-cancel = Cancel

tray-detached = { $n ->
    [one] 1 agent running in the background
   *[other] { $n } agents running in the background
}
tray-quit-app = Quit Moe only (agents keep running)

suggest-example = Explain this project's architecture

set-rules = Rules
set-rules-file = File
set-rules-hint = CLAUDE.md and AGENTS.md, as plain text: global (~/.claude, ~/.codex) and per project.
set-rules-global = Global
set-rules-exists = · exists
set-rules-new = · does not exist yet (created on save)
set-rules-save = Save
set-rules-discard = Discard
set-rules-reload = Reload
set-rules-overwrite = Overwrite
set-rules-conflict = This file changed on disk since you opened it.

perm-by-rule-allow = Allowed by rule { $rule }
perm-by-rule-deny = Denied by rule { $rule }
perm-always-project = Always in this project
perm-never = Never
set-permissions-page = Permissions
set-permissions-hint = Rules that answer an agent's permission request without asking: allow or deny a tool, optionally for a pattern (Bash(git status*), Edit(src/**)). A project rule beats a global one; deny beats allow.
set-permissions-global = Global
set-permissions-empty = No rules yet. Use "Always in this project" or "Never" on a permission request.
set-permissions-allow = Allow
set-permissions-deny = Deny
set-permissions-tool = Tool
set-permissions-pattern = Pattern (optional)
set-permissions-save = Save
set-permissions-cancel = Cancel
set-permissions-edit = Edit
set-permissions-remove = Remove
perm-session-always = Allowed for this session

m-migrate = Migrate to…
m-migrate-orch = Orchestrator only
m-migrate-workers = Active workers
m-migrate-all = All project sessions
migrated-divider = Migrated from { $from } to { $to }
migrate-quota-title = { $agent } quota reached
migrate-quota-body = Move { $n ->
    [one] 1 session
   *[other] { $n } sessions
} to { $to } without losing context?
migrate-quota-btn = Migrate to { $to }

img-dialog-title = Image
img-open = Open
img-download = Download

changes-commit-placeholder = Commit message…
changes-commit = Commit
changes-commit-suggest = Suggest
changes-push = Push
changes-open-pr = Open PR
changes-open-mr = Open MR
changes-stage-all = Stage all
changes-unstage-all = Unstage all
changes-stage-needed = Stage at least one file first.
changes-msg-needed = Enter a commit message first.
changes-base-warn = You are on base branch { $branch }. Click Commit again to confirm.
changes-copy-diff = Copy
changes-select-text = Select text
changes-comment-mode = Comment mode
changes-committed = Committed.
changes-pushed = Pushed.
changes-pr-opened = Opened PR/MR in browser.

enhance-tip = Enhance prompt with project context
enhance-cancel = Cancel prompt enhancement
enhance-undo = Restore original draft
enhance-failed = Could not enhance prompt
enhance-clarify-title = Quick alignment
enhance-other-placeholder = Type your preference...
enhance-next = Next
enhance-generate = Generate Prompt

set-enhance = Prompt Enhancer
set-enhance-model-group = Engine & model
set-enhance-model-hint = Choose a fast, low-cost AI for prompt enhancement, or leave on Auto to pick the fastest available CLI.
set-enhance-engine = AI engine
set-enhance-engine-auto = Auto (fastest available)
set-enhance-engine-missing = not installed
set-enhance-active-auto = Currently auto-selected: { $target }
set-enhance-model = Model
set-enhance-model-auto = Auto (fast model)
set-enhance-instructions-group = Instructions
set-enhance-instructions-hint = The predefined base instructions are always active. Add your own instructions below to customize tone, stack preferences, or output details.
set-enhance-default-title = Predefined instructions
set-enhance-default-badge = Always active
set-enhance-default-body = Two-stage Senior Architect mode: triages vague drafts with up to 3–4 quick clickable alignment questions, then streams an execution-ready prompt in the same language, preserving @file mentions and project context with plain text only (zero Markdown).
set-enhance-custom-title = Your custom instructions
set-enhance-custom-placeholder = Optional: e.g. Always suggest React + Tailwind, prioritize accessibility, keep prompts under 15 lines…
set-enhance-save = Save
set-enhance-clear = Clear custom
set-enhance-saved = Saved
