# Access and recovery in Arzion

Arzion is a personal cluster. Enrolled dashboard operators share the same task list, conversations, output, logs and diffs. Give operator access only to someone who may read all of that data. The service does not provide separate tenant workspaces.

## Network

Arzion Core listens on IPv4 loopback. The reference setup uses Tailscale Serve to reach that address over private HTTPS. The application compares the request host to its loopback address or configured HTTPS origin. Browser POSTs require the matching Origin. Device API calls use bearer credentials. Client redirects and proxy discovery are disabled for Arzion’s native API requests.

Set the private HTTPS origin to the exact address used by your Tailscale clients. The origin check alone cannot make a server private. Keep the coordinator off public interfaces. Each Arzion Forge initiates its connection to Core. Day-to-day commands do not depend on an SSH session.

Tailscale describes who can access a shared service in its [Serve documentation](https://tailscale.com/docs/features/tailscale-serve). Issuing an HTTPS certificate can reveal the machine name in public certificate transparency records. See [Tailscale HTTPS certificates](https://tailscale.com/docs/how-to/set-up-https-certificates).

## Credentials

| Identity | Allowed actions |
|---|---|
| Administrator | View all jobs, submit work, change scheduling policy, manage trusted full-access tasks, approve write delegation and resolve disconnected attempts |
| Operator | View cluster data, submit permitted read or workspace-write tasks, manage paired checkpoints and local Arzion branches, answer ordinary requests and approve read-only plan expansion |
| Worker | Poll as its own enrolled machine, return assigned updates and transfer only granted inputs and outputs. No dashboard or general task API access |

Enrollment and revocation use the CLI with filesystem access to the coordinator’s private directory. The administrator key must stay there. Provision a separate operator key for each additional personal device and a distinct worker key for each machine. Keep their contents out of command-line arguments, logs and screenshots. See the [setup guide](PROJECT.md).

- New keys use two random UUIDs. The identity registry stores SHA-256 digests. The generated key files contain actual credentials. The software does not encrypt them at rest. Unix creation modes are 0700 for private directories and 0600 for secret files. On Windows, protect the installation with user-profile ACLs.
- Launchers exchange the local operator or administrator credential for a one-use, 90-second ticket. Only the ticket goes into the browser fragment. Deck clears the fragment and sends the ticket in a same-origin form. After login the server issues an HttpOnly, SameSite Strict cookie with a 24-hour lifetime. The HTTPS cookie also has Secure. Sessions live in memory, with a limit of 128 simultaneous sessions.
- The current cookie takes priority over an older browser cookie. Signing in expires the old cookie. A restart clears browser sessions and tickets. Reopen the app from the Start menu or Ubuntu application menu. Device keys remain valid.
- Signing out invalidates the server session. Changing or removing an enrolled device entry invalidates its existing sessions and outstanding tickets on subsequent requests. Revoking a worker stops further polling by that identity. A disconnected process can continue locally. Check the original machine before releasing a reservation.
- The setup guide uses file-based enrollment. An environment-only registry is also supported for tests. In that mode, change the registry and restart. Do not put real keys in repository configuration.

## What runs locally

Forge validates the requested project, access level, provider and resource requirements on the target computer. The default scratch project only accepts read-only jobs. A write-enabled project requires worktree isolation. Full access needs both an administrator task and a trusted local checkout. Terminals also require the local terminal option. Hooks execute as the local user. Treat every configured executable and hook as trusted code.

Codex read-only jobs explicitly request the read-only sandbox and ignore the user configuration. Workspace writes use app-server and check the returned approval and sandbox settings. Claude Code uses restricted tools for read and write profiles. The OpenCode adapter requests its plan agent with a read-only tool allowlist. Provider logins remain on each machine. Prompts and context used by a provider can still leave that machine under the provider’s own account and data policies.

Arzion strips its own current and legacy environment variables from spawned tools. Other normal login environment variables can remain. Provider controls and worktrees have limits. Use a separate OS account or stronger containment for untrusted projects. Neither a private network nor a Git worktree isolates malicious code.

## Paired projects

Local enrollment binds a project name, a pairing ID and a machine policy. A pairing ID identifies an association. A worker still needs its own registered credential and an active grant. Dashboard requests cannot select an arbitrary directory or executable. Operators and administrators can create and advance managed branches on enabled projects. Only the administrator can delegate a plan with write access. Only pair projects that every enrolled operator and administrator is allowed to access.

A checkpoint contains a complete selected Git tree and its synthetic history. Earlier selected content can remain in that history even after a file is removed from the latest version. Treat the Core checkpoint directory, worker bundles, provider sessions, temporary indexes and isolated worktrees as confidential. The application uses filesystem protection and the configured transport. It does not independently encrypt stored source.

The default capture uses committed files. The saved-files option uses current disk contents and non-ignored untracked files. Tracked files remain eligible even if an ignore pattern later matches them. Common private names, key material, recognized token patterns, unsupported file types and non-portable paths are rejected during packaging. A failure retains the workspace locally. These checks cannot detect every secret. Review the project before enrolling it and after changing its contents. Never use production secrets in an agent workspace.

Forge verifies bundle length and SHA-256, Git object identity, synthetic parent history and file bounds before accepting a checkpoint into a worktree. Transfer requests are bound to a live attempt and enrolled worker. A source UUID alone cannot fetch a bundle. Git publication uses a verified tree, an expected branch revision and the managed branch prefix. A branch in use by another worktree is refused. Avoid concurrent local branch operations during an apply or rename.

Worktrees separate edits. They do not provide operating system isolation for executable code. Hooks, tests, build scripts, editor extensions and model tools can access resources allowed to the signed-in account. A T3 workspace uses T3 Code’s own permission settings. Arzion never accepts a previous approval as authority for a new session.

## Approval, storage and incident handling

Questions carry a unique ID and expiration. An action must name the outstanding question. Stale, duplicate and cancelled answers are rejected. Full-access task controls require the administrator. Resolve a disconnected task only after checking the original process. Repeating external actions can cause real side effects.

The database contains prompts, results, logs, answers, placement details and audit events. Worker journals, provider sessions, worktrees and backup copies may contain source code. Output redaction catches common credential forms but cannot recognize every secret. Avoid secrets in prompts, replies and terminals. Protect backups with the same care as the live installation. No automatic data-retention purge is enabled.

If a device is lost, revoke that identity from the coordinator directory and remove or disable the device in your private network. Check for outstanding attempts on that machine. For a replacement, enroll a new identity and transfer its key using a trusted channel. The CLI will not overwrite an existing key file or revoke the built-in administrator. Suspected administrator key exposure requires a controlled local credential replacement and a coordinator restart.
