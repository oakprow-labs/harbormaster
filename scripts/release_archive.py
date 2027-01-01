#!/usr/bin/env python3
"""Packs the release programs for Linux x86-64 into a .tar.gz with a SHA-256 file."""

import argparse
import hashlib
import io
import os
import pathlib
import sys
import tarfile
import tomllib

PROGRAMS = ("harbormaster", "harbormaster-mcp")
SKILL = "skills/harbormaster/SKILL.md"
PLATFORM = "x86_64-linux"
GLIBC = "2.34"

README = """# harbormaster {version} for Linux x86-64

Needs glibc {glibc} or newer, for example Ubuntu 22.04, Debian 12, RHEL 9 or Amazon Linux 2023.

Start the server on loopback:

    ./harbormaster turso://./crew.db 127.0.0.1:7878

Point an MCP client (Claude Code, for example) at it with this configuration, using the full path:

    {{"mcpServers": {{"harbormaster": {{"command": "/path/to/harbormaster-mcp", "args": ["127.0.0.1:7878"]}}}}}}

{skill} tells agents how to use the board. For Claude Code, copy it into
.claude/skills/harbormaster/, in a project or in your home folder.

How to use it: {docs}

This is an alpha. Read the warning in the README of the repository before you rely on it.

## Licence and source

GNU Affero General Public License, version 3 only (AGPL-3.0-only), see LICENSE and NOTICE.
The harbormaster-client library inside harbormaster-mcp is under the Apache License 2.0.
THIRD-PARTY-LICENCES.txt has the licences of the other crates in these programs, and
RUST-STANDARD-LIBRARY-COPYRIGHT.html those of the Rust standard library.

{source}
"""


class Refused(Exception):
    pass


def read_version(repo):
    return tomllib.loads((repo / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]["package"]["version"]


def repository_url(env):
    return f"{env.get('GITHUB_SERVER_URL', 'https://github.com')}/{env['GITHUB_REPOSITORY']}"


def source_text(env, version):
    url = repository_url(env)
    if env.get("GITHUB_REF_TYPE") != "tag":
        return (f"This is a trial build, not a release. Its source is {url}/tree/{env['GITHUB_SHA']}")
    tag = env["GITHUB_REF_NAME"]
    if tag != f"v{version}":
        raise Refused(f"the tag {tag} is not version {version}")
    return f"The source of exactly this version: {url}/tree/{tag}"


def build(repo, bin_dir, third_party, std_copyright, out_dir, env):
    version = read_version(repo)
    name = f"harbormaster-{version}-{PLATFORM}"
    ref = env["GITHUB_REF_NAME"] if env.get("GITHUB_REF_TYPE") == "tag" else env["GITHUB_SHA"]
    readme = README.format(
        version=version,
        glibc=GLIBC,
        skill=SKILL,
        docs=f"{repository_url(env)}/blob/{ref}/docs/USAGE.md",
        source=source_text(env, version),
    )
    files = [(program, bin_dir / program, 0o755) for program in PROGRAMS]
    files += [
        ("LICENSE", repo / "LICENSE", 0o644),
        ("NOTICE", repo / "NOTICE", 0o644),
        (SKILL, repo / SKILL, 0o644),
        ("THIRD-PARTY-LICENCES.txt", third_party, 0o644),
        ("RUST-STANDARD-LIBRARY-COPYRIGHT.html", std_copyright, 0o644),
    ]
    missing = [str(path) for _, path, _ in files if not path.is_file()]
    if missing:
        raise Refused(f"missing: {', '.join(missing)}")
    contents = [(entry, path.read_bytes(), mode) for entry, path, mode in files]
    contents.append(("README.md", readme.encode(), 0o644))
    archive = out_dir / f"{name}.tar.gz"
    with tarfile.open(archive, "w:gz") as tar:
        for entry, data, mode in contents:
            info = tarfile.TarInfo(f"{name}/{entry}")
            info.size, info.mode = len(data), mode
            tar.addfile(info, io.BytesIO(data))
    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    archive.with_name(archive.name + ".sha256").write_text(f"{digest}  {archive.name}\n")
    return archive


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ("--bin-dir", "--third-party", "--std-copyright", "--out-dir"):
        parser.add_argument(flag, required=True, type=pathlib.Path)
    args = parser.parse_args()
    repo = pathlib.Path(__file__).resolve().parent.parent
    args.out_dir.mkdir(parents=True, exist_ok=True)
    try:
        print(build(repo, args.bin_dir, args.third_party, args.std_copyright, args.out_dir, os.environ))
    except Refused as error:
        sys.exit(f"release_archive: {error}")


if __name__ == "__main__":
    main()
