# Official Windows platform support

Status: accepted
Date: 2026-11-30

## Context

Moe previously targeted macOS exclusively (`std::os::unix`, `libc::killpg`, `~/Library/*` paths, `/bin/sh` / `/bin/zsh`, `open`, `caffeinate`, and AppKit/UNUserNotificationCenter bindings). Adding official Windows (x86_64 MSVC) support requires matching those capabilities cleanly while keeping macOS and Linux behavior untouched and keeping `unsafe` Win32 calls strictly encapsulated inside platform modules.

## Decision

Encapsulate OS-specific behavior behind `platform/{unix,windows}.rs` modules in each crate that interacts with the OS, preserving all existing Unix/macOS code paths unchanged:

- **IPC (`moe-acp`, `moe-mcp`)**: Use `uds_windows` (`AF_UNIX` on Windows 10/11) with the existing `.sock` wire format. In `moe hold`, close the `UnixListener` handle before unlinking the socket file so Windows does not reject a subsequent `bind` on the same path, and identify socket files by NTFS volume + file index (`GetFileInformationByHandle` with `FILE_FLAG_OPEN_REPARSE_POINT`).
- **Detached holders and process trees (`moe-acp`, `moe-plugins`, `moe`)**: Spawn `moe hold` with `CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW`. Assign agent, gate, worktree-script, and plugin subprocesses to anonymous Win32 Job Objects configured with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` and call `TerminateJobObject` on kill or timeout so all descendants die atomically.
- **Executable and PATH resolution (`moe-acp`)**: On Windows, resolve `PATHEXT` extensions (`.exe`, `.cmd`, `.bat`, `.com`) in `which()` and include standard developer tool directories (`%USERPROFILE%\.cargo\bin`, `%USERPROFILE%\.bun\bin`, `%APPDATA%\npm`, `%LOCALAPPDATA%\mise\shims`) in `search_path()`.
- **Directories (`moe-db`, `moe-plugins`, `moe`)**: Keep `~/Library/{Application Support,Caches,Logs}/Moe` on macOS; use `%LOCALAPPDATA%\Moe` (`cache/`, `logs/`, `run/`, `plugins/`, `worktrees/`, `moe.db`) on Windows via `dirs`.
- **Worktrees and scripts (`moe`, `scripts/worktree-setup.sh`)**: Link sibling dependencies with `std::os::windows::fs::symlink_dir` and fall back to NTFS directory junctions (`mklink /J`) when unprivileged. Run worktree scripts and gates via `cmd.exe /C` under Job Objects. Gate `scripts/worktree-setup.sh`'s APFS `cp -cRp` clone on `Darwin` so non-APFS environments start clean per ADR 0008 and ADR 0013. Compute ADR dates in pure Rust instead of invoking `date`.
- **Terminal (`moe-term`)**: Use `alacritty_terminal`'s ConPTY backend on Windows, defaulting to `pwsh.exe`, `powershell.exe`, or `%COMSPEC%` (`cmd.exe`) without `-l`.
- **Desktop integration (`moe`)**: Encapsulate `ShellExecuteW` (`open_path` / `open_in_app`), `SetThreadExecutionState` (`KeepAwake`), `GetUserDefaultLocaleName` (`moe-i18n`), and a dedicated Win32 message-loop thread (`Shell_NotifyIconW`, `TrackPopupMenu`, `NIF_INFO` notifications, `MessageBoxW`) inside `platform/windows*.rs`.

## Options considered

- **Named Pipes instead of `AF_UNIX` (`uds_windows`)**: Would require splitting the wire transport and reworking `alive_at` / `sock_keys` discovery. `uds_windows` reuses the exact `.sock` path model and newline-delimited JSON protocol once listener lifetime before unlink is respected.
- **Cross-platform tray/notification crates (`tray-icon`, `notify-rust`)**: Would add new dependencies to `Cargo.lock` and bring separate event-loop assumptions. Direct `windows-sys` helpers (already in `Cargo.lock` via GPUI) keep the dependency graph minimal and mirror the existing `native` AppKit architecture.

## Consequences

Moe builds, lints cleanly with `clippy --workspace --all-targets -- -D warnings`, and runs its test suite on both `macos-latest` and `windows-latest` in CI. Worktree warm-starts via APFS clones remain macOS-only (Windows workers start with clean per-worktree `target/` directories per ADR 0008).
