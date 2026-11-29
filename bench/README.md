# moe bench

Runs coding tasks against agent setups and compares each result with the previous run of
the same task and setup (stored in Moe's SQLite database).

    moe bench                                   # claude on every task
    moe bench --agents claude,codex,claude+harness --repeat 2
    moe bench --tasks rust-widen-total

A task is a folder with `task.json` ({prompt, check, timeout_secs}), `repo/` (the starting
project) and optionally `hidden/` (tests copied in only after the agent finishes, so they
cannot be gamed). `+harness` prepends the orchestrator's working rules to the prompt.
Agents run in throwaway copies with permission prompts bypassed. Runs cost real tokens.
