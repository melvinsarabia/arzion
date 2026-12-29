# How Arzion works with other development tools

Arzion Core handles scheduling, approvals, checkpoints, review and recovery. T3 Code is an optional local editor. The Orca and Paseo workflows informed the design of Deck and Swarm. Neither tool runs as an Arzion service.

## T3 Code on Windows

**Use it for interactive editing.** T3 Code has a documented CLI for adding project folders and opening a directory in the desktop app. Its portable handoff design also illustrates how to continue work with limited context in a fresh provider session. [T3 Code CLI](https://github.com/pingdotgg/t3code/blob/v0.1.18/docs/user/cli.md) · [Portable handoffs](https://github.com/pingdotgg/t3code/blob/v0.1.18/docs/user/portable-handoffs.md)

The integration was tested with [T3 Code v0.1.18 for Windows](https://github.com/pingdotgg/t3code/releases/tag/v0.1.18) and the matching `t3` CLI. Follow its [installation guide](https://github.com/pingdotgg/t3code/blob/v0.1.18/docs/user/install.md). Keep the T3 listener local. Arzion hands over a folder without requiring T3 provider credentials.

1. Pair a local project with `--t3` to authorize the Windows CLI for that project.
2. In Deck choose **Open in T3 Code** on a checkpoint. Forge validates the configured executable, prepares a private worktree, then passes the path and project title as individual arguments to `t3 project add`.
3. Forge asks `t3 app` to open the path. If the app is closed, the registered project is available from the desktop app later. If the request is interrupted, check the local project list before retrying.
4. Save changes, then use **Worktrees → Capture edits** to send the updated files back to Deck. The next agent can run on either eligible machine.

**Boundary.** Worktree files are the integration contract. A T3 chat, terminal and pending permissions remain with T3 Code. Arzion does not read its provider credentials, schedule T3 threads, or copy chat databases. A T3 agent is subject to T3’s own permissions. Avoid concurrent edits during capture.

**Test.** The real CLI registered a disposable worktree against an isolated T3 profile. The browser test wrote a known file to that folder, captured it from Deck and verified the change. The app also accepted a project open request. There was no paid T3 agent run or automated edit through its graphical editor.

## Orca

**Adopt the review workflow.** Orca presents isolated Git worktrees and lets a reviewer send line-specific feedback to an agent. Its CLI worktree checkpoint is a lightweight status comment, which serves a different purpose from a Git snapshot. [Worktrees](https://orca.dev/docs/model/worktrees) · [Annotate AI Diff](https://orca.dev/docs/review/annotate-ai-diff) · [Worktree checkpoints](https://orca.dev/docs/cli/worktree-checkpoints)

In Deck, **Worktrees** identifies the worker and isolated branch. **Git changes** filters by file. A reviewer can leave, resolve and reopen a note and carry outstanding feedback to a new task. The note refers to a particular attempt, file and optional line. Arzion checkpoints store verified Git content separately so files can cross machines. The browser test exercised line selection, editing, resolution and reopening. No Orca daemon, account or data import is involved.

## Paseo

**Adopt independent workspaces and coordinated delegation.** Paseo describes tasks with separate workspaces, parallel branches, and a parent that can delegate work and monitor progress. [Orchestration](https://paseo.sh/docs/orchestration) · [Workspaces](https://paseo.sh/docs/workspaces) · [Git worktrees](https://paseo.sh/docs/worktrees)

Arzion Swarm uses a reviewed plan and the same queue as individual tasks. Flux places each ready step independently. For an approved integrated plan, explicit Git jobs combine upstream checkpoints before the dependent agent or reviewer starts. The browser or CLI can reconnect to the same records and resolve a pending question. Keeping the existing worker lease avoids two schedulers granting the same job. We evaluated Paseo’s published workflows. We did not install, start or depend on a Paseo service.

## Why the file exchange is native

A shared network checkout would expose one index to simultaneous writers and would require both machines to stay reachable. Arzion uses a Git bundle of selected trees with synthetic ancestry, resumable authenticated transfers and an isolated receiving repository. A separate apply operation compares the expected branch ID before changing a local reference. This leaves the original checkout usable while the other computer runs a job. [Git bundles](https://git-scm.com/docs/git-bundle) · [Git worktrees](https://git-scm.com/docs/git-worktree) · [Reference transactions](https://git-scm.com/docs/git-update-ref)

Use the [workspace guide](workspaces.md) for the full workflow and [acceptance results](verification.md) for boundaries between physical, simulated and live-provider tests.
