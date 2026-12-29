# ![Arzion](docs/arzion.svg)

**Run coding agents across your own computers.** Send a task from your laptop, let your desktop run the tests, and review the diff from either machine.

**Arzion Core** keeps the queue. Each computer runs an **Arzion Forge** worker. Both use the same Rust executable. Open **Arzion Deck** in your browser to check machine load, watch output, and approve actions. Jobs keep running when you close the tab.

[View Deck](docs/deck.png) · [Try the demo](#try-the-scheduler) · [Install locally](#install-on-one-computer) · [Connect two computers](#connect-a-second-computer)

## Dependencies

Install [Git](https://git-scm.com/install/) and [stable Rust with Cargo](https://rust-lang.org/tools/install/). Cargo downloads the [Rust dependencies](Cargo.toml) on the first build. Arzion embeds the dashboard and database, so it runs without Docker, Node.js, or a database server.

| Tested system | Additional tools |
| --- | --- |
| Windows 11 x64 | Select **Desktop development with C++** in the [Visual Studio installer](https://rust-lang.github.io/rustup/installation/windows-msvc.html) for MSVC. |
| Ubuntu 24.04 x64 | [Build tools](https://doc.rust-lang.org/book/ch01-01-installation.html) and browser launcher · `sudo apt install git build-essential xdg-utils` |

For live tasks, put the provider CLI on each worker's `PATH` and sign in there. Start with [Codex CLI](https://developers.openai.com/codex/cli/). [Provider tests](docs/verification.md) used live Codex sessions and simulated replies for Claude Code and read-only OpenCode.

## Get the source

Run these commands in PowerShell or Bash for either the demo or a live installation.

```sh
git clone https://github.com/melvinsarabia/arzion.git
cd arzion
```

## Try the scheduler

This optional demo simulates two workers on one computer. You can skip provider setup and try it without spending credits. If Core already uses port 7481, [choose another port](docs/operations.md#check-status-and-recover).

```sh
cargo run --locked -- demo
```

1. Open [127.0.0.1:7481](http://127.0.0.1:7481/). Choose **Open simulation**, then **New task**.
2. Enter a short prompt and select **Submit task** with the defaults.
3. Look for **Simulated completion** on the laptop. Its CPU is at 18%. The desktop is at 91%, above the 85% limit.

Press `Ctrl+C` to stop the demo before starting Core.

## Install on one computer

Build the release in the [cloned directory](#get-the-source). If you already run Arzion, follow the [upgrade guide](docs/operations.md#backups-and-upgrades).

```sh
cargo build --locked --release
```

Choose your system below. Each script creates a new folder outside the checkout and enrolls a worker named `desktop`. Keep the generated keys private.

<details>
<summary><strong>Windows PowerShell</strong> · Install in <code>%LOCALAPPDATA%\Arzion</code></summary>

```powershell
& {
	$ErrorActionPreference = 'Stop'
	$root = Join-Path $env:LOCALAPPDATA 'Arzion'
	New-Item -ItemType Directory -Path $root | Out-Null
	New-Item -ItemType Directory -Path "$root\bin", "$root\coordinator", "$root\worker\workers\desktop" | Out-Null
	Copy-Item .\target\release\arzion.exe, .\target\release\arzion-desktop.exe, .\assets\arzion.ico "$root\bin"
	Copy-Item .\deploy\desktop.example.json "$root\worker\workers\desktop\worker.json"
	Set-Location "$root\coordinator"
	..\bin\arzion.exe init
	if ($LASTEXITCODE) { throw 'Could not initialize Core' }
	..\bin\arzion.exe enroll desktop
	if ($LASTEXITCODE) { throw 'Could not enroll desktop' }
	Move-Item -LiteralPath .\desktop.key -Destination ..\worker\worker.key
}
```

</details>

<details>
<summary><strong>Ubuntu Bash</strong> · Install in <code>~/.local/share/arzion</code></summary>

```bash
(
	set -eu
	umask 077
	root="$HOME/.local/share/arzion"
	mkdir -p "$HOME/.local/share"
	mkdir "$root"
	mkdir -p "$root/bin" "$root/coordinator" "$root/worker/workers/desktop"
	install -m 700 target/release/arzion "$root/bin/arzion"
	cp deploy/desktop.example.json "$root/worker/workers/desktop/worker.json"
	cd "$root/coordinator"
	../bin/arzion init
	../bin/arzion enroll desktop
	mv desktop.key ../worker/worker.key
)
```

</details>

### Start Core and Forge

Use three terminals in the installation folder. Leave the first two running.

1. In `coordinator`, start Core with `../bin/arzion serve`.
2. In `worker`, start Forge with `../bin/arzion worker desktop`.
3. In `coordinator`, open Deck with `../bin/arzion open`.

The last command signs you in once. Run it again if a bookmark asks for a **Device key**. To check the queue in terminal 3, run `../bin/arzion status`.

## Run your first task

Live tasks can use provider quota. Check `codex login status` on the worker. Run `codex login` if needed. Forge rechecks provider logins about every two minutes.

1. In **Machines**, check that `desktop` is online and Codex is ready.
2. Select **New task**. Choose **Codex**, **scratch**, and **Read only**. Leave **Machine** on **Automatic · Arzion Flux**.
3. Enter "Reply with the word ready without using any tools." Select **Submit task** and open the task to see the worker and its reply.

**Still queued?** Open the task to see [why each worker is waiting](docs/scheduling.md).

- **Access profile unavailable** on `scratch` means you need a new **Read only** task. Retry keeps the old settings.
- **Pinned elsewhere** means you selected a different machine. Choose **Automatic** on a new task to let Flux pick an eligible worker.
- **Insufficient RAM** means the worker needs more free memory. The [desktop example](deploy/desktop.example.json) needs 2.5 GiB available for one light task.

## Work on a Git project

Pairing enables writes in isolated Git worktrees. Check [who can access the files](SECURITY.md#paired-projects) first. Add the installation's `bin` folder to your `PATH`. At the root of a trusted repository with at least one commit, give the project a name in Deck.

```sh
arzion pair desktop atlas .
```

1. In **Workspaces**, choose **atlas**, then **Capture from desktop** and **Capture checkpoint**. By default, the checkpoint contains committed files.
2. Open the checkpoint, select **Start agent**, and choose **Workspace write**. Ask for a change and specify how to test it.
3. Review the diff. Open **Workspace actions**, then **Apply on desktop**. Enter `fix-login` and select **Create branch**. Arzion creates `arzion/fix-login` locally. Your checkout stays in place. You decide when to merge or push.

## Connect a second computer

Follow the [two-computer guide](PROJECT.md) to connect over private HTTPS with [Tailscale Serve](https://tailscale.com/docs/features/tailscale-serve). Keep Core on `127.0.0.1`. If you completed the local setup, keep the desktop keys and `worker.json`. Enroll only `laptop` and `laptop-user` on your existing Core.

[Pair the laptop](docs/workspaces.md#pair-a-project-once) with the ID from the desktop. Choose **Hand off task** to continue in a fresh session with the checkpoint and recent context. Each worker uses its own provider login.

[Start at sign-in](docs/operations.md#start-at-sign-in) · [Review and resolve conflicts](docs/workspaces.md#review-changes-and-bring-them-back) · [Use T3 Code](docs/integrations.md) · [Architecture](docs/architecture.md)

## License

Copyright © 2026 Melvin Sarabia. [All rights reserved](LICENSE). [Third-party notices](THIRD_PARTY.md).
