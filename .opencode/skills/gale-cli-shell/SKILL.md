---
name: Gale CLI and Shell
description: Develop, build, test, and operate the Aresga Gale fork CLI and persistent interactive shell
---

# Gale CLI and Shell

Use this skill for work on the Gale fork's command-line interface, persistent
shell, profile operations, mod operations, or agent automation.

## Repository

- Repository: `/home/ares/GitRepos/gale`
- Remote fork: `https://github.com/Aresga/gale`
- Fork binary: `/home/ares/GitRepos/gale/src-tauri/target/debug/gale`
- Package: Rust/Tauri backend with Svelte frontend
- The installed system binary is separate: `/usr/bin/gale`, owned by
  `gale-bin` from the AUR, currently version `1.23.3-1`.

Always use the fork binary or commands run from this repository. Do not modify
the AUR installation unless explicitly requested.

## Shared-data safety

The AUR build and the fork use the same Gale identifier and normally share:

```text
~/.local/share/com.kesomannen.gale/
```

Before running the fork GUI or mutating CLI commands:

1. Check for an existing Gale process:
   `pgrep -af '(^|/)(gale|Gale)( |$)'`
2. Ensure the AUR Gale is closed.
3. Do not run the AUR build and fork simultaneously.

For isolated testing, set separate XDG directories:

```bash
XDG_DATA_HOME="$HOME/.local/share/gale-fork" \
XDG_CONFIG_HOME="$HOME/.config/gale-fork" \
XDG_CACHE_HOME="$HOME/.cache/gale-fork" \
/home/ares/GitRepos/gale/src-tauri/target/debug/gale \
  --no-gui --json profiles list
```

## Build and validation

Run from `/home/ares/GitRepos/gale`:

```bash
pnpm install
pnpm run locale:compile   # needed when src/lib/paraglide is absent
pnpm run check
cargo fmt --manifest-path src-tauri/Cargo.toml -- --check
cargo check --manifest-path src-tauri/Cargo.toml
cargo build --manifest-path src-tauri/Cargo.toml
```

Generated Paraglide files are ignored. A frontend check failure mentioning
`src/lib/paraglide/messages` or `runtime` usually means
`pnpm run locale:compile` needs to be run first.

`pnpm run lint` may report the pre-existing formatting issue in
`src-tauri/games.json`; do not reformat unrelated files unless requested.

## One-shot CLI

Use the fork binary directly:

```bash
GALE_LOG=error /home/ares/GitRepos/gale/src-tauri/target/debug/gale \
  --no-gui --json games list
```

Supported command families include:

- `games list/select/favorite`
- `profiles list`
- `profile list/create/delete/select/rename/duplicate/import/export`
- `mods list/search/update`
- `mod inspect/install/install-local/remove/enable/disable/toggle`
- `config list/reset-file/delete-file`
- `launch`

Use `--json` for compact machine-readable output. Successful commands return:

```json
{"ok":true,"data":...}
```

Errors are written to stderr. Use `--yes` for dependency-affecting removal or
toggle operations.

## Persistent shell

The native shell keeps Gale's state alive and does not restart the process for
each command:

```bash
/home/ares/GitRepos/gale/src-tauri/target/debug/gale --no-gui --shell
```

Shell commands use the same CLI syntax:

```text
help
status
use game valheim
use profile comfyValheimServer
mods list
mods search minimap
mod inspect Author-Mod
mod install Author-Mod
launch
exit
```

The shell supports `exit`/`quit`, `help`, `status`, and `use game <slug>` /
`use profile <name>` built-ins. It uses `shell_words` parsing, so quote profile
names or mod references containing spaces.

## Implementation guidance

- Preserve the one-shot CLI behavior while extending the shell.
- Keep command execution reusable and avoid `process::exit` inside individual
  operations.
- Keep stdout reserved for command results; logs belong on stderr.
- Do not use `shell=True`-style execution or construct unsafe shell strings.
- Do not start automatic Thunderstore background fetching for `--no-gui`
  startup; explicitly fetch only for commands that require remote package
  data.
- Test read-only commands before mutating profile/mod commands.
