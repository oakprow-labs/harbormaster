#!/usr/bin/env python3
"""Packs the release programs for a platform into an archive with a SHA-256 file."""

import argparse
import hashlib
import io
import os
import pathlib
import re
import stat
import sys
import tarfile
import tomllib
import zipfile

PROGRAMS = ("harbormaster", "harbormaster-mcp")
PLATFORM = "x86_64-linux"
GLIBC = "2.34"

# Windows does not come with these. The build links them in with crt-static instead.
VISUAL_C_RUNTIME = re.compile(rb"(?:vcruntime|msvcp)[0-9_]+\.dll", re.IGNORECASE)

PLATFORMS = {
    "x86_64-linux": {
        "title": "Linux x86-64",
        "suffix": "",
        "glibc": GLIBC,
        "archive": "tar.gz",
    },
    "aarch64-linux": {
        "title": "Linux on Arm",
        "suffix": "",
        "glibc": GLIBC,
        "archive": "tar.gz",
    },
    "x86_64-windows": {
        "title": "Windows x86-64",
        "suffix": ".exe",
        "glibc": None,
        "archive": "zip",
    },
}

README = """# harbormaster {version} for {title}

{needs}Start the server on loopback:

    {run}

Point an MCP client (Claude Code, for example) at it with this configuration, using the full path:

    {mcp}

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


def platform_readme(spec, version, docs, source):
    if spec["glibc"]:
        needs = (
            f"Needs glibc {spec['glibc']} or newer, for example Ubuntu 22.04, Debian 12, "
            "RHEL 9 or Amazon Linux 2023.\n\n"
        )
        run = "./harbormaster turso://./crew.db 127.0.0.1:7878"
        mcp = '{"mcpServers": {"harbormaster": {"command": "/path/to/harbormaster-mcp", "args": ["127.0.0.1:7878"]}}}'
    else:
        needs = (
            "Needs 64-bit Windows 10 or newer. The programs are not signed, so Windows may warn about them.\n"
            "The commands are for PowerShell.\n\n"
        )
        run = (
            'New-Item -ItemType Directory -Force "$env:LOCALAPPDATA\\harbormaster"\n'
            '    .\\harbormaster.exe "turso://$env:LOCALAPPDATA\\harbormaster\\crew.db" 127.0.0.1:7878'
        )
        mcp = '{"mcpServers": {"harbormaster": {"command": "C:/path/to/harbormaster-mcp.exe", "args": ["127.0.0.1:7878"]}}}'
    return README.format(
        version=version,
        title=spec["title"],
        needs=needs,
        run=run,
        mcp=mcp,
        docs=docs,
        source=source,
    )


def write_tar(archive, top, contents):
    with tarfile.open(archive, "w:gz") as tar:
        for entry, data, mode in contents:
            info = tarfile.TarInfo(f"{top}/{entry}")
            info.size, info.mode = len(data), mode
            tar.addfile(info, io.BytesIO(data))


def write_zip(archive, top, contents):
    with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as zip_file:
        for entry, data, mode in contents:
            info = zipfile.ZipInfo(f"{top}/{entry}")
            info.compress_type = zipfile.ZIP_DEFLATED
            info.external_attr = (stat.S_IFREG | mode) << 16
            zip_file.writestr(info, data)


def build(repo, bin_dir, third_party, std_copyright, out_dir, env, platform=PLATFORM):
    spec = PLATFORMS.get(platform)
    if spec is None:
        raise Refused(f"unknown platform {platform}; expected one of {', '.join(sorted(PLATFORMS))}")
    version = read_version(repo)
    name = f"harbormaster-{version}-{platform}"
    ref = env["GITHUB_REF_NAME"] if env.get("GITHUB_REF_TYPE") == "tag" else env["GITHUB_SHA"]
    readme = platform_readme(
        spec,
        version,
        docs=f"{repository_url(env)}/blob/{ref}/docs/USAGE.md",
        source=source_text(env, version),
    )
    files = [(f"{program}{spec['suffix']}", bin_dir / f"{program}{spec['suffix']}", 0o755) for program in PROGRAMS]
    files += [
        ("LICENSE", repo / "LICENSE", 0o644),
        ("NOTICE", repo / "NOTICE", 0o644),
        ("THIRD-PARTY-LICENCES.txt", third_party, 0o644),
        ("RUST-STANDARD-LIBRARY-COPYRIGHT.html", std_copyright, 0o644),
    ]
    missing = [str(path) for _, path, _ in files if not path.is_file()]
    if missing:
        raise Refused(f"missing: {', '.join(missing)}")
    contents = [(entry, path.read_bytes(), mode) for entry, path, mode in files]
    for entry, data, _ in contents:
        if entry.endswith(".exe") and (library := VISUAL_C_RUNTIME.search(data)):
            raise Refused(f"{entry} needs {library[0].decode()}; build it with -C target-feature=+crt-static")
    contents.append(("README.md", readme.encode(), 0o644))
    archive = out_dir / f"{name}.{spec['archive']}"
    if spec["archive"] == "zip":
        write_zip(archive, name, contents)
    else:
        write_tar(archive, name, contents)
    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    archive.with_name(archive.name + ".sha256").write_text(
        f"{digest}  {archive.name}\n", newline="\n")
    return archive


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ("--bin-dir", "--third-party", "--std-copyright", "--out-dir"):
        parser.add_argument(flag, required=True, type=pathlib.Path)
    parser.add_argument("--platform", default=PLATFORM, choices=sorted(PLATFORMS),
                        help=f"platform name (default: {PLATFORM})")
    args = parser.parse_args()
    repo = pathlib.Path(__file__).resolve().parent.parent
    args.out_dir.mkdir(parents=True, exist_ok=True)
    try:
        print(build(repo, args.bin_dir, args.third_party, args.std_copyright, args.out_dir, os.environ,
                    platform=args.platform))
    except Refused as error:
        sys.exit(f"release_archive: {error}")


if __name__ == "__main__":
    main()
