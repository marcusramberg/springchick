# AGENTS.md

springchick is an mobile-first Wayland compositor for mainline Linux
phones and tablets/laptops. It is a fused compositor: the shell UI is drawn by Skia into the same
EGL/GLES context Smithay uses to composite clients. The bar, OSK, search and
lock screen are separate clients (`sc-bar`, `sc-osk`, `sc-search`, `sc-lock`),
and `sc-enrol` is an app of its own: it enrols the fingers `sc-lock` reads,
and the two share `sc-fingerprint`.

## Build / test

Always use the nix devshell; a bare `cargo` fails.

```bash
nix develop --command bash -c 'cargo build -p sc-compositor'
nix develop --command bash -c 'cargo test --workspace'
nix develop --command bash -c 'cargo test -p sc-compositor ui_state::'  # single module/test
nix develop --command bash -c 'cargo check --tests'              # fast compile check
```

A cold skia build is slow, so build in the background or with a large timeout.

The rail's drawers are the `crates/sc-controls*` crates; `docs/controls.md` says what each holds and how a tool and its clients talk. `sc-compositor` links the model, the client of a tool's socket, the layout and the Skia drawing. The tools themselves (`sc-controls-wifi`, `sc-controls-tailscale`, `sc-controls-battery`, `sc-controls-agents`, `sc-controls-bluetooth`, `sc-controls-sound`, `sc-controls-displays`, `sc-controls-switches`) are services of their own, which the compositor reaches over their sockets, and `sc-controls` is their client in a terminal. They ship in the same package, with a manifest and a systemd socket unit each (`nix/package.nix`, `packaging/nfpm.yaml`), and `programs.springchick.controls` turns them on.

VM checks exercise the real DRM path headless. They are listed in `flake.nix`:

```bash
nix build .#checks.aarch64-linux.vm-boot -L
```

`vm-sessions`, `vm-closing`, `vm-places`, `vm-locks`, `vm-agents`, `vm-slow-server`, `vm-far-pages`, `vm-two-machines`, `vm-two-desktops`, `vm-video` and `vm-row-order` run the desktop beside a real Rex server (`nix/sessions-support.nix`). No CI runs a VM check: run these eleven after a change to windows, sessions, `termxy` or `webxy`.

Run `vm-storage` after a change to `webxy`'s host, `webxy-proxy` or the web plugin: it restarts the machine, the server and the plugin with a page open.

Build the check matching `builtins.currentSystem`: cross-building runs rustc under qemu-user, which SIGSEGVs. `nix/package.nix` filters `src`, so edits under `nix/`, `tests/`, `docs/` don't rebuild the compositor.

## Running / driving it

- To start one (nested winit or VM), use the `run-springchick` skill.
- To drive or inspect a running one, use `springchick <command>` (the `springchick-ipc` skill; `springchick --help` lists them, from the table in `sc-cli`'s `commands.rs`). `layers` and `busy` are the first things to run when the screen shows something unexplained or the frame loop won't idle. `springchick mcp` serves the same commands to an agent as MCP tools.
- Never kill by name (`pkill foot`, `pkill springchick`): this risks killing wrong
  proess. Kill by recorded PID only.

## Architecture

Every window on a workspace is a block of a Rex session, and the workspace is that session. `docs/window-blocks.md` has the rules for where a window opens and what closes it, and says which file keeps which.

Push logic into pure crates (no GPU, no Wayland deps) and unit-test it there. `sc-compositor` does integration and wiring only. The crates are `crates/sc-*`, and beside them `crates/termxy` (the terminal) and `crates/webxy`, `crates/webxy-proxy`, `crates/webxy-way`, `crates/webxy-state` and `crates/webxy-block` (the browser whose profile lives on a server, `docs/web-blocks.md`), and `crates/webxy-vault`, `crates/webxy-vaultd`, `crates/pwdxy` and `crates/pwdxy-window` (the password vault, in the same document); the names say what they hold.

In `sc-compositor`:

- `state.rs` holds the central `State`; behaviour lives in sibling `impl State` modules.
- `ui_state.rs` is a pure state machine: `transition(&mut state, event) -> Effect`. Side effects are returned, never performed there.
- `scene.rs` is pure: `compute_scene(state, output_size) -> Scene`.
- `render.rs` is shared render path for both backends (`winit_backend.rs`, `drm_backend.rs`).
- `opening.rs` decides where a new window goes and whether it takes the focus. Code that opens a window passes an `Opening`, and never places or raises the window itself.

Every crate is `#![forbid(unsafe_code)]` by default.

## Gotchas the code won't tell you

- Skia shares Smithay's GL context: `context.reset(None)` before any Skia draw, `context.flush_and_submit()` after. Keep every Skia draw going through `ensure_surface`, which is what turns the DRM partial-damage fast path off for that frame. A new non-Skia pass over a fullscreen app goes in `flip_damage`'s `only_app`.
- `FrameSinks` (`presentation.rs`, `pacing.rs`) are obligations: unanswered presentation feedback hangs a client, and a signalled blocker still needs `pacing::clear_blockers`.
- Do not remove smithay's `use_system_lib` feature. With the pure-Rust wayland backend, the "destroy role, attach nil, commit" teardown every Qt client does gets the client killed.
- Smithay is pinned to a git rev (see `Cargo.toml`). Use libinput/DRM/GBM/session types via `smithay::reexports::*` to avoid version skew.
- Window identity comes from the launch (`provenance.rs`), not the client-reported `app_id`.
- GTK4 binds `xdg_dialog_v1` to every window; only `set_parent` or the modal hint means dialog (`toplevel.rs`, `is_dialog`).

## Command line

`sc-cli` is the command line: a bpaf parser, the shells' completions and the MCP tools are all built from `commands::COMMANDS`. A command name is the verb on the control socket and its arguments go out in table order, so a new verb is a row there plus its parsing and dispatch in `debug_input.rs`. What the omnibar does is spelled with the omnibar's verbs (`open`, `focus`, `go`, `run`). Socket client side is `sc-ipc`, which the bar, the keyboard and the search use.

## Configuration

`config.example.toml` documents every option at its default; keep it in sync when adding one. Parsing is `sc-config` and is lenient: a bad entry is dropped and the rest applies. Draw with `sc_config::Theme` colours and `sc_config::style` names, not new literals. Persisted shell state (`state.toml`) is separate, in `sc_shell_model::persist`.

## Hand-written files

`README.md` and `config.example.toml` are written by a person. Agents are not allowed to add prose to either: no new sentences or comments, and no rewording of the ones there. A new option goes into `config.example.toml` as its key at its default and nothing else; say in the PR that it needs a comment, and a person writes it.

## Comments

The code is written to be read by agents, who read all of it. A statement stays only where something fails when it stops being true.

- No comment says what the code, a name or a type already says, how a mechanism works, or what a document says.
- A rule the code keeps is a test whose name states it, not a comment.
- A constraint from outside the repository (a library, a protocol, an engine, the kernel) is a comment at the one line it explains. One that spans files goes under "Invariants the code won't tell you", or in `docs/web-blocks.md` for the browser.
- What was tried and rejected, and why, goes in those same two places.
- Usage text and error messages say what happened and what to do, not how it works, and a test asserts the text.

## Testing expectations

Pure logic gets a unit test: every state transition, layout computation, and gesture classification. Integration is smoke-level via the VM checks. Visual correctness and gesture feel are human-reviewed; there is no pixel-diff infra.

## Further reading

`CONTRIBUTING.md` goes into more depth (key patterns, Smithay/NixOS specifics, common client warnings). `docs/RUNBOOK-device.md` covers on-device deployment.
