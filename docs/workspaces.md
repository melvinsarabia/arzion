# Working across two computers

Before pairing a project, [start the coordinator and workers](../PROJECT.md) and check **Machines** in Deck. Start with a disposable repository. The `scratch` project accepts read-only tasks and requires no pairing.

## Pair a project once

Decide which repository to use and give it a short name. The examples use `atlas`. Choose a new name of up to 64 letters, digits, hyphens or underscores. The Git repository must have a first commit. Check the files for credentials, customer data and other material you do not want to send to the other computer or a provider.

Pairing enables workspace writes in isolated worktrees and managed branch operations for the named project. An administrator or operator can request these actions. Each worker still enforces its own limits. Pairing does not enable a terminal or full access. These commands run locally on each machine so a browser cannot enroll an arbitrary directory.

**When your code is on the laptop**

1. In a terminal at the root of your Ubuntu repository, run `arzion pair laptop atlas .`
2. Copy the pairing ID it prints. On the desktop, open a fresh PowerShell window and run `arzion pair desktop atlas --receive PAIRING_ID`. Replace `PAIRING_ID` with the ID from step 1.
3. In **Workspaces**, look for **atlas** and both machines. An idle worker picks up the configuration automatically. The desktop can now run jobs from a laptop checkpoint without a separate clone.

**When your code is on the desktop**

1. At the root of the Windows repository, run `arzion pair desktop atlas .`.
2. On the laptop, run `arzion pair laptop atlas --receive PAIRING_ID` with the returned ID.
3. In **Workspaces**, open **Capture from desktop**.

If the second machine has its own clone, run its pairing command at the clone root and substitute `. PAIRING_ID` for `--receive PAIRING_ID`. Both roots can then supply snapshots. Applying a checkpoint to a clone requires the matching original commit and tree there.

T3 Code is optional. To enable it on Windows, add `--t3` to the desktop command during setup or repeat the same pairing with that option later. An absolute CLI path can follow `--t3` for a custom installation. Repeating matching settings reuses the ID. A different root, pairing ID or existing local-only alias is rejected.

## Send a task to the less busy computer

1. In **Workspaces**, choose the project and **Capture from** the source machine. Capture the current commit or select a named branch.
2. For unfinished work on the current checkout, select **Include saved edits and untracked files on the current checkout**. Save your editor buffers first. The snapshot records file contents on disk. It leaves the original Git index and separate staged state on that computer. Ignored untracked files stay local. A tracked file can still be included even if an ignore rule matches it.
3. Choose **Capture checkpoint**. Open the completed result, check the revision and files, then choose **Start agent**. You can also choose a recent checkpoint from **New task → Project**. A local project selection by itself refers to that machine’s checkout.
4. Choose **Codex**, describe the work and how to verify it, and choose **Workspace write** for edits. Leave **Automatic · Arzion Flux** selected or pick a machine explicitly. A pinned task waits if that machine is unavailable.
5. Open **Task queue** or **Running agents**. The task shows the selected host and reason, current output and requests for input. You can close the browser. Return to the same task from either computer.

A checkpoint is a saved version of the files. It remains available on Core after the source computer disconnects. The next worker verifies the transfer and prepares a private Git worktree. A successful paired write saves its result for review. Subsequent changes on the original computer require another capture. Neither browser typing nor unsaved editor buffers are mirrored.

## Continue a conversation

| Choose | What the next agent gets |
|---|---|
| **Send follow-up** | The same provider session, original computer and retained workspace when the provider supports resumption |
| **Hand off task** | A fresh provider session, excerpts from up to twelve recent turns and open notes. On a paired project it can start from the verified checkpoint on another worker |
| **Recover saved edits** | A checkpoint made from the retained files of an eligible stopped attempt. Then choose **Hand off saved edits** to continue |
| **Start agent with review** | The selected files and feedback from a comparison |

A handoff waits for the prior attempt to stop. For ongoing work, finish the turn or cancel it, confirm the status, then recover any saved changes. Select the other machine to force a move. The new turn cannot increase the prior access level. Each provider uses the receiving computer’s own login. Session secrets, pending approvals and running processes stay on the original host. Context is bounded, so put essential next steps in the prompt or a review note.

## Work in T3 Code

