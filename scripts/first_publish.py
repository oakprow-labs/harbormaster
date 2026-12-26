#!/usr/bin/env python3
"""The checks of .github/workflows/first-publish.yml. Each one passes or refuses."""

import json
import os
import re
import sys
import urllib.error
import urllib.request

OWNER = "gpullela"


class Refused(Exception):
    pass


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args):
        return None


def check_name(name):
    if not re.fullmatch(r"[a-z][a-z0-9_-]{0,63}", name):
        raise Refused(f"not a crate name this workflow accepts: {name!r}")


def check_member(name, metadata):
    check_name(name)
    members = set(metadata["workspace_members"])
    for package in metadata["packages"]:
        if package["id"] in members and package["name"] == name:
            if package["publish"] is None or "crates-io" in package["publish"]:
                return
            raise Refused(f"{name} may not be published to crates.io (publish in its Cargo.toml)")
    raise Refused(f"{name} is not a member of this workspace")


def check_absent(name, open_url=urllib.request.build_opener(NoRedirect).open):
    check_name(name)
    repository = os.environ.get("GITHUB_REPOSITORY", "local")
    request = urllib.request.Request(
        f"https://crates.io/api/v1/crates/{name}",
        headers={"User-Agent": f"first-publish (https://github.com/{repository})"},
    )
    try:
        with open_url(request, timeout=30) as response:
            status = response.status
    except urllib.error.HTTPError as error:
        status = error.code
    except OSError as error:
        raise Refused(f"crates.io did not answer: {error}") from error
    if status != 404:
        raise Refused(f"crates.io answered {status} for {name}; only 404 means it is not there yet")


def check_environment(environment, policies):
    reviewers = [
        (entry["type"], entry["reviewer"].get("login"))
        for rule in environment.get("protection_rules", [])
        if rule["type"] == "required_reviewers"
        for entry in rule.get("reviewers", [])
    ]
    if reviewers != [("User", OWNER)]:
        raise Refused(f"the environment must have {OWNER} as its only required reviewer")
    if environment.get("deployment_branch_policy") != {"protected_branches": False, "custom_branch_policies": True}:
        raise Refused("the environment must be limited to selected branches")
    branches = [(policy["name"], policy.get("type")) for policy in policies.get("branch_policies", [])]
    if policies.get("total_count") != 1 or branches != [("main", "branch")]:
        raise Refused("the environment must allow the branch main and nothing else")


def load(path):
    with open(path, encoding="utf-8") as file:
        return json.load(file)


def main(arguments):
    try:
        match arguments:
            case ["name", name]:
                check_name(name)
            case ["member", name]:
                check_member(name, json.load(sys.stdin))
            case ["absent", name]:
                check_absent(name)
            case ["environment", environment, policies]:
                check_environment(load(environment), load(policies))
            case _:
                raise Refused("usage: first_publish.py name|member|absent NAME, or environment FILE FILE")
    except Refused as refusal:
        print(f"::error::{refusal}")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
