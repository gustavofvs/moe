# Time-travel checkpoints and conversation rewind

Status: accepted
Date: 2026-11-30
Card: #67

## Context

When an agent takes a wrong turn across several edits, users want to roll back both the conversation and the files in the worktree to an earlier user message — without corrupting git history, touching their active branch, or losing uncommitted work irreversibly.

## Decision

### 1. Hidden Git checkpoint refs
On each user message (item index `n` in session `<key>`), Moe captures a snapshot of the session's working tree in the background using an isolated temporary `GIT_INDEX_FILE`:

1. Verify `cwd` is inside a git worktree.
2. Stage the working tree (respecting `.gitignore`) into a temporary index file (`GIT_INDEX_FILE=<tmp> git add -A`).
3. Write a tree object (`git write-tree`) and create an unattached commit (`git commit-tree <tree> [-p HEAD]`).
4. Store it under the hidden ref `refs/moe/checkpoints/<key>/<n>`.
5. Delete the temporary index file.

Neither `HEAD`, the active branch, nor `.git/index` is ever modified during capture.

### 2. Safe, reversible rewind
Clicking **Rewind** on a user message opens a confirmation dialog offering:
- **Rewind conversation & files** (when a checkpoint ref exists for that message)
- **Rewind conversation only**
- **Cancel**

When restoring files:
1. Moe first captures a safety backup ref `refs/moe/checkpoints/<key>/pre-rewind-<timestamp>` of the current working tree so nothing is ever lost irreversibly.
2. Files present in the target checkpoint are restored (`git checkout <target> -- .`).
3. Non-ignored files added after the checkpoint (`git diff --name-only --diff-filter=A <target> <backup>`) are removed; ignored build directories (`target/`, `node_modules/`) are never touched.
4. The active agent holder is stopped, `t.resume` is cleared so the agent starts cleanly from the rewound point, the transcript is truncated before `idx`, and the original message text is placed in the composer ready to edit or re-send.

## Consequences

Every user turn becomes a safe restore point with zero impact on git branches, staging area, or ignored build artifacts, and every rewind itself is backed up under `refs/moe/checkpoints/` for recovery.
