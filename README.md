![Arzion — a desktop and laptop linked through one coordinator](docs/arzion.svg)

**Arzion runs coding agents across your own computers.** Send a Codex task from your laptop, run it on your desktop and review the diff from either machine. One Rust binary powers the queue, workers and **Arzion Deck** dashboard.

[Deck preview](docs/deck.png) · [Two-machine setup](PROJECT.md) · [Architecture](docs/architecture.md)

## Try the scheduler

With Git and stable Rust installed, start a local simulation. It uses no provider credits and leaves your projects untouched.

```sh
git clone https://github.com/melvinsarabia/arzion.git
cd arzion
cargo run --locked -- demo
```

Open [127.0.0.1:7481](http://127.0.0.1:7481/), select **Open simulation → New task**, enter a short prompt and choose **Submit task** with the defaults.

The desktop reports 91% CPU, above the default 85% limit. The laptop takes the job at 18%. Look for **Simulated completion**. Press `Ctrl+C` to stop.

## Work on real code

1. **Capture** a Git checkpoint from a [paired project](docs/workspaces.md), optionally including saved edits and untracked files.
2. **Run** agents in isolated worktrees. Hand off work with the checkpoint, recent context and review notes. Each machine keeps its own provider login.
3. **Review** the diff, resolve conflicts and apply changes to a local `arzion/` branch. Your current checkout stays put. You decide when to merge or push.

[Security model](SECURITY.md) · [Tested providers and limitations](docs/verification.md)

## License

Copyright © 2026 Melvin Sarabia. [All rights reserved](LICENSE). [Third-party notices](THIRD_PARTY.md).
