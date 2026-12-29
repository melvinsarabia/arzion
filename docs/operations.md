# Operating Arzion

For first-time setup see [Set up two machines](../PROJECT.md). These instructions assume one working coordinator and an enrolled worker on each computer.

## Start at sign-in

Confirm the queue is idle before switching from manual startup. Stop the manual processes before launching their replacements. Start one coordinator per deployment and one worker per identity.

- **Windows.** Check that both executables and `arzion.ico` are in the same `bin` folder. [windows-shortcuts.ps1](../deploy/windows-shortcuts.ps1) creates the Start menu entry. Supply `-InstallRoot` for an explicit path, and add `-StartAtSignIn` to also launch the coordinator and desktop worker on sign-in. The launcher reads `coordinator/origin.txt`.
- **Ubuntu.** The [user service](../deploy/arzion-forge.service) expects `~/.local/share/arzion` and `worker/connection.env`. Adjust the paths if needed. Place the unit in `~/.config/systemd/user/`, reload the user manager with `systemctl --user daemon-reload` and run `systemctl --user enable --now arzion-forge.service`. To add the application launcher, replace `@HOME@` in [arzion.desktop](../deploy/arzion.desktop) with the absolute home directory and install it in `~/.local/share/applications/`.

Keep the coordinator host awake and connected to your private network. Use `arzion open` for a one-time browser ticket. A client or coordinator profile alongside the installed `bin` directory is detected automatically. Local credentials in the current working directory and explicit environment settings take precedence. Only run the CLI from a directory you trust.

## Check status and recover

- **No heartbeat.** Check the private origin, the worker name and the path to its `worker.key`. Confirm the provider is on the worker's PATH or set its absolute executable path in `programs`. Look at `systemctl --user status arzion-forge.service` if using the Ubuntu service.
- **Queued.** Inspect placement reasons on the task. [Scheduling](scheduling.md) explains access limits, memory reserves and CPU thresholds. `arzion status UUID` shows a single task. Treat the output as private.
- **Disconnected.** A supervisor can outlive a coordinator or worker restart. Reconnect the original worker first. Only mark an attempt stopped after verifying the original process is gone.
- **Signed out.** A coordinator restart clears browser sessions. Reopen through the installed launcher or `arzion open`. Device credentials persist.
- **Demo on a machine that already runs Core.** Use a clean directory and a different `ARZION_PORT`, with live identity and origin overrides unset. In PowerShell, set `$env:ARZION_PORT = "7482"` in a fresh shell. On Ubuntu, prefix the demo command with `ARZION_PORT=7482`. Open the loopback URL printed by the demo. Use a separate browser profile so loopback cookies do not replace your live session.

## Backups and upgrades

Drain workers, check outstanding attempts and stop the processes before copying a database. Back up the coordinator's database, `checkpoints/`, device registry and keys as a consistent set. Keep each worker's configuration, credentials, `attempts/` and `spaces/` with its recovery records. Restrict backup access to the owner. Do not commit this data.

New databases use `arzion.redb`. Core recognizes a legacy `relay.redb` and refuses to start if both files are present. Keep the existing data root when upgrading. Never delete a queue to clear a startup error. Replace the stopped coordinator and workers with matching versions and check identities, task history and machine reports before submitting new work. Restoring an old queue without reconciling later attempts can repeat work.

## Project configuration

Example of a local read-only alias in a worker configuration file. Adjust the absolute path for the target OS.

```json
{
  "slots": 1,
  "reserve_mb": 2048,
  "reserve_disk_mb": 2048,
  "protect_battery": true,
  "projects": {
    "example": { "root": "/absolute/path/to/project", "access": "read" }
  }
}
```

A shared alias alone describes independent local checkouts. A requested base is a full commit ID. Use `arzion pair` on the two workers to explicitly allow checkpoint synchronization. The command checks the existing limits, configures workspace writes and isolated worktrees for the new alias, and records the pairing UUID. A receiver can use an empty directory. For a local Git project without synchronization, write access requires an existing repository and `worktrees: true`. Worktrees can create branches and change local Git metadata. A full-access terminal additionally needs `terminal: true`. The example worker files grant no project access beyond scratch. Review [Security](../SECURITY.md) before enabling them.

## Environment and command reference

| Variable | Meaning |
|---|---|
| `ARZION_PORT` | Local listener or client port, normally 7481 |
| `ARZION_ORIGIN` | Additional exact HTTPS origin allowed by Core |
| `ARZION_URL` | Private HTTPS base address for a remote client or worker |
| `ARZION_KEY` | Credential override for an isolated process. Prefer a private file. |
| `ARZION_HOSTS` | Alternative environment registry for test instances with an administrator and workers |
| `ARZION_TEST_DIR` | Directory containing cross-built integration test executables |

Runtime variables accept equivalent `RELAY_` names when the corresponding current variable is absent. Credentials should never appear in process arguments. The test binary directory is a test harness option.

`arzion submit codex` reads a prompt from standard input. `arzion enqueue` reads a JSON request with an optional stable UUID. For repeatable submissions supply the same UUID and identical content. `arzion action UUID` accepts JSON on standard input. A cancellation request is `{"action":"cancel"}`. Inspect the task until a terminal phase is recorded. See the action enum in `src/coordinator.rs`.

## Building and testing

The native Rust build embeds the browser assets. A native build from the supplied source can use the checked-in WebAssembly and generated bindings. To change the Rust browser client, regenerate the assets before rebuilding the native executable. The commands below are for a clean source directory using the default Cargo target directories.

```sh
cargo build --locked --release
cargo test --locked --features fixture -- --test-threads=2
cargo clippy --locked --all-targets --features fixture -- -D warnings
```

For portable packages, add `--remap-path-prefix=ABSOLUTE_BUILD_ROOT=/arzion-build` to the existing Rust compiler flags for every target. Cover the dependency cache as well as the source directory. This keeps local directory names out of embedded diagnostics. The native build must follow the browser build to embed the updated module.

Use the `wasm32-unknown-unknown` target and wasm-bindgen CLI 0.2.131 for a client rebuild.

```sh
cargo build --manifest-path client/Cargo.toml --locked --release --target wasm32-unknown-unknown
wasm-bindgen --target web --no-typescript --out-dir assets --out-name live client/target/wasm32-unknown-unknown/release/arzion_live.wasm
printf '\nawait __wbg_init();\n' >> assets/live.js
cargo build --locked --release
```

The fixture tests use local processes and disposable Git repositories. They do not need provider credentials. Heavy compilation can delay placement in process tests. The worker enforces real capacity limits in the fixture suite. Allow at least 2 GiB of free memory after compilation and run with `--test-threads=1` if resources are limited. For an interactive trial run `arzion demo` in a separate private test directory with an unused local port. Its two workers are simulated. Do not mix a demo directory with a real deployment.
