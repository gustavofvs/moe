#!/bin/sh
# Warm a new Cargo worker worktree with an APFS copy-on-write clone of the
# main checkout's target/, then drop `.fingerprint` entries of path packages
# so Cargo rebuilds workspace/path crates from this worktree's sources while
# reusing every compiled dependency (ADR 0008, ADR 0013).
set -eu

[ "$(uname -s)" = "Darwin" ] || exit 0
[ -x /bin/cp ] || exit 0
[ -n "${MOE_PROJECT:-}" ] || exit 0
[ -f "Cargo.toml" ] || exit 0
[ -d "$MOE_PROJECT/target" ] || exit 0
[ ! -e "target" ] || exit 0

# Collect workspace + path-dependency package names offline; if metadata fails,
# skip cloning so Cargo never reuses another checkout's path crate.
NAMES="$(python3 - "$PWD" <<'PY'
import json, os, subprocess, sys

roots, todo, names = [], [os.path.realpath(sys.argv[1])], set()
while todo:
    d = todo.pop()
    if any(d == r or d.startswith(r + os.sep) for r in roots):
        continue
    r = subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--no-deps", "--offline"],
        cwd=d,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
    )
    if r.returncode != 0:
        sys.exit(1)
    v = json.loads(r.stdout)
    roots.append(os.path.realpath(v["workspace_root"]))
    for p in v.get("packages", []):
        if p.get("name"):
            names.add(p["name"])
        for dep in p.get("dependencies", []):
            if dep.get("path"):
                todo.append(os.path.realpath(dep["path"]))
print("\n".join(sorted(names)))
PY
)" || exit 0

[ -n "$NAMES" ] || exit 0

if ! /bin/cp -cRp "$MOE_PROJECT/target" "./target"; then
    rm -rf "./target"
    exit 0
fi

# Drop <pkg>-<16hex> in target/<profile>/.fingerprint and target/<triple>/<profile>/.fingerprint.
python3 - "$PWD/target" "$NAMES" <<'PY'
import os, shutil, sys

target, names = sys.argv[1], set(sys.argv[2].splitlines())

def is_unit(entry):
    if "-" not in entry:
        return False
    name, h = entry.rsplit("-", 1)
    return len(h) == 16 and all(c in "0123456789abcdefABCDEF" for c in h) and name in names

fp_dirs = []
for e in os.scandir(target):
    if not e.is_dir(follow_symlinks=False):
        continue
    p1 = os.path.join(e.path, ".fingerprint")
    if os.path.isdir(p1):
        fp_dirs.append(p1)
    for sub in os.scandir(e.path):
        if sub.is_dir(follow_symlinks=False):
            p2 = os.path.join(sub.path, ".fingerprint")
            if os.path.isdir(p2):
                fp_dirs.append(p2)

for fp in fp_dirs:
    for entry in os.scandir(fp):
        if is_unit(entry.name):
            shutil.rmtree(entry.path, ignore_errors=True)

# Drop cloned incremental caches: disposable worktrees build with CARGO_INCREMENTAL=0
# and otherwise rewrite GBs of incremental artifacts.
for e in os.scandir(target):
    if not e.is_dir(follow_symlinks=False):
        continue
    inc1 = os.path.join(e.path, "incremental")
    if os.path.isdir(inc1):
        shutil.rmtree(inc1, ignore_errors=True)
    for sub in os.scandir(e.path):
        if sub.is_dir(follow_symlinks=False):
            inc2 = os.path.join(sub.path, "incremental")
            if os.path.isdir(inc2):
                shutil.rmtree(inc2, ignore_errors=True)
PY
