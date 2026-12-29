# Arzion architecture

One **Core** process holds the queue. A **Forge** process on each machine pulls work and runs a locally authenticated coding CLI. **Deck** is the browser interface embedded in Core. In this example a Windows desktop hosts Core and a worker, and an Ubuntu laptop contributes a second worker. Either device can submit work to either worker.

```mermaid
flowchart TB
  desk[Arzion Deck on Windows] -->|local browser| api
  mobile[Arzion Deck on Ubuntu or phone] -->|private HTTPS| ts[Tailscale Serve]
  ts -->|loopback only| api[Arzion Core · Axum dashboard and API]
  subgraph Windows desktop
    api --> core[Queue · Arzion Flux · Arzion Swarm]
    core <--> db[(redb on local disk)]
    api <--> packs[(Verified checkpoint bundles)]
    wc -. optional isolated worktree .-> t3[T3 Code on Windows]
    win[Arzion Forge · Windows] <-->|authenticated polls| api
    win --> ws[Per-attempt supervisor and journal]
    ws --> wc[Local CLI and workspace]
  end
  subgraph Ubuntu laptop
    linux[Arzion Forge · Ubuntu] --> ls[Per-attempt supervisor and journal]
    ls --> lc[Local CLI and workspace]
  end
  linux <-->|outbound authenticated HTTPS| ts
  wc -->|own login| models[Provider services]
  lc -->|own login| models
```

The scheduler (**Flux**) and agent coordination logic (**Swarm**) run inside Core. **Mesh** is the connection between Core and the workers. These names require no additional services. See [placement rules](scheduling.md) for the order of resource and access checks.

## One job, from submission to result

1. The dashboard creates a request UUID. The coordinator validates the request and commits the new queued task. Repeating the same request and UUID returns the same task. Different input with the same UUID is a conflict.
2. Each worker sends its capabilities, current resources and outstanding attempt updates. The coordinator uses those reports to rank eligible machines. A reservation counts as soon as the scheduler offers the job. The winning worker receives the offer on its own poll.
3. The worker checks its own local policy and saves the offer. Its next poll acknowledges the offer. The coordinator checks capacity again and commits a start grant **before** returning permission to launch.
4. The worker performs its own capacity check. A separate supervisor takes an exclusive lock and creates an exclusive launch marker. It reserves a local port, prepares the task folder or authorized worktree, and starts the selected native CLI. Terminal and hook use require explicit host configuration.
5. The supervisor saves revisions of the result, logs, questions and workspace metadata. The worker forwards the latest revision. The server ignores stale reports. A browser can disconnect, return later and pick up the current state.
6. For approvals, a response carries the UUID of the pending question. The supervisor sends it to the provider once. A stale answer cannot authorize a later request. The coordinator records the action and the actor.
7. The worker reports the outcome. The coordinator persists it and returns a release acknowledgement. The worker marks the attempt released. Workspaces stay available for review and continuation.

## Cross-machine workspaces

A project has a local root, access ceiling and optional pairing UUID. Matching names alone do not authorize file exchange. The owner runs the pairing command on both machines. The receiver may be empty. Local worker settings control which roots, tools and limits a browser request can use.

1. A capture job pins the selected Git revision. Forge constructs a separate index and a synthetic root tree in its private repository. The optional saved-files capture overlays disk contents on that version. Forge checks file modes, path portability, size and common credentials before sharing content.
2. The worker creates a Git bundle with a descriptor for the original commit, synthetic root, tip, trees, file count, sizes and digest. It transfers 1 MiB chunks. Core records the completed receipt only after verifying the bytes. A task can expose the checkpoint after the receipt matches its attempt.
3. A receiving job is bound to the verified sources in its grant. Forge checks for a complete local copy first. Otherwise it resumes the download. Before checkout it verifies the descriptor, Git objects, ancestry and limits. The resulting Git worktree has its own branch and directory.
4. A successful writing agent captures its result. A stopped attempt can have its saved files recovered through a separate job. A T3 Code worktree uses an explicit capture after edits. Every one of these operations uses the existing offer, grant and acknowledgement stages.
5. Comparison and three-way merge jobs consume two verified inputs. A conflict becomes a question tied to one file and attempt. A reviewer can choose a side, accept a deletion or supply the complete resolved text when eligible. The output is another checkpoint.
6. Applying changes is a separate request. Forge validates the original tree in the local repository, imports the reviewed objects and creates a commit with the reviewed tree. It compares the expected reference at update time. A moved or occupied destination is refused. Rename creates the new reference and removes the expected old reference in one Git transaction. Neither action switches the user's checkout or pushes to a remote.

The checkpoint is a file boundary. A follow-up resumes a native session on its original worker. A handoff uses a new local session with bounded, redacted conversation excerpts and review feedback. Core checks the project, source attempt, previous access level and completion before placement. The provider account and any pending permission stay on the source computer.

## Recovery rules

A pending offer expires after 30 seconds if it never received a grant. Only that case can safely go back to the queue on timeout. A granted attempt whose worker has been silent for 15 seconds becomes **Disconnected** and keeps its reservation. The original worker can reconnect with the same attempt ID and report the final result. There is no time-based second launch of uncertain work.

A supervisor can continue when the poller or coordinator exits. After a machine reboot, any leftover launch marker without a live supervisor or terminal record becomes **Disconnected**. The administrator must verify the old process is gone before releasing the reservation. The design avoids blind retries. It cannot guarantee exactly-once effects in external APIs or survive loss of both journals.

