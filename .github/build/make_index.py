#!/usr/bin/env python3
"""Builds index.json, which DreamDeck's plugin browser reads, from the plugin releases.

Usage: make_index.py <releases.json> <metadata dir>
  releases.json: output of `gh api --paginate --slurp repos/<owner>/<repo>/releases`
  metadata dir: one subdir per release tag with that release's *.sha256 and *-plugin.json assets

Prints the index. Every released version is listed, so older DreamDeck versions can still find
one that is compatible with them.
"""

import json
import re
import sys
from pathlib import Path

TAG = re.compile(r"^(?P<plugin>[a-z0-9_]+)-v(?P<version>\d+(?:\.\d+)*)$")


def version_key(version: str) -> tuple:
    return tuple(int(part) for part in version.split("."))


def main() -> None:
    releases_path, meta_root = sys.argv[1], Path(sys.argv[2])
    pages = json.loads(Path(releases_path).read_text())
    releases = [release for page in pages for release in page]

    versions_by_plugin: dict[str, list] = {}
    for release in releases:
        match = TAG.match(release["tag_name"])
        if release["draft"] or not match:
            continue
        plugin, version = match["plugin"], match["version"]
        meta = meta_root / release["tag_name"]
        plugin_json_path = meta / f"{plugin}-{version}-plugin.json"
        if not plugin_json_path.exists():
            print(f"Skipping {release['tag_name']}: no plugin.json asset", file=sys.stderr)
            continue

        asset_name = re.compile(
            rf"^{re.escape(plugin)}-{re.escape(version)}-godot(?P<godot>\d+\.\d+)-(?P<platform>[a-z0-9_.]+)\.zip$"
        )
        assets = []
        icon = ""
        for asset in release["assets"]:
            name = asset["name"]
            asset_match = asset_name.match(name)
            if asset_match:
                sha_path = meta / f"{name}.sha256"
                if not sha_path.exists():
                    print(f"Skipping {name}: no sha256 asset", file=sys.stderr)
                    continue
                assets.append(
                    {
                        "godot": asset_match["godot"],
                        "platform": asset_match["platform"],
                        "url": asset["browser_download_url"],
                        "size": asset["size"],
                        "sha256": sha_path.read_text().split()[0],
                    }
                )
            elif name.startswith(f"{plugin}-{version}-icon."):
                icon = asset["browser_download_url"]
        if not assets:
            continue

        plugin_json = json.loads(plugin_json_path.read_text())
        versions_by_plugin.setdefault(plugin, []).append(
            {
                "version": version,
                "min_api_version": plugin_json.get("min_api_version", ""),
                "assets": sorted(assets, key=lambda a: (a["godot"], a["platform"])),
                "plugin_json": plugin_json,
                "icon": icon,
            }
        )

    index = {"format": 1, "plugins": {}}
    for plugin in sorted(versions_by_plugin):
        versions = sorted(
            versions_by_plugin[plugin], key=lambda v: version_key(v["version"]), reverse=True
        )
        # The listing shows the newest version's metadata.
        newest = versions[0]["plugin_json"]
        index["plugins"][plugin] = {
            "name": newest["plugin_name"],
            "previous_names": newest.get("previous_names", []),
            "description": newest.get("description", ""),
            "icon": versions[0]["icon"],
            "allow_os": newest.get("allow_os", []),
            "versions": [
                {
                    "version": v["version"],
                    "min_api_version": v["min_api_version"],
                    "assets": v["assets"],
                }
                for v in versions
            ],
        }

    json.dump(index, sys.stdout, indent=2)
    print()


if __name__ == "__main__":
    main()
