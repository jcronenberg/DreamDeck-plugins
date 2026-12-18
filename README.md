# DreamDeck plugins

The official plugins for [DreamDeck](https://github.com/jcronenberg/DreamDeck). DreamDeck itself only ships with
the Macroboard plugin. Everything here is installed through its plugin browser.

## Development setup

Clone this repo into the `plugins` directory of a DreamDeck checkout:

```sh
git clone git@github.com:jcronenberg/DreamDeck.git
cd DreamDeck
git clone git@github.com:jcronenberg/dreamdeck-plugins.git plugins
```

DreamDeck ignores `plugins/` in git and leaves it out of its exports, so the two repos don't interfere. Open
DreamDeck in the Godot editor as usual: every plugin here shows up as a regular plugin under `res://plugins/`.

- Commit the `.uid` and `.import` files the editor creates next to new files.
- Build a plugin's Rust library with `cargo build` in its `rust/` directory. Its `.gdextension` file points at
  `rust/target/debug` and `rust/target/release`.
- Run DreamDeck with `--confdir=local_config` to keep your real config untouched. If that config dir also has an
  installed copy of a plugin, the copy in `plugins/` is used.
- `local_config` has a `.gdignore`, so the editor doesn't import the plugins installed there. A config dir of your own
  inside the DreamDeck project needs one too. Otherwise the editor registers the `.gdextension` files of installed
  plugins as the project's own and loads them at startup, and loading them again as an installed plugin fails.
  The editor doesn't remove such an entry by itself while the library file exists. Delete its line from
  `.godot/extension_list.cfg`.
- Run `gdformat` and `gdlint` from this repo's root, so its `gdformatrc` and `gdlintrc` apply.

### Testing a release build

Run `.github/build/build_plugin.sh <plugin> <platform> <output dir>` (platform `any` for plugins without
Rust, otherwise e.g. `linux.x86_64`; `windows.x86_64` cross-compiles and needs MinGW-w64 and the
`x86_64-pc-windows-gnu` Rust target), or download the build from a workflow run. Move the plugin's directory out of
`plugins/` so the installed copy is used, then install the zip with "Install from file" in DreamDeck's plugin
browser.

Such test builds get a version like `1.2.3-dev.<commit>`, with `.dirty` if the plugin had uncommitted changes.
DreamDeck ranks it below `1.2.3`, so it offers the release as an update once it's out. Only the release workflow
builds with `--release`, which keeps the version from `plugin.json` as it is. That version has to be plain numbers
like `1.2.3`.

## Conventions

### Plugin layout

Each plugin is a directory with a `plugin.json` and a `loader.gd`. Its files are referenced as
`res://plugins/<directory>/...`, so the directory name must not change.

`plugin.json`:

- `plugin_name`, `description`, `version`, `min_api_version` (the DreamDeck plugin API version it needs).
- `icon_path` (optional), relative to the plugin's directory.
- `allow_os` (optional): the operating systems it's offered on, as `OS.get_name()` returns them.
- `previous_names` (optional): names the plugin had before, so its activation, panels, actions and settings carry
  over.
- `platforms`: required for plugins with Rust. The platforms it's built for, named like Godot's feature tags
  (`linux.x86_64`, `windows.x86_64`).

License texts of bundled third-party code or assets that the repo's MIT license doesn't cover go into a `licenses/`
directory in the plugin. The release build copies them into the archive's `lib/`.

### GDExtension classes

An installed plugin's GDExtension is loaded after GDScript has started, and GDScript only knows the native classes
that were registered by then. So in GDScript, never name a class from your Rust library directly:
`SSHClient.new()` or a `SSHClient` type hint fails once the plugin is installed, even though it works in the
editor.

Instead, each plugin with Rust has a `<Plugin>Native` class (e.g. `ssh/src/ssh_native.gd`) that creates its
objects with `ClassDB.instantiate()` and calls static methods with `ClassDB.class_call_static()`. Type the
instances as their base class (`Node`, `RefCounted`). Calling the native methods, properties and signals on them
still works.

### Other plugins

A plugin can only rely on DreamDeck and the bundled Macroboard plugin. Reach other plugins through
`PluginCoordinator.get_plugin_loader()` and untyped calls, since they may not be installed (see Minimize's use of
Touch).

## Releases

Pushing to `main` builds every plugin whose `version` in `plugin.json` has no release yet, and publishes it as the
release `<plugin>-v<version>`. Then `index.json` is regenerated on the `index` release; that's what DreamDeck's
plugin browser reads. To release a change, bump the plugin's `version`. Pull requests warn about changed plugins
without a version bump.

Plugin builds are tied to the Godot version DreamDeck uses. When DreamDeck moves to a new Godot version, update
`GODOT_VERSION` in `.github/workflows/release.yml` and `config/features` in `.github/build/project.godot`.
The next push builds every plugin's current version for it.
