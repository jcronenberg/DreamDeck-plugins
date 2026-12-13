#!/usr/bin/env python3
"""Lists the plugin builds that have no release asset yet, as a GitHub Actions matrix.

Usage: plan.py <releases.json> <godot major.minor>
  releases.json: output of `gh api --paginate --slurp repos/<owner>/<repo>/releases`

A plugin is built when its current version has no release yet, or its release has no asset
for this Godot version (e.g. after a Godot bump). Prints GITHUB_OUTPUT lines.
"""

import json
import sys
from pathlib import Path

REPO_DIR = Path(__file__).resolve().parents[2]


def main() -> None:
    releases_path, godot = sys.argv[1], sys.argv[2]
    pages = json.loads(Path(releases_path).read_text())
    assets_by_tag = {
        release["tag_name"]: {asset["name"] for asset in release["assets"]}
        for page in pages
        for release in page
    }

    include = []
    for plugin_json in sorted(REPO_DIR.glob("*/plugin.json")):
        plugin = plugin_json.parent.name
        info = json.loads(plugin_json.read_text())
        version = info["version"]
        platforms = info.get("platforms", ["any"])
        existing = assets_by_tag.get(f"{plugin}-v{version}", set())
        for platform in platforms:
            if f"{plugin}-{version}-godot{godot}-{platform}.zip" not in existing:
                include.append({"plugin": plugin, "version": version, "platform": platform})

    for entry in include:
        print(f"Building {entry['plugin']} {entry['version']} for {entry['platform']}", file=sys.stderr)
    print(f"matrix={json.dumps({'include': include})}")
    print(f"empty={'true' if not include else 'false'}")


if __name__ == "__main__":
    main()
