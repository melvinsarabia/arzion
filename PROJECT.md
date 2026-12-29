# Set up two machines

The desktop keeps the queue and runs a worker. The laptop connects over private HTTPS and can run jobs too. Either computer can open **Arzion Deck**. The browser can close while a job runs.

![Arzion Deck showing a simulated laptop running one task while the desktop is busy](docs/deck.png)

*Local simulation on Windows. The CPU readings and agent responses are simulated. Both workers run on the same computer.*

For a preview, use the [local demo](README.md#try-the-scheduler). The following steps create a separate, live installation. Use trusted machines and review [what each identity can access](SECURITY.md) before enrolling a device. All operators see the same job history and output.

## 1. Build and lay out the files

Install Git and stable Rust with the platform's native build tools. From the source directory on **each** machine, run the following. The prebuilt dashboard is included.

```sh
cargo build --locked --release
```

Choose a private installation folder **outside the repository** on each machine. The Windows shortcut and Linux service templates use the following layout. Create the directories, copy the executables from `target/release/` and add each installation's `bin` directory to that user's PATH. Keep all key files accessible only to the owner.

| Windows desktop under `%LOCALAPPDATA%\Arzion` | Ubuntu laptop under `~/.local/share/arzion` |
| --- | --- |
| `bin/arzion.exe` and `bin/arzion-desktop.exe` | `bin/arzion` |
| [Icon](assets/arzion.ico) as `bin/arzion.ico` | [Icon](assets/icon-512.png) as `bin/arzion.png` |
| `coordinator/` for identities, queue and checkpoints | `client/` for the operator profile |
| `worker/` for the local worker and its files | `worker/` for the remote worker and its files |

Install and sign in to the provider CLI on each machine that should run it. Start with Codex for the [live-tested workflow](docs/verification.md). Sign-ins stay local. Your model provider can receive prompts and project context, and live work may consume quota.

## 2. Enroll separate identities

In the desktop's **coordinator** directory, run these commands once.

```sh
arzion init
arzion enroll desktop
arzion enroll laptop
arzion enroll laptop-user operator
```

Leave `admin.key` and `devices.json` in the coordinator directory. Put each issued credential in its own location, transferring the laptop files through a trusted private channel. Never paste the contents into a prompt, a Git repository or a shell command.

| Issued file | Destination |
| --- | --- |
| `desktop.key` | Desktop `worker/worker.key` |
| `laptop.key` | Laptop `worker/worker.key` |
| `laptop-user.key` | Laptop `client/operator.key` |

Copy the [desktop configuration](deploy/desktop.example.json) to `worker/workers/desktop/worker.json` on Windows and the [laptop configuration](deploy/laptop.example.json) to `worker/workers/laptop/worker.json` on Ubuntu. Create the parent folders first. Adjust the [reserves](docs/scheduling.md) to fit each computer. An empty project list still allows the read-only `scratch` workspace.

## 3. Connect over private HTTPS

Core listens on `127.0.0.1:7481`. Keep that listener on loopback. The reference setup uses [Tailscale Serve](https://tailscale.com/docs/features/tailscale-serve) to forward private HTTPS to that address. Restrict access to trusted devices. Never publish the listener with a public tunnel.

Use your private HTTPS origin, including `https://` and **no trailing slash**, in the following locations. Replace the example host below with your own.

- Desktop `coordinator/origin.txt` and laptop `client/origin.txt` each contain just the origin.
- Laptop `worker/connection.env` contains `ARZION_URL=https://core.example.invalid` for the systemd service.

For the first manual start, use three separate terminals. Leave them running. Manual commands need the environment values even if you wrote the files above.

**Windows PowerShell, from the coordinator directory**

```powershell
$env:ARZION_ORIGIN = (Get-Content -Raw -LiteralPath .\origin.txt).Trim()
arzion serve
```

**Windows PowerShell, from the desktop worker directory**

```powershell
arzion worker desktop
```

**Ubuntu shell, from the laptop worker directory**

```sh
ARZION_URL="$(cat ../client/origin.txt)" arzion worker laptop
```

## 4. Verify the first job

From the desktop's coordinator directory or the laptop's client directory, run `arzion open`. It gives the browser a one-use sign-in ticket. Opening a bookmark directly may show **Device key**. Reopen through the CLI or installed launcher. A provider password never belongs in that field.

1. Check **Machines** for two recent heartbeats and a ready provider.
2. Select **New task → Codex → scratch → Read only**. Leave **Machine** on **Automatic · Arzion Flux**. Try “Reply with the word ready without using any tools.”
3. Open the task to see its machine and placement reason. After completion, use **Hand off task** and select the other machine to test the return path.
4. [Pair a repository and capture a checkpoint](docs/workspaces.md) when you are ready to work on code. Pairing is opt-in on each worker.

If a request stays **Queued**, inspect each machine's reason. **Pinned elsewhere** means the request selected another machine. **Access profile unavailable** means the project allows less access than requested. Submit a new task with **Read only** for `scratch`. Retry preserves the previous settings. For **Insufficient RAM**, wait for capacity or choose an eligible machine.

## Next steps

- [Install launchers and manage backups](docs/operations.md)
- [Use Git worktrees and review changes](docs/workspaces.md)
- [Connect T3 Code and understand the other integrations](docs/integrations.md)
- [Trace a job through the Rust code](docs/architecture.md)
