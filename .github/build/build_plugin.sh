#!/bin/bash
# Builds the release zip of one plugin for one platform.
#
# Usage: build_plugin.sh [--release] <plugin dir> <platform> <output dir>
#   platform: "any" for plugins without a GDExtension, otherwise one of "platforms" in plugin.json,
#   e.g. linux.x86_64.
#   Without --release, the version gets a test build suffix: 1.2.3-dev.<commit>, plus .dirty if the
#   plugin has uncommitted changes. DreamDeck ranks it below 1.2.3, so it offers the release as an update.
# Env: GODOT, the Godot binary (default: godot).
#
# Output in <output dir>:
#   <dir>-<version>-godot<major.minor>-<platform>.zip   plugin.zip, install.json, lib/ if native
#   <that zip>.sha256
#   <dir>-<version>-plugin.json                         metadata for the index
#   <dir>-<version>-icon.<ext>                          if plugin.json has an icon_path
set -euo pipefail

RELEASE=false
if [[ "${1:-}" == "--release" ]]; then
	RELEASE=true
	shift
fi
if [[ $# -ne 3 ]]; then
	echo "Usage: $(basename "$0") [--release] <plugin dir> <platform> <output dir>" >&2
	exit 1
fi

BUILD_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_DIR="$(cd "$BUILD_DIR/../.." && pwd)"
PLUGIN="$1"
PLATFORM="$2"
mkdir -p "$3"
OUT_DIR="$(cd "$3" && pwd)"
GODOT="${GODOT:-godot}"
SRC="$REPO_DIR/$PLUGIN"

json_field() {
	python3 -I -c 'import json, sys; v = json.load(open(sys.argv[1])).get(sys.argv[2], ""); print(" ".join(v) if isinstance(v, list) else v)' "$SRC/plugin.json" "$1"
}

VERSION="$(json_field version)"
# Release tags and the index only accept plain dotted numbers.
if [[ ! "$VERSION" =~ ^[0-9]+(\.[0-9]+)*$ ]]; then
	echo "The version in $PLUGIN/plugin.json isn't like 1.2.3: '$VERSION'" >&2
	exit 1
fi
if [[ "$RELEASE" == false ]]; then
	COMMIT="$(git -C "$REPO_DIR" rev-parse --short HEAD 2>/dev/null || true)"
	VERSION="$VERSION-dev${COMMIT:+.$COMMIT}"
	if [[ -n "$COMMIT" && -n "$(git -C "$REPO_DIR" status --porcelain -- "$PLUGIN")" ]]; then
		VERSION="$VERSION.dirty"
	fi
fi
GODOT_MINOR="$("$GODOT" --version | tail -1 | cut -d. -f1-2)"
# The release plan takes the Godot version from project.godot, so a mismatch would mislabel builds.
PROJECT_MINOR="$(sed -n 's|^config/features=PackedStringArray("\([0-9]*\.[0-9]*\)".*|\1|p' "$BUILD_DIR/project.godot")"
if [[ "$GODOT_MINOR" != "$PROJECT_MINOR" ]]; then
	echo "Godot is $GODOT_MINOR but config/features in $BUILD_DIR/project.godot is $PROJECT_MINOR" >&2
	exit 1
fi

if [[ "$PLATFORM" == "any" ]]; then
	if [[ -d "$SRC/rust" ]]; then
		echo "$PLUGIN has a GDExtension, build it for one of its platforms instead of any" >&2
		exit 1
	fi
elif [[ " $(json_field platforms) " != *" $PLATFORM "* ]]; then
	echo "$PLATFORM isn't in the platforms of $PLUGIN/plugin.json" >&2
	exit 1
fi

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
PROJECT="$TMP/project"
STAGE="$TMP/stage"
mkdir -p "$PROJECT/plugins" "$STAGE"

cp "$BUILD_DIR/project.godot" "$BUILD_DIR/export_presets.cfg" "$PROJECT/"
# The native library ships next to the pack, so rust/ stays out of the project.
tar -C "$REPO_DIR" --exclude="$PLUGIN/rust" -cf - "$PLUGIN" | tar -C "$PROJECT/plugins" -xf -
# DreamDeck shows the packed plugin.json's version for a loaded plugin.
if [[ "$RELEASE" == false ]]; then
	python3 -I - "$PROJECT/plugins/$PLUGIN/plugin.json" "$VERSION" <<'EOF'
import json, sys
path, version = sys.argv[1:]
info = json.load(open(path))
info["version"] = version
with open(path, "w") as f:
    json.dump(info, f, indent=2)
    f.write("\n")
EOF
fi

if [[ "$PLATFORM" != "any" ]]; then
	case "$PLATFORM" in
		linux.x86_64) TRIPLE=x86_64-unknown-linux-gnu ;;
		linux.arm64) TRIPLE=aarch64-unknown-linux-gnu ;;
		windows.x86_64) TRIPLE=x86_64-pc-windows-gnu ;;
		*)
			echo "No Rust target known for $PLATFORM, add it to $(basename "$0")" >&2
			exit 1
			;;
	esac
	CRATE="$(sed -n 's/^name *= *"\(.*\)"/\1/p' "$SRC/rust/Cargo.toml" | head -1)"
	if [[ "$PLATFORM" == windows.* ]]; then
		LIB="$CRATE.dll"
	else
		LIB="lib$CRATE.so"
	fi
	# From the crate dir, so cargo reads the crate's .cargo/config.toml.
	(cd "$SRC/rust" && cargo build --release --target "$TRIPLE")

	mkdir -p "$STAGE/lib"
	cp "$SRC/rust/target/$TRIPLE/release/$LIB" "$STAGE/lib/"
	# Same [configuration] as the dev .gdextension, but only this platform's library, next to it.
	GDEXT="$(find "$SRC/rust" -maxdepth 1 -name '*.gdextension' | head -1)"
	python3 -I - "$GDEXT" "$STAGE/lib/$(basename "$GDEXT")" "$PLATFORM" "$LIB" <<'EOF'
