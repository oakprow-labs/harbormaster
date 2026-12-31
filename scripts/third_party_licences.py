#!/usr/bin/env python3
"""Writes the licence texts of every crate that is linked into the release programs.

Fails if a crate has no licence text, or a licence that deny.toml does not allow. A crate
that ships no text of its own gets the one stored under scripts/licences/ (see index.json).
"""

import argparse
import json
import pathlib
import re
import subprocess
import sys
import tomllib

SCRIPTS = pathlib.Path(__file__).resolve().parent
LICENCE_FILE = re.compile(r"(licen[cs]e|copying|unlicense)", re.IGNORECASE)
NOTICE_FILE = re.compile(r"(notice|copyright)", re.IGNORECASE)
LICENCE_FOLDERS = ("licenses", "licences")
SOURCE_SUFFIXES = (".rs", ".c", ".h", ".py", ".sh", ".toml", ".json", ".js", ".yml", ".yaml")


class Refused(Exception):
    pass


def allowed(expression, allow):
    """Whether an SPDX expression can be met with the licences in `allow`."""
    tokens = re.findall(r"\(|\)|[^\s()]+", expression.replace("/", " OR "))

    def peek():
        return tokens[0] if tokens else None

    def take():
        if not tokens:
            raise Refused(f"cannot read the licence expression {expression!r}")
        return tokens.pop(0)

    def either():
        result = both()
        while peek() == "OR":
            take()
            result = both() or result
        return result

    def both():
        result = one()
        while peek() == "AND":
            take()
            result = one() and result
        return result

    def one():
        token = take()
        if token == "(":
            result = either()
            if take() != ")":
                raise Refused(f"cannot read the licence expression {expression!r}")
            return result
        if token in (")", "AND", "OR", "WITH"):
            raise Refused(f"cannot read the licence expression {expression!r}")
        if peek() == "WITH":
            token = f"{token} {take()} {take()}"
        return token in allow

    result = either()
    if tokens:
        raise Refused(f"cannot read the licence expression {expression!r}")
    return result


def read_policy(deny_toml):
    licences = tomllib.loads(deny_toml)["licenses"]
    exceptions = {}
    for entry in licences.get("exceptions", []):
        exceptions.setdefault(entry["crate"], set()).update(entry["allow"])
    return set(licences["allow"]), exceptions


def linked(metadata, programs):
    """The packages that end up in the programs: no dev, build or proc-macro dependencies."""
    packages = {p["id"]: p for p in metadata["packages"]}
    nodes = {n["id"]: n for n in metadata["resolve"]["nodes"]}
    members = {packages[i]["name"]: i for i in metadata["workspace_members"]}
    missing = [name for name in programs if name not in members]
    if missing:
        raise Refused(f"not in the workspace: {', '.join(missing)}")
    todo = [members[name] for name in programs]
    seen = set()
    while todo:
        key = todo.pop()
        if key in seen or any("proc-macro" in t["kind"] for t in packages[key]["targets"]):
            continue
        seen.add(key)
        for dep in nodes[key]["deps"]:
            if any(kind["kind"] is None for kind in dep["dep_kinds"]):
                todo.append(dep["pkg"])
    return sorted((packages[key] for key in seen), key=lambda p: (p["name"], p["version"]))


def licence_files(folder, license_file=None):
    """The licence and notice files under `folder`, as (is a licence, path, text)."""
    found = []
    for path in sorted(folder.rglob("*")):
        if not path.is_file() or path.suffix.lower() in SOURCE_SUFFIXES:
            continue
        inside = path.relative_to(folder)
        named = inside.as_posix() == license_file
        licence = named or bool(LICENCE_FILE.match(path.name)) or any(
            part.lower() in LICENCE_FOLDERS for part in inside.parts[:-1]
        )
        if licence or NOTICE_FILE.match(path.name):
            text = path.read_text(encoding="utf-8", errors="replace").strip()
            if text:
                found.append((licence, inside.as_posix(), text))
    return found


def is_gpl_text(text):
    return text.lstrip().startswith("GNU GENERAL PUBLIC LICENSE")


def collect(packages, policy, fallbacks):
    """[(label, licence files)] for the packages; raises with every problem found."""
    allow, exceptions = policy
    index = json.loads((fallbacks / "index.json").read_text(encoding="utf-8"))
    entries, problems = [], []
    for package in packages:
        name = package["name"]
        label = f"{name} {package['version']}"
        stored = index.get(name, {})
        declared = package["license"]
        expression = declared or stored.get("license")
        if "declared" in stored and stored["declared"] != declared:
            problems.append(f"{label}: the text in {fallbacks.name}/ is stored for {stored['declared']!r}, "
                            f"the crate now says {declared!r}; check it and update index.json")
            continue
        if not expression:
            problems.append(f"{label}: names no licence; read its file and add it to index.json")
            continue
        try:
            if not allowed(expression, allow | exceptions.get(name, set())):
                problems.append(f"{label}: {expression} is not allowed by deny.toml")
                continue
        except Refused as error:
            problems.append(f"{label}: {error}")
            continue
        files = licence_files(pathlib.Path(package["manifest_path"]).parent, package.get("license_file"))
        source = f"https://crates.io/crates/{name}/{package['version']}"
        if not any(licence for licence, _, _ in files) and "dir" in stored:
            files += licence_files_stored(fallbacks / stored["dir"])
            source += f"\n  text taken from {stored['source']}"
        texts = [(path, text) for licence, path, text in files if licence]
        if "GPL" not in expression and len(texts) > 1:
            files = [f for f in files if not is_gpl_text(f[2])]
        if not any(licence for licence, _, _ in files):
            problems.append(f"{label}: no licence text")
            continue
        entries.append((f"{label} ({expression})\n  {source}", [(path, text) for _, path, text in files]))
    if problems:
        raise Refused("\n".join(problems))
    return entries


def licence_files_stored(folder):
    """Every file of a stored folder is a licence text or belongs to one."""
    return [
        (True, path.relative_to(folder).as_posix(), path.read_text(encoding="utf-8").strip())
        for path in sorted(folder.rglob("*"))
        if path.is_file()
    ]


def render(entries):
    """The crates, then each distinct text once with the crates it belongs to."""
    texts = {}
    for label, files in entries:
        for path, text in files:
            texts.setdefault(text, []).append(f"{label.splitlines()[0]}: {path}")
    out = ["Licences of the crates linked into these programs.", "", "Crates:", ""]
    out += [f"- {label}" for label, _ in entries]
    for text, users in texts.items():
        out += ["", "=" * 80, *users, "-" * 80, "", text]
    return "\n".join(out) + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target", required=True, help="for example x86_64-unknown-linux-gnu")
    parser.add_argument("--out", required=True, type=pathlib.Path)
    parser.add_argument("programs", nargs="+", help="workspace packages that are shipped")
    args = parser.parse_args()
    root = SCRIPTS.parent
    command = ["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", args.target]
    metadata = json.loads(subprocess.run(command, cwd=root, check=True, stdout=subprocess.PIPE).stdout)
    policy = read_policy((root / "deny.toml").read_text(encoding="utf-8"))
    packages = linked(metadata, args.programs)
    try:
        args.out.write_text(render(collect(packages, policy, SCRIPTS / "licences")), encoding="utf-8")
    except Refused as error:
        sys.exit(f"third_party_licences:\n{error}")
    print(f"{args.out}: {len(packages)} crates")


if __name__ == "__main__":
    main()
