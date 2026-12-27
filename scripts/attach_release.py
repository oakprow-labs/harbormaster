#!/usr/bin/env python3
"""Attaches files to the GitHub release of a tag.

Uses the release that is there and leaves its title and text alone; makes a draft if there
is none. Never overwrites a file, so it is safe to run again. Needs `gh` and GH_TOKEN.
"""

import json
import pathlib
import subprocess
import sys
import tempfile


class Failed(Exception):
    pass


def run_gh(*args):
    done = subprocess.run(["gh", *args], capture_output=True, text=True)
    return done.returncode, done.stdout, done.stderr


def expect(gh, *args):
    status, out, err = gh(*args)
    if status != 0:
        raise Failed(f"gh {' '.join(args[:3])}: {err.strip()}")
    return out


def assets(tag, gh):
    """The names of the files of the release, or None if there is no release."""
    status, out, err = gh("release", "view", tag, "--json", "assets")
    if status == 0:
        return {asset["name"] for asset in json.loads(out)["assets"]}
    if "release not found" in err:
        return None
    raise Failed(f"gh release view {tag}: {err.strip()}")


def same_as_attached(tag, file, gh):
    with tempfile.TemporaryDirectory() as tmp:
        expect(gh, "release", "download", tag, "--pattern", file.name, "--dir", tmp)
        return (pathlib.Path(tmp) / file.name).read_bytes() == file.read_bytes()


def attach(tag, files, gh=run_gh):
    present = assets(tag, gh)
    if present is None:
        version = tag.removeprefix("v")
        flags = ["--draft", "--verify-tag", "--title", f"harbormaster {version}",
                 "--notes", f"Release notes: docs/release-{version}.md"]
        if "-" in version:
            flags.append("--prerelease")
        expect(gh, "release", "create", tag, *flags)
        print(f"made a draft release for {tag}: publish it on GitHub")
        present = set()
    new = []
    for file in files:
        if file.name not in present:
            new.append(file)
        elif same_as_attached(tag, file, gh):
            print(f"{file.name}: attached already")
        else:
            raise Failed(f"{file.name} is attached already and differs; nothing was changed")
    for file in new:
        expect(gh, "release", "upload", tag, str(file))
        print(f"{file.name}: attached")


def main():
    if len(sys.argv) < 3:
        sys.exit("usage: attach_release.py <tag> <file>...")
    files = [pathlib.Path(name) for name in sys.argv[2:]]
    try:
        missing = [str(f) for f in files if not f.is_file()]
        if missing:
            raise Failed(f"missing: {', '.join(missing)}")
        attach(sys.argv[1], files)
    except Failed as error:
        sys.exit(f"attach_release: {error}")


if __name__ == "__main__":
    main()