One coordinator owns the database. This is appropriate for a personal cluster. A desktop outage pauses scheduling, browser access and remote replies. There is no standby coordinator or live migration of a running CLI.

## Local persistence

| Location | Data |
|---|---|
| Coordinator `arzion.redb` or existing `relay.redb`, table `jobs` | Request UUID → serialized task, dependency IDs, attempts, grants, answers, revisions, output and status |
| `settings` | Placement policy, weights and host preferences |
| `audit` | Monotonic event ID → time, actor, action and optional task ID. The UI keeps 500 recent events. The API pages through the database |
| `devices.json` | Device name, role and credential digest. Plain credentials live separately in private files |
| Worker `workers/NAME/worker.json` | Host-specific provider paths, resources, project aliases, access ceilings and hooks |
| Worker `attempts/RUN/` | Immutable offer, control and progress snapshots, exclusive supervisor lock, launch marker and release marker |
| Coordinator `checkpoints/RUN/` | Resumable upload, immutable verified bundle and receipt. The queue stores the descriptor |
| Worker attempt files | Input bundles, transfer state, temporary indexes and private repositories for the enabled project |
| Worker `spaces/RUN/` and `ports/` | Workspace provenance, retained files and runtime locks. A follow-up reuses the original workspace |

Queue changes and activity entries use the same redb transaction. Only modified tasks are rewritten. The coordinator keeps current task records in memory and skips the idle transaction path when every task is terminal. Workers initiate outbound connections. The reference setup uses Tailscale for private access.

## Interfaces

The coordinator binds to IPv4 loopback, port 7481 by default. The web UI uses server-rendered Maud HTML, CSS and Rust compiled to WebAssembly. The only browser JavaScript is WebAssembly binding and startup code. Live pages subscribe to authenticated server-sent events. A change tells the WebAssembly client to refresh relevant regions on its next 650 ms tick. It also checks periodically after five ticks with an open stream or four during a disconnect. Forge generally reports once per second. Core holds up to three minutes of CPU samples in memory for the graph and uses the most recent 30 seconds for the average. The client drops results for an old selection. Forms stay put while a reply is being edited. Form submissions use same-origin HTTP. The WebAssembly client keeps rejected task and settings forms editable without replaying the submission. This approach supports reconnection by reading a snapshot and avoids a second live socket protocol.

| Interface | Function |
|---|---|
| `POST /v1/poll/{name}` | Scoped worker authentication, resource report, offer, grant, controls and acknowledgements |
| `POST /v1/upload/{run}/{offset}` | Upload part of a granted attempt's checkpoint or reconcile a committed offset |
| `GET /v1/download/{run}/{source}/{offset}` | Fetch only the checkpoint named in this worker's active grant |
| `GET /v1/stream` | Authenticated change revisions. Add `?task=UUID` for phase, host and the latest progress snapshot. The stream rechecks authentication |
| `POST /v1/tasks` | Submit a task with its idempotency UUID |
| `GET /v1/tasks/{id}` and `POST /v1/tasks/{id}` | Inspect a task or send an action |
| `GET /v1/state` | Authenticated snapshot of tasks, workers, policy and server time |
| `GET /v1/events?after=N` | Next page of up to 500 audit events |
| `POST /v1/policy` | Administrator settings |
| `POST /v1/ticket` | Exchange a dashboard bearer credential for a single-use sign-in ticket |
| `POST /login`, `POST /logout` | Browser session lifecycle |

## Provider and planning boundaries

**Codex** uses the native JSONL exec interface for read-only turns and the stdio app-server protocol for workspace writes and explicit trusted full access. The app-server adapter checks its reported sandbox and approval policy before sending a turn. **Claude Code** uses stream-json messages and permission control responses. **OpenCode** uses its JSON run command with the plan agent and read-only tool configuration. See [provider verification](verification.md) for the differences between fixture and live tests.

A **Plan** request asks a provider for up to eight steps. Arzion Swarm validates the returned structure, dependencies, sizes and provider names. The operator reviews the plan before expansion. One transaction creates the child tasks and final read-only review. Independent steps can run concurrently. Downstream agents receive bounded excerpts of upstream reports and diffs marked as untrusted. With administrator approval on a paired write plan, Swarm creates merge jobs where a step needs several inputs. Each dependent job binds to completed upstream checkpoint IDs. The final read-only reviewer sees the integrated files. A rejected plan cannot silently delegate writes. An explicit apply remains separate from plan approval.

## Source map

- `src/main.rs`, `src/bin/arzion-desktop.rs` and `src/open.rs` handle the CLI, Windows startup and browser sign-in.
- `src/model.rs`, `scheduler.rs`, `coordinator.rs`, `store.rs` and `planning.rs` model the protocol, placement, state transitions, persistence and plans.
- `src/worker.rs`, `telemetry.rs`, `workspace.rs`, `agent.rs`, `process.rs` and `terminal.rs` run local work.
- `src/ade.rs` defines the checkpoint contract. `src/transfer.rs` handles verified, resumable uploads and downloads. `src/workspace/portable.rs` handles Git, conflict resolution, publication and the optional T3 Code CLI.
- `src/server.rs`, `security.rs`, `ui.rs`, `ui/mesh.rs`, `ui/development.rs`, `client/` and `assets/` provide the authenticated dashboard.
- `src/checks.rs`, module tests and `tests/recovery.rs` with `tests/support/development.rs` exercise the state machine and real processes. The synthetic provider exists only in the fixture build.
