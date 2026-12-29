# Arzion Flux

Flux runs inside Arzion Core. It places new work. A running process stays on the machine that launched it. The same placement rules apply whether the job was submitted in Windows, Ubuntu or a mobile browser.

## How a decision works

1. Inspect tasks with completed dependencies and no remaining retry cooldown. Order by priority plus one point per five minutes of age, capped at five additional points. Older tasks win ties, then request UUID. Waiting jobs do not prevent unrelated work.
2. Each Arzion Forge reports about once a second. Reports become stale at 15 seconds. A pinned task waits for its chosen worker. Session follow-ups stay on their original worker. Exclude draining, stale, busy or incompatible machines.
3. Check project access, optional base commit, provider readiness, required tools and terminal permission. An installed CLI may still need a login. Availability does not guarantee provider quota. A project using a single checkout can have one active task there. A read-only compatibility alias shares its checkout’s reservation.
4. Apply the resource checks below. Rank eligible workers and issue an offer only when the winning machine polls. The offer already reserves resources. Acknowledgement triggers another eligibility check. Core records the start grant before returning it. Forge rechecks local resources and permissions.
5. In Deck, open a queued task to see each machine’s current eligibility. An assigned task records the host, score, available memory, CPU and slots at placement. A reason applies to the time of selection. Conditions can change before the next heartbeat.

## Why a job can stay queued

**Priority only orders eligible work.** A higher priority cannot override a worker's local project permissions or reserve more memory than the machine has. Pinning a task to a machine prevents any other machine from picking it up.

For example, if a read-only project is pinned to the laptop but the request asks for full access, Deck shows **Pinned elsewhere** on the desktop and **Access profile unavailable** on the laptop. Cancel and submit a new request with **Read only**. Retrying a cancelled task keeps its original settings.

For a light job with the default worker configuration, 1,024 MiB for the job plus a 1,024 MiB reserve requires at least 2,048 MiB of available RAM before any other reservations. The [example laptop configuration](../deploy/laptop.example.json) reserves 2,048 MiB, so that same light job needs at least 3,072 MiB available.

## Limits and reservations

- **CPU.** The default stop threshold is 85%. The latest reading is a gate. A 30-second mean reaching the limit also blocks the host until its mean stays below 75% for 20 seconds. An initial hot reading starts it blocked. A 10-second default cooldown after an outstanding offer spaces launches.
- **Memory and disk.** Available physical memory and free disk use MiB. The worker reserves capacity for the operating system. Linux memory pressure at or above 20% blocks placement when measured. A requested base commit must be present in the local checkout.
- **Temperature.** The default stop threshold is 90 °C when a reading exists. Missing temperature excludes its score component. The worker independently rejects a start at 95% CPU or 95 °C.
- **Battery.** With battery protection enabled, workloads reserving at least 3,072 MiB require confirmed external power. An unplugged laptop reporting less than 20% battery declines new work.
- **GPU.** An explicit request needs the requested backend, utilization under 90% and enough available VRAM after reservations. Ordinary CPU work can still run.
- **Slots.** Count the larger of reported active slots and coordinator reservations. Apply the lower of local and administrator limits. Offered, starting, waiting, paused and uncertain attempts occupy reservations until resolved.

| Workload | RAM in MiB | CPU in hundredths of a core | Disk in MiB |
|---|---:|---:|---:|
| Light | 1,024 | 25 | 64 |
| Standard | 2,048 | 75 | 256 |
| Browser | 3,072 | 100 | 512 |
| Heavy | 4,096 | 150 | 1,024 |
| Intensive | 6,144 | 200 | 2,048 |

Memory headroom is the smaller of measured free memory minus pending reservations and total memory minus all reservations. Subtract the configured reserve once. CPU uses the same rule with physical cores multiplied by the idle percentage. An ungranted offer and the first ten seconds after a grant count as pending. Disk subtracts the configured reserve and all active job estimates. These are admission estimates. A child process may consume more than its estimate.

## Score and tie breaks

Each term is a percentage. Use a weighted mean over available terms, round down, then add the machine preference from −20 to +20 points.

| Term | Default weight | What earns full credit |
|---|---:|---|
| Available memory | 35 | 16 GiB after reserves |
| Available CPU | 30 | Eight idle core equivalents |
| Slots | 20 | All allowed slots free |
| Temperature | 10 | At least 35 °C under the stop threshold |
| Connectivity | 5 | Consistently timely heartbeats |

The heartbeat score starts at 100 and smooths the previous value with a 10% contribution from each new interval. Intervals of six seconds or less count as timely. Temperature and CPU measurements use hardware exposed by the operating system.

Equal scores use the shorter median duration only when every tied candidate has at least three similar successes. Flux uses the newest 21 matching jobs per machine. It matches operation, provider, model, task kind, project, access, size and GPU backend. Interactive terminals are excluded. Next, a tie favors the worker that originally produced more of the requested checkpoint bytes. The worker independently checks the cached bundle before use. A cache miss falls back to Core. Remaining ties favor fewer active local jobs and finally a stable machine name.

## Workspace placement

- A portable job requires the same project alias and pairing ID. The worker must advertise workspace support, isolated worktrees and sufficient access. A receiver can start from a checkpoint without a local clone. A source capture or branch update targets the enrolled repository. T3 registration requires an explicitly configured local executable.
- Git operations do not need an agent login. Agent turns require a ready provider. A native follow-up stays with its original session. A portable handoff may use a different eligible provider and can have a lower access ceiling.
- Reserve the task estimate plus three copies of each packed input and two copies of its expanded tree, rounded up to MiB per input. A merge counts both inputs. The worker repeats capacity checks before starting. Retained files and new output sizes still affect actual free space.
- A dependent write in a combined plan waits for verified upstream checkpoints. Arzion resolves their run IDs once. A failed prerequisite blocks its descendants. Independent siblings can still finish.
- Unknown work retains its slots. Native follow-ups and refreshes that share a workspace are serialized. A local file lease provides a second check.

## Recovery

An unacknowledged offer expires after 30 seconds. A missing worker after a grant leaves the job disconnected and reserved. Restore that worker first. A manual resolution requires an administrator who has checked that the original process stopped. A retry budget of zero is the default. For failures classified safe to retry before launch, up to three automatic retries wait 10, 20 and 40 seconds. Operator retries require a failed or cancelled task.

Implementation lives in `src/scheduler.rs`, `src/model.rs`, `src/coordinator.rs` and `src/worker.rs`. See [verification results](verification.md) for tested cases.
