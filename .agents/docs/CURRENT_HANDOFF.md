# Current handoff

Start with the [plan queue](../plans/TODO.md). Read the owning plan and its TODO
before editing. Check the working tree for concurrent changes. Only the
coordinator updates the shared checklist.

## Resume on another host

- Continue from `integrate/az-foundations` in `worktrees/az-foundations`. At
  handoff the branch was local only. Neither `main` nor `origin/main` had the
  integrated result. Transfer the signed branch, not the source checkout, its
  linked worktree metadata or another owner's uncommitted release edits.
- Check `git status -sb` and `git worktree list` before creating a worktree.
  Verify the received tip against the sender and confirm `1e5ba13` is an
  ancestor. Preserve existing branches and worktrees if they differ.
- All 186 local implementation steps are complete through `a691774`. The Studio
  walkthrough closed at `1e5ba13`. Only the
  [seven qualification checks](../plans/local-deployments/TODO.md#remaining-qualification)
  remain. Changing development hosts does not authorize live tests or cutover.

## Local AZ work

The [local deployments TODO](../plans/local-deployments/TODO.md) tracks the
implementation and remaining qualification work. The framework lives in
[`lib/`](../../lib/); `az-cli`, `az-agent` and `nixbot` live directly under
[`pkgs/`](../../pkgs/). Consumers still use `ab = inputs.az.lib`. Keep the
consumer's Bash re-exec path unchanged.

- The managed repository launcher now serves SSH, boot sync and new move jobs. A
  worker restart or failed deployment command after admission preserves progress
  and requires target inspection. `job show` and `job list` distinguish the
  unconfirmed outcome. Standing controller retry policy cannot replace that job.
  Reviewed retries are limited to the pending action on the same projection.
  Resume separately to advance from rollback to closeout. Bash remains
  installed.
- Driver errors retain the selected graph and earlier outcomes. Inspect native
  state before retrying an unconfirmed change. Cold plans name unavailable
  direct prerequisites in `waiting_for`. The CLI rechecks indirect producers
  too.
- The inspection-only fold rejects competing public CNAMEs across zones without
  changing the full claims. It does not observe DNS.
- [Fleet inspection](../../pkgs/az-cli/README.md#plan-and-inspect-a-deployment)
  keeps the `unavailable` transition and reports a sanitized reason in text and
  JSON. A proxy disconnect cannot turn denied SSH authentication into a parent
  provisioning request. Preparation reports unresolved primary groups for
  retained logind users and still stops before the switch.
- Listing an empty queue leaves `jobs/jobs.lock`. Enrollment and retirement now
  lock both idle store mutexes during inspection. Records and busy locks still
  block. The offline `az-agent-generation` check passed in both directions. A
  [reviewed veto](../../pkgs/az-cli/README.md#recover-a-native-switch) can
  permit a fresh deployment, not a replay. Seventeen focused agent, supervisor
  and CLI tests passed with isolated state and synthetic transport. No live or
  release qualification.
- [Managed resume](../../pkgs/az-cli/README.md#recover-a-native-switch) now
  rejects a replaced generation or preimage under the same attempt ID. An
  unconfirmed promotion or health check does not release the candidate lease.
  Partial health output stays out of the error report. The
  [test scope](../plans/local-deployments/TODO.md#tests-and-verification)
  distinguishes synthetic SSH loss from a real two-host recovery.

## Existing CLI and framework contracts

- **Deployment recovery.** In a synthetic provider switch the agent kept the
  failed replacement held while restoring the original from a real local
  snapshot. Neither a historical release nor a successful cached job replaces
  the current grant. Quiesced backup, restore and wipe retain the exact hold
  through verification. Transitional and unknown service states block them. The
  [agent test](../../pkgs/az-agent/src/cli.rs) covers local recovery, not
  transport loss, managed rollout or live provider qualification.
- **Multi-host.**
  [One assignment](../../README.md#derive-incus-instances-and-fleet-hosts-together)
  can now generate manager instances and fleet inventory. Segments share role
  placement with endpoint and access resolution. New subnets require explicit
  grants. Incus policy can project both families from the contract. The
  [host identity notes](ARCHITECTURE.md#host-identity) describe the offline
  adapter and the granted NixOS address binding. Live controller inventory,
  fabric equivalence and moves are not qualified.
- **Resource compatibility.** The
  [state owner map](../../README.md#compare-existing-terraform-owners) retains
  native addresses outside v1. The optional Cloudflare adapter derives Worker,
  route, domain and R2 addresses from module declarations. This is declaration
  equivalence, not a no-change plan against a real backend.
  [Garage bindings](../../README.md#bind-a-garage-bucket-to-a-backup-client) use
  the caller's registry endpoint and bucket grant. Do not move the controller
  backup or substitute a different credential or repository.
- **Native Nixbot.** CI and forced-command parsing share one codec. Native
  execution children require the parent's full commit; the parent alone
  synchronizes, patches and owns cleanup. Automated moves require a verified
  switch. Check that the primary host and all additional required hosts have
  strict deployment policy; a skipped or optional host blocks the move. A
  refused historical request remains readable but cannot be dispatched. See the
  [native boundary](ARCHITECTURE.md#native-compatibility-boundary). The
  [ledger](../../pkgs/nixbot/tests/abird/TEST-DISPOSITION.md) covers 338 cases,
  not end-to-end acceptance. Restricted callers, sync, CI, moves, installed
  packaging and recovery still need separate cutover approval.
- **Framework extraction.** The
  [external consumer](../../lib/tests/external-repo.nix) exposed a dropped
  `inspectionOnly` marker. `mkFlake` now refuses that downgrade. Graph export is
  still opt-in, including with local extensions. Hosted Z qualification (E4) is
  deferred, not waived. The exporter rehearsal (E6) did not move the real NATS
  exporter out of Z.

## Remaining boundaries

- [Installed admission](../../README.md#develop-on-x86_64-linux) needs the CLI,
  agent and Nixbot from one reviewed revision on isolated Linux. Check
  restricted callers, moves and recovery separately; the adapter preflight does
  not cover them. See the
  [open gates](../plans/local-deployments/TODO.md#remaining-qualification).
- Keep the next provider baseline read-only. An actual Worker/R2 no-op needs the
  owning consumer's configuration and backend access, not more synthetic state.
  Similarly, compare actual controller and fabric assignments before attempting
  a placement change.
- The next recovery gate needs approved isolated targets. Interrupt the real
  connection during preparation, promotion and health, check writer settlement
  and external fences, and verify the dependent host cannot advance on an
  unknown result. Installed callers, consumer upgrades and service transfers
  stay separate.

## References

- [Architecture](ARCHITECTURE.md) maps public interfaces to source owners.
- [Build status](BUILD-STATUS.md) distinguishes local checks, native tests,
  release qualification and deployment.
- The [Studio walkthrough](../../README.md#quick-start) is complete. Its
  [multi-cloud design](../../README.md#the-studio-fleet) remains illustrative.
  The [roadmap](../../README.md#implementation-status-and-roadmap) separates the
  proposed fleet from today's adapters.

The installed Nixbot launcher is Bash. The Rust compatibility path does not
authorize a switch. A consumer update, live operation or release requires its
own approval and verification.
