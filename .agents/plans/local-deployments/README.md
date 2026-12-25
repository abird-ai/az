# Local deployments

Author: GPT-6.3 Astra

Owner: @pvl

Follow the [AZ roadmap](../../../README.md#implementation-status-and-roadmap)
for local execution, recovery and inspection-only route composition. Start from
the relocated component tree and the three independent packages. Keep the public
library, package names and consumer checkout contract stable.

## Decisions to revisit

- Prefer one native execution path, with Bash as the installed entry point until
  the owner approves switching callers and later removing Bash.
- Treat an interrupted switch or failed deployment command after admission as
  unconfirmed, even if the child returned an exit code. Preserve the attempt;
  require target inspection before explicit supersession. Revisit automatic
  adoption only when target receipts can prove the result for that job. Resolve
  open interruptions before downgrading to workers that ignore the marker.
- Match a failure to the job and child transaction on the actual executor.
  Operator review can resolve uncertainty, not an identity mismatch. Never infer
  failure of a compound instance step from just one sub-job.
- Match caller-supplied fields before submission, including operation payload
  and expected state. Do not reconstruct agent policy on the manager. Preserve
  unknown policy fields for full-specification comparisons. A mismatch does not
  prove the job failed. Keep historical inspection separate from execution.
- Limit a reviewed retry to one pending action on the same published projection.
  Require ordinary resume for any following action or closeout, even when the
  retry succeeds. Reject the flag on unprojected moves and already deployed
  closeouts.
- Preserve the standard activation lock across hosts. A custom controller lock
  adds a recovery guard, not a new remote path. Revisit only if the fleet needs
  a coordinated lock migration.
- Start with opt-in projections from existing assignments and native provider
  declarations. Decide on consumer adoption only after comparing actual host
  capacity, routes and backend plans. No automatic placement or state migration.
- Reserve the hard guest memory limit even for stopped or manually managed
  guests. Charge a nested controller's envelope to the parent, not its children
  twice. Do not grant CPU overcommit or infer live headroom from this check.
- Let an explicit fabric membership select its sole attached target. Require a
  target for ambiguous attachments and raw networks. Preserve existing manager
  keys and project overrides; do not infer placement from inventory names.
- Keep historical subnet grants and default DNS/TLS trust on the original
  networks. Roles follow assignment; grant new subnets explicitly. Start new
  router policies in quarantine. Review required host and uplink access with the
  physical owner before use.
- Keep Garage and the current restore workflow in place. Path-style S3 client
  settings describe a grant; verify actual backup, retention and restore before
  considering another backend, not just SDK connectivity.
- Keep hosted Z qualification separate from AZ implementation. Release,
  deployment, provider access and changes to consumer pins need their own
  approval.
- Defer Kubernetes and Quadlet. Abird platform and Phoenix belong to other
  owners.

## Decisions

- Use one compensation plan for execution and receipt checks. After partial
  preparation, defer even route-only items until the shared barrier passes.
- Keep the first brokered rollback receipt. Validate it before retry or
  continuation; never replace it to cover new writer history. A confirmed source
  job can establish deployment-first authority, not supersede an active manager
  job. Resume the pending step rather than rerunning the barrier.
- Use the evaluated rollback, not the manager's request. A deployment-first
  target start requires compensation without fabricating local preparation.
  Preserve the observed start if the published barrier is stale; refuse source
  activation rather than silently rewriting the move. Re-preparing a former
  writer still requires a fresh target lease on rollback.
- Treat prior cutover as writer history during rollback, not as an instruction
  to replay preparation. Recheck the jobs even when rollback is pending. Keep
  the durable child attempt and its error; a preparation receipt alone does not
  prove that the target started.
- Keep the agent protocol. On a failed job lookup, confirm absence by ID in the
  complete job list, not by matching error text. Check every target before
  changing direction. Never adopt a subset or let a failed job excuse an
  unreadable one.
- Accept retained service stop evidence only from a successful status job that
  required inactive services. Keep weaker historical observations inspectable
  without granting them activation authority.
- Derive transfer admission from the planned operations, not the action name.
  Preparation after a target start copies back; rollback before a target start
  does not copy. Keep declaration checks independent of broker admission.
- Do not infer the endpoint resource from the route executor. Preserve explicit
  overrides and select the exact Incus endpoint even when controllers coincide.
  Missing optional instance routes remain no-ops.
- Use the [existing graph](../../../pkgs/az-cli/src/fleet/graph.rs) for files
  and flakes. Selection, grants and backend admission stay separate. Trace
  downstream impact from the requested roots only, not their prerequisites:
  sharing a producer does not make two consumers depend on each other.
- Resolve desired systems and package outputs from flake metadata, not execution
  drivers. Select one package output per target, independently of the names
  exported to consumers. Saved host observations apply only to NixOS. Trace hard
  blockers through package targets without replacing host observations.
- Preserve progress when a driver stops. A failure before a mutation and a
  change without verification call for different recovery decisions. Report what
  was observed, not live values, provider output or a reusable approval.
- Explain which hard prerequisites block a cold plan or a stopped run. An
  ordering edge isn't a readiness check. Don't plan a consumer against missing
  or stale inputs.
- Resolve PostgreSQL clients from the allocation's registry and the original
  service names, before HBA combines sources sharing an address. Ownership and
  cluster-wide access do not grant application admission. Keep the deployment
  target's `connect` grant separate from those service checks.
- Keep a public CNAME exclusive across parent and delegated zones. Pair HTTPS
  and DNS claims only for a same-domain gateway; preserve explicit aliases. Host
  gateways use activation dependencies, not synthetic Terraform outputs. Resolve
  private listeners for the requesting service without replacing the public
  name. Check a named mount's effective policy independently of whole-site
  access and the route grant. Do not infer live authentication or DNS authority.
- Test cutover and rollback on an isolated agent with synthetic units and real
  temporary data. Cache job outcomes, not authorization. Keep the failed
  provider isolated during recovery. Confirm the service state, not just the
  exit code, and prevent release until data verification finishes.
- Compare Incus assignments and Terraform state owners as declarations, not live
  observations. Keep provider identity distinct from the NixOS target. Preserve
  ordinary v1 inputs, source state boundaries and opt-in inspection.
- Keep native CI, forced commands and checkout handoff consistent. No installed
  caller switch. Check the public library from a separate consumer fixture.
- Exercise the CLI with disposable projects and stubbed drivers. No consumer
  changes, provider access, managed cutover or deployment. Keep the
  [Studio design](../studio-fleet/README.md) separate from supported runtimes.