import sys
src, dst, platform, lib = sys.argv[1:]
lines = []
for line in open(src):
    if line.strip() == "[libraries]":
        break
    lines.append(line)
with open(dst, "w") as f:
    f.write("".join(lines).rstrip() + "\n\n[libraries]\n")
    f.write(f'{platform} = "{lib}"\n')
EOF
fi

# Third-party license texts ship next to the native libraries, the only place an archive has for
# files of its own.
if [[ -d "$SRC/licenses" ]]; then
	mkdir -p "$STAGE/lib"
	cp "$SRC/licenses/"* "$STAGE/lib/"
fi

(cd "$PROJECT" && "$GODOT" --headless --import >"$TMP/import.log" 2>&1) || true
if ! (cd "$PROJECT" && "$GODOT" --headless --export-pack PluginExport "$TMP/plugin.zip" >"$TMP/export.log" 2>&1); then
	cat "$TMP/export.log" >&2
	exit 1
fi

# DreamDeck refuses packs with files outside the plugin, see InstalledPlugins in DreamDeck.
python3 -I - "$TMP/plugin.zip" "$STAGE/plugin.zip" "$PLUGIN" <<'EOF'
import sys, zipfile
src, dst, plugin = sys.argv[1:]
allowed_prefixes = (f"plugins/{plugin}/", ".godot/imported/", ".godot/exported/")
allowed_files = {".godot/global_script_class_cache.cfg", ".godot/uid_cache.bin"}
with zipfile.ZipFile(src) as zin, zipfile.ZipFile(dst, "w", zipfile.ZIP_DEFLATED) as zout:
    for info in zin.infolist():
        name = info.filename
        if name == "project.binary":
            continue
        if not (name.startswith(allowed_prefixes) or name in allowed_files):
            sys.exit(f"Unexpected file in the exported pack: {name}")
        zout.writestr(info, zin.read(info))
EOF

python3 -I - "$SRC/plugin.json" "$STAGE/install.json" "$VERSION" "$PLATFORM" "$GODOT_MINOR" <<'EOF'
import json, sys
plugin_json, dst, version, platform, godot = sys.argv[1:]
min_api = json.load(open(plugin_json)).get("min_api_version", "")
info = {"version": version, "platform": platform, "godot_version": godot, "min_api_version": min_api}
json.dump(info, open(dst, "w"), indent=2)
EOF

NAME="$PLUGIN-$VERSION-godot$GODOT_MINOR-$PLATFORM.zip"
rm -f "$OUT_DIR/$NAME"
(cd "$STAGE" && python3 -I -m zipfile -c "$OUT_DIR/$NAME" ./*)
(cd "$OUT_DIR" && sha256sum "$NAME" >"$NAME.sha256")
cp "$PROJECT/plugins/$PLUGIN/plugin.json" "$OUT_DIR/$PLUGIN-$VERSION-plugin.json"
ICON="$(json_field icon_path)"
if [[ -n "$ICON" && -f "$SRC/$ICON" ]]; then
	cp "$SRC/$ICON" "$OUT_DIR/$PLUGIN-$VERSION-icon.${ICON##*.}"
fi
echo "Built $OUT_DIR/$NAME"
