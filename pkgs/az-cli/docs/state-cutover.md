# AZ state ownership and recovery

Current AZ does not relocate journals, import predecessor jobs or select a
fallback authority. Recover older data with its matching software, manifest and
storage bindings under exclusion. Never relabel a record to make the current
reader accept it.

## Fresh preview state

- Agent: `/var/lib/az/agent`, backups under `backups/` unless explicitly bound.
- Controller: `/var/lib/az/workflow`, owned by its service account. Keep the
  shared parent root-controlled. The managed Git checkout is separate.
- Standalone: `$XDG_STATE_HOME/abird/az/workflow`. Unset or empty XDG uses
  `$HOME/.local/state`. Require an absolute base. This is user state, **not**
  scoped to the current checkout.
- Local runs: `.agents/runs/NAME/az` in the invoking checkout. Only `--local`
  also selects no-push publication.

On first enablement, tmpfiles provisions system roots on trusted mounted
storage. Missing installed state is not a fresh install. Check mounts and
bindings; never recreate a missing journal to get past admission. A conflicting
default, including a dangling link, blocks implicit selection. A fresh journal
cannot deduplicate previous submissions.

## Move an idle NixOS agent online

1. First deploy a relocation-aware agent **at the existing path**. It publishes
   `/etc/az/agent/state-directory`. Keep that system for reversal. Pause
   submissions, direct writers and other deployments. Resolve any unsettled
   activation before continuing.
2. Build the same host with only `services.abird.az-agent.stateDirectory`
   changed. Keep the default relative `backups/` or the same external backup
   root. The destination must be absent and on the same filesystem.
3. On the target host, run the reviewed `az` CLI with the new system closure:

   ```sh
   sudo az agent relocate "$new_system"
   ```

   If `az` is not installed, build the CLI from the reviewed checkout as your
   normal user and use its absolute path. The agent module does not install the
   operator toolchain.

   ```sh
   cli=$(nix build --no-write-lock-file --no-link --print-out-paths .#az-cli)
   sudo "$cli/bin/az" agent relocate "$new_system"
   ```

The command stops the watchers and retry timer, refuses running or queued
workers, and locks the directory and existing mutexes. Both desired-state lists
must be empty. Only empty directories and idle lock files may move; do not
delete records to make a host eligible. It renames once, switches NixOS, resumes
the watchers, updates the system profile and boot selection, and prints agent
status. No reboot. Normal deployments never relocate state.

- A rejected pre-switch check returns the directory and watchers to the old
  system. After partial activation, inspect `/run/current-system`, the system
  profile, `/etc/az/agent/state-directory` and both paths before recovery. Do
  not reboot or retry blindly.
- To reverse while still idle, pass the previous system to the same command.
  Never boot or switch directly to a generation bound to the old path.
- This is local maintenance, not a fleet deployment receipt. It does not move
  controller journals or migrate retained agent data.

## Retained authorities

- Stop new submissions and exclude competing writers and boot routes. Drain
  accepted work with its original owner. Review pending effects, holds, child
  journals, publication recovery, backup references and external payloads before
  any change. An empty transaction list does not establish an empty authority.
- Keep the entire authority pinned until restore and reversal are qualified. A
  profile rollback alone does not restore matching state. Do not move in-tree
  backups, rewrite absolute paths or use a historical seal after new writes.
  Preserve application data, private build stores and GC roots.
- Use a separate cache for AZ offline installs. Keep original media together
  with the release that produced it. Do not merge manifest trees.

## Repository registrations and locks

AZ owns generated hosts through `hosts/<host>/.az.json` and paired
`# az:<host>:begin` / `# az:<host>:end` blocks. A retired ownership claim is not
an unowned host. The consumer's projection catalog is separate from the journal.

Linked checkouts share one `az-publication.lock` in the Git common directory,
not the private gitdir. The old lock name vetoes publication. Leave the lock
alone during journal changes. Before a separate turnover, exclude holders,
pre-opened waiters, old launchers and rollback routes across every checkout.
Preserve the inode. An idle or absent lock does not prove exclusion.

## Incus recovery

- AZ requires the recorded `az` identity on move and backup policies and on
  migration and control requests. Preserve the exact source tuple, snapshots,
  endpoints and reverse-copy evidence. Use the original generation for
  unversioned jobs; do not regenerate their intent.
- Even forced refresh refuses incomplete, mixed, inherited or retired ownership.
  Write the three `user.az.source-*` keys together and verify the resulting
  instance.
- On Incus 7.7 a new target copies the named snapshot. Refresh an existing
  target from the instance with `--instance-only`, preserving safety snapshots.
  Strict live seed refresh and stateful VM final refresh are unsupported.
