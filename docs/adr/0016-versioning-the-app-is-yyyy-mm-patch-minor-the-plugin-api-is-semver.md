# Versioning: the app is YYYY.MM.PATCH.MINOR, the plugin API is semver

Status: accepted
Date: 2026-11-30
Card: #75

## Context

Moe had `0.1.0` in Cargo.toml and nothing else: no way to tell which build a bug report came from, and no promise to plugin authors about what stays compatible. The app ships on a calendar; the plugin contract (the WIT package, the SDK) is a library API that third parties compile against, and those two want different schemes.

## Decision

App version: `YYYY.MM.PATCH.MINOR`, e.g. `2026.11.0.0`. YYYY.MM is the release's year and month (the month has no leading zero: `2027.1.0.0`, because Cargo's semver rejects `01`), PATCH counts releases within that month from 0, MINOR counts small fixes on top of one release. The first release of a new month is always `YYYY.MM.0.0`.

Where it lives. The `VERSION` file at the repo root holds the full four-part string and is the only place the fourth number exists. Cargo takes three parts, so `[workspace.package] version` is the first three (`2026.11.0`) and every crate inherits it; a test keeps the two in agreement. `moe_core::version` exposes both. The full version shows in `Moe --version` (with the git commit), the startup log line, Settings → General → About (with the commit), and Info.plist (`CFBundleShortVersionString` = the three-part, `CFBundleVersion` = the full one).

Releasing. `scripts/release.sh patch|minor` computes the next version (new month → `YYYY.MM.0.0`; same month: `patch` is PATCH+1 with MINOR reset, `minor` is MINOR+1), updates VERSION, Cargo.toml and Cargo.lock, commits `release vX` and tags `vX`. It never pushes; it prints the command.

Plugin API: ordinary semver, independent of the app version. It is the version of the WIT package `moe:plugin@X.Y.Z` (`wit/moe-plugin.wit`), and `@moe/plugin-sdk` follows it. A breaking change to the WIT (removing or changing a function, record field, enum case, or the meaning of one) is a MAJOR bump; an additive one (a new function, interface, optional capability) is a MINOR bump; a fix with no interface change is a PATCH. A plugin declares the API it was written for in plugin.json as `"api": "^0.1"`. The host (`HOST_API` in moe-plugins, kept equal to the WIT package by a test) refuses a plugin whose MAJOR differs from the host's or whose MINOR is higher than the host's, and sets the plugin's `Manifest.error` (Settings shows it) instead of loading it. A missing `api` is treated as the host's current MAJOR and logs a warning. While the API is 0.x we still follow the rule above (the MAJOR is what breaks), so a 0.x host serves any plugin written for an earlier 0.x minor; a breaking change before 1.0 therefore needs the MAJOR bump too, or must be avoided.

Other surfaces. The `_moe/*` ACP extensions and the sessions MCP tools that third parties may build on follow the same semver rule (removal or meaning change = MAJOR, addition = MINOR). Nothing is built for them now: no negotiation, no declared versions.

## Consequences

Every build can be named and traced to a commit. Plugin authors get a stated compatibility rule and a clear error on a mismatch instead of a trap at call time. The plugin API version and the app version move independently, so the app can ship monthly without touching plugins. The fourth number is not Cargo-visible, so `cargo` and crates see only YYYY.MM.PATCH; a MINOR release has the same Cargo version as its PATCH release, and only VERSION, the tag and the bundle's `CFBundleVersion` tell them apart.
