# Verification for Arzion 0.4.0

These checks describe the 0.4.0 release on Windows 11 and Ubuntu 24.04. The desktop ran Core and Forge. The laptop ran a second Forge. Physical tests used separate identities, ports and disposable Git repositories. The Rust sources and embedded browser client are the same as in the release under test.

## What was exercised

| Requirement | Method and observed result |
|---|---|
| Native tests | Windows 11 x64 passed 16 unit and 16 integration tests. The physical Ubuntu 24.04 x64 laptop independently passed the same 16 and 16 using Linux binaries. No ignored cases. |
| Static checks | Rust formatting and Clippy with warnings denied passed for the native code and WebAssembly browser client. The checked-in WebAssembly matched the generated build. |
| Desktop to laptop | A Windows source with staged edits, unstaged changes, an ignored file, earlier private history and a binary exceeding 1 MiB was captured in an isolated queue. The Ubuntu checkout contained the selected working files. The ignored file stayed local. |
| Laptop to desktop and back | Used the release CLI to pair an Ubuntu Git source with a Windows receiver and the T3 option while both workers ran. Both reloaded the new project while idle. Repeat pairing was idempotent and a conflicting ID failed. Windows received saved edits, made a new change and returned a verified checkpoint to an Ubuntu branch. The original Ubuntu HEAD, index, working edits and status matched their starting values. |
| Branches and conflicts | The two physical workers changed the same file and each added a separate file. Manual resolution preserved both additions. The published tree matched the selected checkpoint. A stale revision failed, replay of an old answer was refused, and branch rename preserved the expected commit. The original Windows checkout and index were unchanged. |
| Divergence and recovery | Automated cases rejoined a separately advanced branch at its last shared tree. Cancelling a paired task or a native follow-up allowed saved files to be recovered from the correct workspace without rerunning the provider. A failed file scan withheld the patch and kept files locally. |
| Interrupted transfers | Interrupted a multi-chunk upload after Core committed the first chunk but before its acknowledgement reached Forge. Restarting both processes resumed at byte 1,048,576 in the same attempt. A separate interrupted download resumed from the same offset. The progress stream reached completed. |
| Access checks | A dashboard operator and administrator were both denied direct worker-only transfer access. A wrong worker, unrelated checkpoint and expired grant failed. Operator and administrator plan permissions were checked separately. Tests covered credential revocation, ticket reuse and stale answers. |
| Scheduling | Automated cases verified readiness, reservations, matching projects, resource limits, recovery from saturation, cooldown and comparable history. An approved parallel plan placed one independent step on each physical machine. |
| Collaboration | Deterministic provider fixtures on the real computers executed two independent writes. A merge task combined the files for a dependent agent. The dependent agent added a third file. The read-only final review saw all three. Publication matched the combined tree. Duplicate approval did not create a second plan. |
| Live Codex | Two short Windows read-only turns retained the same native session and recalled a marker. In a separate two-machine run Codex 0.180.0 on Windows used its app-server to create one isolated file. Ubuntu Codex used a different session, received the edit and replied using the earlier answer and an independently read file. The harness verified the file bytes and original Git state. |
| Other providers | Local protocol fixtures exercised questions, approval, denial, cancellation, failure and terminal outcomes. No live Claude or OpenCode prompt was sent for this release. |
| T3 Code | Verified desktop signature, CLI v0.1.18, registered starter and local-only listener. The real CLI registered a private test workspace. A controlled write within that folder came back through Deck’s Capture edits. No live T3 model or GUI editing session was required. |
| Release packages | Unpacked the Windows ZIP and Ubuntu tarball on their target machines, verified manifests and installed binary equality, and launched clean isolated normal and simulation queues. CLI help, login page, web manifest, wordmark, browser module and legacy CSS URL passed. The source list and release materials were checked for credentials and machine-specific paths. |

For the physical tests, a separate Core ran on loopback with private SSH forwarding. The laptop-first round trip used Tailscale. The installed workers communicated over private HTTPS. No real project or deployment credential is included in this repository.

## Browser checks

Chrome ran the operator and administrator workflows against a disposable 0.4.0 installation. The run verified checkpoint selection, dirty capture controls, worktree creation, file filtering, an unsent note surviving updates, review note lifecycle, manual conflict resolution, T3 registration, edit capture, comparison, apply, rename, task handoff and integrated plan approval. A newly eligible review source appeared without reloading. The test recorded 33 successful stream connections across navigations. The main workspaces page had no horizontal page overflow in the measured widths from 320 to 1920 pixels.

The deployed browser checks covered sign-in, machine selection, navigation, permissions, a live stream, session cookies and logout. Chromium viewports included 320, 390, 1366, 1440 and 1920 pixels. An Ubuntu browser also signed in over private HTTPS with its own one-use ticket.

## What you can reproduce

Use the build and fixture commands in [Operations](operations.md). Unit tests cover protocol validation, eligibility, transfer integrity and data compatibility. Process scenarios are in `tests/recovery.rs` and `tests/support/development.rs`. The physical cross-machine, live provider and production browser checks used separate local harnesses. Their device-specific provisioning and credentials are excluded from the source package.

The [demo](../README.md#try-the-scheduler) exercises the queue and UI using two synthetic workers. Both report the OS that runs the demo. The simulated laptop takes the default task while the desktop exceeds the CPU threshold. A successful demo ends with **Simulated completion**. This checks placement and progress without checking your provider login.

## Limits of the evidence

The original release tests did not include a full cold boot after upgrade, a physical phone, off-site connectivity, a live T3 agent, an interactive live provider approval or sustained load. Checkpoint storage has no automatic purge. See [Security](../SECURITY.md) for the trust and storage boundaries.