Choose **Open in T3 Code → Add to T3 Code** on a checkpoint. Arzion creates a separate worktree on the configured computer and registers that folder with T3 Code. If the desktop app is running, Arzion asks it to open the folder. Otherwise open **T3 Code (Beta)** and select the registered project. Deck on the laptop can target a Windows worker that has the T3 CLI installed.

Save your changes. Let the editor or local agent finish writing. In **Workspaces → Worktrees**, find that worktree, choose **Capture edits**, then review or send the resulting checkpoint to the other machine. T3 Code uses its own provider sessions and permissions. Deck tracks the transferred files and Arzion tasks. It does not import T3 chat history. See [Integration choices](integrations.md).

## Review changes and bring them back

- **Review changes** shows the recorded diff. Use the file selector and line controls to add a note. **Resolve** closes it and **Reopen** makes it active again. Open notes follow a related checkpoint task or handoff. Notes are feedback, so check them before applying.
- **Compare changes** compares two checkpoints. For a large or binary change inspect the actual worktree too. A clipped text preview is only part of the file.
- **Create worktree** makes a separate branch for editing or investigation. Choose different names for parallel efforts. For a common base, start both from the same checkpoint.
- **Merge checkpoints** treats the selected checkpoint as **Current** and the second one as **Incoming**. Git combines their changes in an isolated worktree. A conflict pauses the task on that file. Inspect both versions and **Common base**. Choose a side, a deletion when offered, or edit the complete **Resolved file** and choose **Use edited file**. Repeat for each conflicting path. Large or binary conflicts allow side selection. Review the resulting checkpoint before applying it.
- **Apply on … → Create branch** writes the exact reviewed tree as a local commit based on the original revision. Enter `feature/sidebar` to create `arzion/feature/sidebar`. The working branch, index and uncommitted files stay in place. Nothing is pushed. Test and merge the managed branch into your usual branch through your normal Git workflow.
- **Update branch** advances an unchanged, unused managed branch whose current tree belongs to the checkpoint history. **Branches → Rename branch** changes an unused managed branch name. Both recheck the expected revision. If a branch moved, refresh. If it has separate edits, use **Bring in branch changes** on a related checkpoint, capture the newer branch and merge the versions before applying again. An unrelated branch needs its own capture.

## Assign a team of agents

Choose a checkpoint and **Propose a plan**. Name the desired result, independent tasks and checks. Review the proposed dependencies for up to eight steps. **Approve tasks and final review** creates the tasks and dependent read-only review. An administrator can choose **Approve writes and combine branches** for a paired plan.

With branch integration, independent agents work in separate checkouts. Arzion schedules merges of their actual checkpoint files for dependent steps and the final review. Resolve conflicts as they arrive. Inspect the combined checkpoint and tests before applying it. The reviewer gives feedback. Publication is a separate action.

## If work stops

| Symptom | What to do |
|---|---|
| Queued | Open the task for the scheduling reason. Check **Machines**, the selected project, provider sign-in, available disk and local limits. |
| Needs input | Check the proposed action, host and target. Answer the current question once. Questions expire after 15 minutes. An expired answer cannot approve a later action. |
| Disconnected | Restore the original machine and Tailscale. A granted task may still be running. The administrator should use **Resolve disconnected attempt** only after verifying that the old process stopped. |
| Transfer interrupted | Leave the task in place. The worker resumes a partial transfer from its saved offset and verifies the finished bundle. |
| Saved edits did not transfer | Check the task’s error and the retained worktree on the original machine. Remove sensitive or unsupported content before capturing again. |
| Lost browser session | Reopen **Arzion** from the app menu. A Core restart invalidates browser sessions while keeping the queue. |

## Transfer and storage limits

The transfer contains the selected tree and its private checkpoint ancestry. It excludes the original repository history, remotes, hooks and provider credentials. It can include earlier versions of files captured in that lineage. The secret checks are incomplete by nature. Review what you capture.

The current limits are 256 MiB per bundle, 1 GiB expanded content, 100,000 files, 512 synthetic commits and 1 MiB transfer chunks. Manual conflict text is bounded to 48 KiB with room needed for form encoding. Links, submodules, Git LFS pointers, unsafe paths and names that collide on the other platform can prevent a transfer. Files and recovery records are retained on disk. Monitor free space, especially on the laptop.

See [Operations](operations.md) for backups, [Security](../SECURITY.md) for access and local trust, and [Acceptance results](verification.md) for what was tested.
