#!/usr/bin/env python3
"""Lists plugin builds as a GitHub Actions matrix. Prints GITHUB_OUTPUT lines.

Usage:
  plan.py unreleased <releases.json>
    releases.json: output of `gh api --paginate --slurp repos/<owner>/<repo>/releases`
    A plugin is built when its current version has no release yet, or its release has no asset
    for this Godot version (e.g. after a Godot bump).
  plan.py changed <base commit>
    Plugins that changed since the base commit, or all of them if the build setup in .github/ changed.
"""

import json
import re
import subprocess
import sys
from pathlib import Path

REPO_DIR = Path(__file__).resolve().parents[2]


def godot_minor() -> str:
    project = (REPO_DIR / ".github/build/project.godot").read_text()
    match = re.search(r'^config/features=PackedStringArray\("(\d+\.\d+)"', project, re.MULTILINE)
    if not match:
        sys.exit("No Godot version in config/features of .github/build/project.godot")
    return match.group(1)


def plugin_builds() -> list[dict]:
    builds = []
    for plugin_json in sorted(REPO_DIR.glob("*/plugin.json")):
        info = json.loads(plugin_json.read_text())
        for platform in info.get("platforms", ["any"]):
            builds.append({"plugin": plugin_json.parent.name, "version": info["version"], "platform": platform})
    return builds


def unreleased(releases_path: str) -> list[dict]:
    pages = json.loads(Path(releases_path).read_text())
    assets_by_tag = {
        release["tag_name"]: {asset["name"] for asset in release["assets"]}
        for page in pages
        for release in page
    }
    godot = godot_minor()
    return [
        build
        for build in plugin_builds()
        if f"{build['plugin']}-{build['version']}-godot{godot}-{build['platform']}.zip"
        not in assets_by_tag.get(f"{build['plugin']}-v{build['version']}", set())
    ]


def changed(base: str) -> list[dict]:
    diff = subprocess.run(
        ["git", "diff", "--name-only", base, "HEAD"], cwd=REPO_DIR, capture_output=True, text=True, check=True
    )
    paths = diff.stdout.splitlines()
    if any(path.startswith(".github/") for path in paths):
        return plugin_builds()
    changed_dirs = {path.split("/", 1)[0] for path in paths}
    return [build for build in plugin_builds() if build["plugin"] in changed_dirs]


def main() -> None:
    mode, arg = sys.argv[1], sys.argv[2]
    if mode == "unreleased":
        include = unreleased(arg)
    elif mode == "changed":
        include = changed(arg)
    else:
        sys.exit(f"Unknown mode {mode}")

    for entry in include:
        print(f"Building {entry['plugin']} {entry['version']} for {entry['platform']}", file=sys.stderr)
    print(f"matrix={json.dumps({'include': include})}")
    print(f"empty={'true' if not include else 'false'}")


if __name__ == "__main__":
    main()
