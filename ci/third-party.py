#!/usr/bin/env python3
"""Prints the licence notices of every crate loom builds in, from the crates' own sources
(MIT, BSD and Apache-2.0 ask for them to travel with the program). Run in the checkout."""
import json
import pathlib
import subprocess

meta = json.loads(subprocess.run(
    ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", "x86_64-unknown-linux-gnu"],
    check=True, capture_output=True, text=True).stdout)
own = set(meta["workspace_members"])
# Only what is built in: no dev-dependencies.
nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
used, todo = set(), list(own)
while todo:
    crate = todo.pop()
    if crate in used:
        continue
    used.add(crate)
    todo += [d["pkg"] for d in nodes[crate]["deps"] if any(k["kind"] != "dev" for k in d["dep_kinds"])]


def notices(crate):
    """The crate's own licence files, else those of the repository it is a folder of."""
    folder = pathlib.Path(crate["manifest_path"]).parent
    for at in [folder, *folder.parents][:4]:
        found = sorted(f for f in at.iterdir() if f.is_file() and f.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE", "UNLICENSE")))
        if found or (at / ".git").exists() or (at / ".cargo-ok").exists():
            return found
    return []


texts, bare = {}, []
for crate in sorted((p for p in meta["packages"] if p["id"] in used - own), key=lambda p: p["name"]):
    name = f'{crate["name"]} {crate["version"]} ({crate["license"] or "see its file"})'
    files = notices(crate)
    if not files:
        bare.append(name + "".join(f"\n    {a}" for a in crate["authors"]))
    for f in files:
        texts.setdefault(f.read_text(errors="replace").strip(), []).append(name)

print("Licence notices of the crates built into loom.\n")
for text, names in texts.items():
    print("=" * 80, *names, "-" * 80, text, "", sep="\n")
print("=" * 80, "Crates whose source carries no licence file, by their declared licence:", *bare, sep="\n")
