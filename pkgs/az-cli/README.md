# az-cli

`az-cli` provides `az`, the standalone Rust control plane for host inventory,
native SSH, service operations, durable `az-agent` jobs, and crash-resumable
service, whole-host, or instance moves.

```sh
nix run .#az -- --help          # run from this repository without installing
nix build .#az-cli              # build the package
az host list                    # use the installed command
az fleet --help
```

Azure CLI also installs `az`. Use `nix run .#az -- …` or the explicit package
path to avoid a PATH collision. Configure the controller under
`services.abird.az`. See [Native configuration](#native-configuration) for
public `AZ_*` settings.

Controller dispatch, reconcile and closeout use `/etc/az/controller` and its
bound repository, inventory, journal and publication branch, not a public `az`
on PATH. Publication uses inventory `config.projectionBranch`; an explicit
conflicting branch is rejected. Older inventories require an explicit branch for
publication. Local-only publication uses the actual local checkout branch. New
fixed worker declarations bind the package's `libexec/az`. Owned runtime
generations use the matching `libexec/libaz-nix.so` ABI4 adapter; earlier
generations retain their original library and readers. Keep a provisioned
executor on its exact qualified generation, worker and policy. Never redirect a
retained declaration to a new executable.

## Workflow authority

The controller owns the journal for `host|service|resource|instance move`,
`resource hold set|clear` and all `transaction` commands. With no overrides,
they dispatch to the configured controller. A config or state path (flag or
environment) alone is rejected, even for `list` or `--dry`. Select the authority
with `--controller` or `AZ_CONTROLLER` and keep using it on subsequent commands:

```sh
az --controller local --state-dir /some/journal transaction list
az --controller ci --state-dir rehearsal transaction list
```

`--controller local` selects the invoking machine, not a no-push policy. For a
remote controller the optional state path is a safe relative child of its
installed root. Do not pass `--config` with a remote controller: the caller
routes SSH using its checkout's inventory and the controller uses its installed
config. Direct commands such as `host list`, `service status mail --host target`
and `fleet` keep their own config semantics. Backup commands remain local to
their journal owner; a remote `--controller` is rejected, not silently ignored.
Run them on the owning host, using `--controller local` and the bound state
directory when appropriate.

A non-dry transaction resume may continue a retained publication operation. It
can forward the operator's agent after the normal publication admission; the
retained operation determines whether it actually publishes. Reads and dry runs
do not forward the agent. Local executable overrides are never transmitted to a
remote controller.

A repeated service move reuses its retained exact resource bindings. A supplied
`--stack` constrains the retained scope/owner identity without resolving current
placement again; if that identity cannot be verified, use the exact retained
`--scope` or `transaction resume`. Repository-backed service queries require the
exact binding contract in the selected checkout.

Installed controllers default to `/var/lib/az/workflow` and installed agents to
`/var/lib/az/agent` with backups under `backups/`. To move an idle local agent,
use
[`az agent relocate NEW_SYSTEM`](docs/state-cutover.md#move-an-idle-nixos-agent-online).
Keep retained state explicitly bound. Standalone state defaults to
`$XDG_STATE_HOME/abird/az/workflow` (under `$HOME/.local/state` when unset or
empty). `AZ_STATE_DIR` selects the same path as `--state-dir`, not a different
root. The caller's `$XDG_STATE_HOME/abird/az/fleet` and private
`/var/lib/az/capture` are separate from workflow state. Implicit workflow
defaults refuse any legacy peer. Nothing auto-migrates. See
[state ownership and recovery](docs/state-cutover.md).

Every mutation is accepted and persisted by the selected host agent before it
runs. The manager then polls the immutable job ID. Reconnecting after an SSH
failure submits or queries the same specification; it cannot create a second
mutation.

Active transaction journals use schema 2 and persist lifecycle state, data
authority, command plans, publication mode, and projection authority explicitly.
The manager does not infer omitted fields from old records. Terminal records
retained only for audit belong in the sibling `workflow-transaction-archive`
directory, which is outside the active store and is never listed or resumed.

For an ad hoc repository-local run, `--local-run NAME` is shorthand for local
execution with state at `.agents/runs/NAME/az`. It is intentionally incompatible
with both `--controller` and `--state-dir`; run names are bounded, path-safe
identifiers and temporary run contents are ignored by Git. Linked checkouts have
independent journals but share Git-common `az-publication.lock`. Neither
`--local-run local` nor `--controller local` selects no-push publication.

Global `--local` is the complete no-push lifecycle mode. Use it instead of a
remote controller or `--state-dir`. It always uses the invoking repository
checkout, its current branch, and the journal at `.agents/runs/local/az`; it
never dispatches to a controller, creates a controller-owned publication
checkout, performs a push preflight, pushes, or verifies a remote ref.
Projection and closeout commits are created directly in the clean invoking
checkout. Any Nixbot workflow step runs synchronously from that checkout at its
exact committed `HEAD`, with logs attached to the local terminal and outcomes
retained only in the local manager journal. Local phase commits also retain an
explicit controller-reconcile exclusion, so deploying a local commit cannot
cause the controller to adopt the invoking journal.

### Controller SSH trust

When AZ forwards an SSH agent for publication or recovery, the controller **and
each inventory jump host** require configured `knownHosts`. OpenSSH checks the
actual target and port against those keys. Only the final SSH session gets the
agent. A first-contact key is not a pin. Missing trust stops dispatch; a
rejected key is never retried with weaker checking.

Declare each `instance.sshHostPublicKey` in the infrastructure stack. The
consumer's `hosts/nixbot.nix` can derive the `knownHosts` entry from the
instance name, management address and public key. Verify replacements through
the trusted parent and guest consoles before updating the stack.

Use a direct route or named `proxyJump` hops without custom SSH options. Each
additional jump in a local override needs its own verified key. Opaque
`proxyCommand` routes cannot forward the agent. A successful
`az transaction list` only verifies read access.

The controller repository mirror is intentionally read-only. Its dedicated
Nixbot identity performs fetches and boot/deploy-time mirror refreshes, but can
never publish. An explicit operator-dispatched phase command temporarily
forwards the operator's existing SSH agent for commit signing and the
fast-forward push. The controller stores no write-capable repository key.
Signing and push access are separate: the Git host still authorizes the push.
Failure of either stops the command before runtime handoff.

## Migration commands and states

```text
source_active --move--> moved --prepare--> prepared --run--> target_active
                                      ^                 |
                                      |---- prepare ----|

prepared or target_active --close--> closing_complete|closing_rollback
                                      --deployed closeout--> closed
```

- `move` validates source placement, agent, resource, data paths and readiness;
  validates the declared target or its provisioning route; publishes the seeded
  projection; holds the target; and performs a verified warm seed while source
  remains active.
- `prepare` holds both writers and creates a verified checkpoint. Before the
  first run it copies source to target. After target has run, it backs up target
  and synchronizes target back to source, preserving the newest authority.
- `run` publishes target-active placement, activates and verifies target, and
  applies and verifies routing while source remains held for recovery.
- `close` selects completion after a successful current run, otherwise rollback.
  `--complete`/`-c` and `--rollback`/`-r` persist an explicit direction without
  bypassing safety. `--complete --force` is break glass for an already-published
  target-active projection: it verifies exact holds, source inactivity, target
  readiness and routing, then records the missing run evidence. Rollback
  performs reverse synchronization when target may have written. Close first
  folds placement into `config/<family>/placements/<service>.nix` and retains
  the temporary move in an adoption phase with the exact terminal lease
  contract. After that revision deploys successfully, it commits and deploys a
  clean stable revision with the move removed. Only successful cleanup
  deployment may release the inactive-side hold and archive the journal. In
  normal mode both revisions use exact revision-bound durable controller Nixbot
  jobs. In `--local` mode they deploy from the invoking checkout without a push
  or controller-owned journal.

Each command snapshots an ordered, versioned step plan in the transaction
journal. Completed steps are adopted, ambiguous jobs are reconciled by exact ID,
and explicitly repeating `run` gives confirmed terminal failures durable
successor attempt IDs. Unconfirmed deployment outcomes require review.
`transaction resume` is a generic recovery convenience; commands reconcile their
own incomplete executions.

Mutating workflow commands execute by default. Use `--dry` (alias `--dry-run`)
to validate without writing the journal or changing hosts. For fleet inspection
use `az fleet plan`; a dry deployment still builds.

## Output

Human-readable output is the default. Interactive terminals update the active
step in place; redirected output and systemd journals receive the same events as
stable lines without terminal control sequences. Completed steps stay visible,
and the final summary reports the durable state and safe next command.

Every public command has an explicit output contract. Structured inspection,
collection, action, fleet, workflow, backup, and job commands use the same
visual grammar while retaining their own domain states. Read-only inspection
shows facts without a success glyph. Actions distinguish completed,
accepted/running, already-satisfied, failed, and dry-run outcomes; durable job
submission is never presented as completion until the retained job is terminally
successful. Repository lifecycle operations, direct service/unit/resource
actions, wipes, backups, and instance synchronization expose timed transient
steps without pretending those operations belong to the durable move transaction
state machine.

Seed, final-transfer, reverse-transfer, and backup copy steps show the transfer
stage, engine, percentage, copied and total bytes, average throughput, estimated
time remaining, entry counts, and agent detail whenever the retained job
provides those fields. Warm seed therefore remains observable while the source
continues serving traffic:

```text
Warm seed service-move-20260826

✓ Validate endpoints, resources, routes, and job policy  0.8s
● Copy live source data to held target  Copying · rsync · 63% · 18 GiB / 29 GiB · 112 MiB/s · 1m 37s left · 84,201/132,440 entries
```

Use global `--json` for one stable machine-readable JSON document on stdout.
JSON mode suppresses human progress rendering; command and step status,
attempts, evidence, and failures remain in the final document. Controller
dispatch forwards the selected mode, while manager-to-agent calls continue to
use their private JSON protocol independently.

Logs are an intentional streaming contract: use their `--output text|json`
option for text or JSONL snapshots and follow streams. Interactive `host ssh`
and `host exec` are byte-transparent passthrough contracts. Global `--json` is
rejected for these streaming and passthrough commands rather than wrapping,
buffering, or corrupting their output.

## Nix-native service moves

New logical service moves commit one high-level declaration under
`config/<family>/moves/`. The stable role lives in
`config/<family>/placements/<service>.nix`. The evaluated scope catalog maps a
canonical stack or placement scope to that repository family. Nix evaluates
those declarations with the service capsule's migration contract and derives the
exact placement, holds, activation identity, route, affected hosts, and
transition digest. AZ publishes that result through the generic runtime-plan
ABI. AZ executes only that runtime plan and requires it to match the domain
contract; JSON used at the Nix/Rust boundary is ephemeral transport and is never
committed configuration.

One command may name multiple services when they share the same selected scope,
repository family, source, and target. They become ordered items in one Nix
declaration with per-item basis and leases. Phase commits and closeout are one
repository transaction across all items; runtime actions are a resumable saga
with durable evidence per item. No output describes the group as atomically
activated across hosts. Services in the group may share the same declarative
route executor: their independent route files are applied in item order, while
writer resources and data roots must remain disjoint.

`move`, `prepare`, and `run` commit their requested Nix state and reconcile the
fine-grained resources directly, without a NixOS deployment. `close` uses two
deployments: an adoption revision which keeps the recovery lease, then a clean
stable revision which removes the temporary move. Stateful placement changes are
also guarded at the NixOS pre-switch boundary: a candidate role change must
carry exactly one matching adoption transition, and the existing desired-state
preflight must prove the corresponding runtime hold and activation evidence.
Deploying controller-authoritative nonterminal Nix intent can initialize its
runtime journal and invoke the same reconciler. Terminal adoption without an
existing evidence-bearing journal is rejected.

## Runtime-only phase projections

Typed host, instance, and resource workflows without a Nix projection domain use
`data/phase-projections/`. Logical service moves are rejected there and must be
authored through the Nix service-move domain. The controller uses
`data/phase-projections/meta/closeouts.json` for terminal decisions and local
reconciliation exclusions. It cannot change service placement. Only root-level
`<id>.json` files are active projections.

Publication and deployment reconciliation have deliberately different Git
capabilities. Operator phase decisions may publish through their ephemeral
forwarded SSH agent. Deployment reconciliation only consumes a projection that
is already present in the read-only controller mirror; it never commits or
pushes and needs no forwarded agent or write Git access. In both runtime and
`--skip-runtime` modes, successful publication is required before the command
may continue. `--skip-runtime` stops immediately after that durable publication.

AZ signs projection and closeout commits with `git commit-tree -S`. The
installed controller has no operator allowlist or default identity. Set Git
`user.name` and `user.email` on the workstation and load your SSH signing key
into the agent. With one key no selector is needed. With multiple keys set Git
`user.signingKey` to your **public key text** (not a file path). AZ sends the
Git identity and, for an inline public key, its fingerprint for this request. An
absent selected key or ambiguous agent fails closed. No key file, signing
program or persistent Git configuration is transferred.

`--local` uses the invoking checkout's Git signing configuration. Neither mode
retries unsigned.

Before a publication command mutates its lifecycle journal, AZ checks the
signing configuration. The remote controller also refreshes its owned checkout
and runs `git push --dry-run` against the exact branch and transport. Only the
real push tests server hooks and branch rules. Read-only inspection, `--dry` and
`transaction resume` skip this write preflight. Both remote publication and
non-dry resume can forward a local SSH agent; see
[controller SSH trust](#controller-ssh-trust).

The normal move has four commands:

```console
az service move mail \
  --from source --to target \
  --id mail-move-20260820
az transaction prepare mail-move-20260820
az transaction run mail-move-20260820
az transaction close mail-move-20260820
```

To keep the entire lifecycle in the invoking checkout with local commits and no
push, add global `--local` to every invocation:

```console
az --local service move mail \
  --from source --to target \
  --id mail-move-20260820
az --local transaction prepare mail-move-20260820
az --local transaction run mail-move-20260820
az --local transaction close mail-move-20260820
```

The checkout must be on the configured projection branch and clean before each
commit-producing command. Each successful phase leaves a normal Git commit in
that checkout. Nixbot may read or best-effort fetch ordinary refs while
preparing its isolated execution tree, but the manager performs no Git push and
does not require the commit to exist on a remote.

At any point after `move`, `prepare` and `run` may alternate. Use
`transaction close --rollback` to force rollback or `close --complete` to force
safe target completion with normal run evidence. Use `close --complete --force`
only as the recorded break-glass evidence override. `--skip-runtime` publishes
and validates declarative intent while leaving runtime reconciliation to
deployment; it cannot be combined with forced completion.

After close publishes and verifies its exact Git revision, an interactive
terminal asks whether to run the required Nixbot deployment. Enter or `y` keeps
the deployment managed and followed by the manager; `m` leaves the deployment
step pending and prints the exact bounded `nix run .#nixbot -- deploy ...`
command for an operator handoff. `close --yes` selects managed deployment
without prompting, while `close --manual-deploy` selects the handoff directly.
Automation and `--json` default to managed deployment unless `--manual-deploy`
is explicit.

While the manager follows a managed deployment, the one-line status includes the
latest retained Nixbot line. Press `v` to show or hide the durable verbose log
tail; `Ctrl-C` retains its normal signal behavior. The log tail belongs to the
host-agent job, so a reconnect can recover recent output rather than depending
on the original SSH stream.

Without `--local`, both managed and manual deployment consume an exact revision
that must already exist and be verified on the authoritative remote;
`--manual-deploy` changes who runs it, not publication. With `--local`, both
choices consume the exact local commit instead: Enter/`y` or `--yes` runs Nixbot
synchronously from this checkout, while `m` or `--manual-deploy` prints the
exact local command and leaves the local close step pending. For `prepare` and
`run`, `--skip-runtime` stops after the local commit in `--local` mode and after
verified publication in normal mode.

Standalone holds are minimal phase projections, not a separate runtime-only
mechanism:

```console
az resource hold set target service:mail \
  --id mail-maintenance-20260821
az resource hold clear target service:mail \
  --id mail-maintenance-20260821
```

Both commands publish desired state first. `--skip-runtime` defers the exact
same change to deployment. `clear` releases the matching epoch without starting
the service; normal declarative lifecycle or a later projected activation owns
any start. The same hold can therefore be added through the manager and removed
by deploy, or added by deploy and removed through the manager.

Deployment and immediate reconciliation submit the same deterministic host-agent
transaction and activation job. They may therefore be intermixed at every
boundary: a deployment adopts a job already completed by the controller, and the
controller adopts the identical job already completed during deploy. A reviewed
Nix deployment is authorized by repository provenance. Dynamic manager
activation must first retain the matching brokered receipt. For preparation and
rollback, a successful service status job proves a stopped writer only if the
job explicitly required `inactive`. A status query without that requirement is
for inspection only. Both activation paths remain bounded by the exact
projection, hold epoch, local resource allowlist, and unrelated holds.

Run activates and verifies the target before applying the allowlisted route
profile. Manager-brokered rollback from an activated target holds the target,
reverse-copies and verifies data, persists a rollback receipt, and only then
activates the source and restores its route. Before deriving compensation, the
manager checks every projected target. Only matching successes for all targets
can be adopted. A missing job needs confirmation from a complete agent job list.
An unreadable, partial or in-flight cutover blocks rollback. Restore agent
access or reconcile the cutover before retrying. In the same direction, missing
or unfinished jobs still follow the normal receipt checks.

After partial preparation, routes for sources that never stopped wait for the
same receipt as the held sources. Rollback then follows reverse wave order. If
the published move requires a source activation the journal cannot justify,
reconcile the deployment first; the manager won't infer a hold.

On rollback resume, the manager rechecks prior target jobs without restarting
rollback. A newly confirmed target start counts toward reverse transfer. An
existing rollback attempt and its failure remain in the journal until the normal
retry or completion path advances them.

After the manager records a rollback receipt, resume checks the original
compensation jobs against current writer history. If the source was already
activated, only unfinished readiness or route work runs. Missing evidence,
changed results or a newly required reverse copy stop reconciliation. Inspect
both writers and their holds before recovery; do not repeat the copy into a
source that may be running.

If a target may have started, the published rollback must keep the source hold,
use a new target hold and require a rollback receipt. This also applies when a
deployment started the target without a local prepare step. A conflicting
projection stops reconciliation before source activation or retry. Review the
published move and retained writer history; do not clear the journal or reuse
the released target hold.

The inactive endpoint remains held after run or rollback. Projected
`transaction close` persists canonical placement and a deployed closeout
reconciler, so an older controller cannot release the final safety hold. The
exact closeout revision must then be deployed to the source, target, effect
hosts, and controller: their running generations otherwise still retain the old
projection and may reassert its holds or route. The final inactive hold is
released and the journal archived only after that deploy succeeds. After an
interruption, use `transaction resume ID`. Resume inspects the journal:
projected transactions reconcile to their already-published desired phase with
full activation-authority validation. Historical records without a projection
remain inspectable audit evidence and cannot be resumed. Resume never chooses or
publishes a new phase.

A publication authentication failure is safe to retry. Restore the signing key
and push access in the operator's agent and repeat the same phase command. If an
initial move remains planned with no published projection, repeat the exact move
and ID without `--force-existing`; that is the normal setup/publication retry.
Reserve `--force-existing` for an advanced or ambiguous existing transaction
that the operator has inspected and explicitly chooses to attach to. The
controller refreshes from the authoritative branch, adopts an exact commit if
the prior push actually landed, or recreates the same deterministic projection
if it did not. Runtime reconciliation cannot start until that exact revision is
confirmed published, so the retry neither creates a second transaction nor
replays a migration job. For a retained service move, repeat the recorded
services and endpoints; omit `--stack` or pass the exact `--scope`. The record
binds a scope, not a stack selector. Reattachment does not consult today's
placement.

The manager classifies a controller self-deployment in-process from the local
host name and interface addresses, so it does not depend on external hostname or
address-discovery tools. The native CLI sets mode `0755` only when creating the
host-local lock directory. It locks an existing directory owned by root or the
caller without changing its permissions. A self-target reuses this lock instead
of acquiring it again inside its transient activation unit. Do not skip the
outer lock to work around a permission error. The detached supervisor also locks
the target result directory for the mutation itself. That exclusion survives
loss of the controller process; it does not fence external submission channels.

The package's controller wrapper carries only `cloudflared`, `git`, `nix`,
`openssh`, and `opentofu`. Identity decryption, hostname and address discovery,
and hold parsing happen in-process; host-key trust uses the retained `ssh` with
`accept-new`; the remaining target-side scripts use NixOS-core tools. The
wrapper therefore no longer carries `age`, `jq`, `gawk`, `coreutils`,
`findutils`, `getent`, `inetutils`, `iproute2`, `procps`, or `util-linux`. The
active Bash `nixbot` package keeps its wider runtime set until the explicit
cutover; see the dependency audit note for the divergence.

## Agent handoff

Upgrade from an AZ generation with a working current dispatcher. Keep the
existing agent state, job locks, hold epochs and readiness gates. Fence
submissions through verification and settle old writers before switching. Use
`az fleet deploy --strategy nix` with an explicit host selection, never an agent
job to replace its own writer. Verify running and persistent generations,
watchers, holds and health. A collision with retired units vetoes activation; AZ
does not stop them or prepare a pre-AZ generation for migration.

**First upgrade restriction:** a generation with the polling
`az-agent-holds-ready.service` can start another waiter at the next login. An
idle manager is not proof of retirement. Live transition from that generation,
or from an unqualified predecessor without the required authority binding, is
blocked. A separately qualified bridge or offline maintenance is required. Do
not synthesize readiness, clear holds or use a forced deploy to get past it.

## Fleet commands

`az fleet` covers the following Nixbot operations: inventory and group listing,
dependency checks, repository synchronization, builds, development builds,
deployment, rollback, managed-user health convergence, bootstrap checks,
OpenTofu phases, CI triggering, and bounded runtime cleanup. It is available for
explicit validation, but the packaged `nixbot` command, NixOS module, workflows,
move-command deployment adapter, and repository wrapper continue to use the
existing Bash implementation until a separate cutover.

Use `--require-hosts app,db` to fail if either host drops out of the resolved
selection. With `deploy` or `run`, both must also use `deploy = "strict"` (the
default). AZ refuses `optional` and `skip` rather than overriding the inventory.
Build-only requests check selection, not activation policy.

### Choose a fleet route

For inventory commands, `--route=auto` (the default) uses a direct developer's
local `config.route` when set, otherwise the inventory's `default` targets and
jumps. A managed caller still needs a matching tracked identity. Use
`--route=cf` or `--route=ts` to request a named route explicitly. Each hop uses
its default transport when that name is absent. An explicit named route must
affect at least one selected path.

The banner shows effective inventory paths, not network probes. Automatic
selection prints `Route: auto (tailscale)`; explicit `--route=ts` prints
`Route: tailscale`. Mixed paths show counts, e.g.
`Route: auto (tailscale ×2, default ×1)`. A named jump counts for the whole
path. Unused preferences are omitted.

### Inspect a deployment graph

These **read-only** commands do not contact hosts, read provider state or enable
deployment. They are separate from managed host planning, `run` and `deploy`.
Standalone files need only AZ.

```console
az fleet targets
az fleet stacks
az fleet bindings
az fleet graph
az --json fleet graph --details --target production/site
az fleet graph --why platform/dns --service production/website
az fleet graph --impact --target platform/dns
az fleet graph --manifest example.json --stack production
```

Use `--manifest PATH` after the command, or put exactly one `az.toml` or
`az.json` in the current directory. JSON has the same keys and nesting. Example
`az.toml`:

```toml
version = 1
roots = ["production/site"]

[stacks.platform.targets.dns]
type = "terraform"
directory = "infra/dns"
categories = ["network"]
outputs.zone = "string"

[stacks.production]
roots = ["site"]

[stacks.production.targets.bundle]
type = "artifact"
builder = "nix"
package = "site"
categories = ["web"]
outputs.path = "path"

[stacks.production.targets.site]
type = "terraform"
directory = "infra/site"
provider = "edge"
categories = ["web", "network"]
services = ["website"]
resources = ["worker"]
inputs.bundle = { from = "bundle", output = "path" }
inputs.zone = { from = "platform/dns", output = "zone" }
```

- Without stacks use `[targets.NAME]` and plain IDs. Stack-local references stay
  local. Use `stack/name` for imports, project roots and CLI selection. `graph`
  uses project roots unless given one `--stack`, `--all-stacks`, repeatable
  `--target` IDs, binding selectors, provider labels or categories.
- `az fleet graph --all-stacks --details` combines the roots declared by each
  stack. Here only `production/site` is a root. The platform stack declares no
  roots, so DNS remains a check-only import. If no stack declares roots, AZ
  stops rather than selecting project defaults or all targets. Use this
  graph-only option with `--why`, `--impact` or `--dot` too, but not with
  another root selector or `--allow`.
- `az fleet graph --provider edge --impact` traces consumers of every target
  declaring `provider = "edge"` across all stacks, even targets without service
  or resource bindings. Here the only matching root is `production/site`. Repeat
  `--provider` to combine labels. AZ doesn't query the provider.
- `az fleet graph --category web --category network --details` selects targets
  in either category across stacks. Here DNS, the bundle and the site are roots.
  The site appears once, even though it belongs to both categories. With only
  `--category web`, DNS is a check-only import.
- Each provider or category label must match exactly. Use one kind at a time,
  only with `graph`, without other root selectors or `--allow`.
- Repeat or combine `--service` and `--resource` with exact scoped names. Every
  name must match its kind. Don't mix these with `--target`, `--stack` or
  `--host`. Here `--service production/website --resource production/worker`
  selects `production/site` once. Grants still name the target, not its labels.
- Each service or resource has one owner per kind and scope. An explicit
  Terraform `state` must be unique across stacks. On conflict, the manifest
  reader names both targets without printing the state identity.
- `requires` and input references select predecessors. `after` orders only
  already selected targets. Each appears once, in dependency waves with ID
  tie-breaking. Imports and their dependencies are `check_only` unless also
  selected through their own scope. No view grants write access.
- `az fleet graph --all-stacks --dot` writes Graphviz DOT to stdout. Filled
  boxes are roots; dashed boxes are check-only imports. Arrows point from
  consumers to prerequisites. A solid arrow lists what connects the pair:
  `requires`, input bindings like `connection.host <- address`, and readiness
  conditions like `gate: ready`. The gate is a requirement, not a result. Dashed
  arrows mean `after` alone. AZ doesn't invoke Graphviz or export values. Use
  any graph selector, but not `--json`, `--details` or `--allow`.
- Add `--dot` to `--why` or `--impact` to draw just the traced dependencies. For
  example, `az fleet graph --why platform/dns --from-output zone --dot` shows
  the site pointing to DNS with only `zone <- zone` on that arrow. Impact
  diagrams keep producers with no consumers and show direct links between
  producers. Neither trace includes ordering-only links.
- If ordering fails, AZ lists all blocked targets and shows one closed cycle.
  Each arrow points to a prerequisite, including a selected `after` target.
- Use `graph --details` before choosing grants. Each selected target's JSON
  `details` shows its NixOS configuration, package and output (default `out`),
  or Terraform engine, workspace and optional provider label. AZ doesn't resolve
  derivations or read provider state. Use separately from `--impact`.
- `details.wave` starts at 1 for targets with no selected predecessors. Each
  other target follows its latest prerequisite by one wave, counting selected
  `after` edges. Waves describe order, not parallel execution.
- `details.wave_set_by` maps each direct predecessor in the previous wave to
  `hard` (an input or `requires`) or `after` (ordering only). A hard dependency
  takes precedence if both apply. Earlier prerequisites don't set the wave. The
  map is omitted for wave 1.
- `details.required_by_roots` lists the selected roots that need this target
  through inputs or `requires`, directly or transitively. Here both DNS and the
  bundle list `production/site`. A root can serve another root but never lists
  itself. Ordering alone doesn't count. Empty lists are omitted. Use `--impact`
  to look beyond the selection.
- On each selected root, `details.check_only` lists its direct and transitive
  check-only prerequisites, excluding `after`. Here `production/site` lists
  `platform/dns`. Select DNS independently too and the list disappears: DNS is
  now in scope, but a change still needs its own grant. Empty lists are omitted.
- `details.services` and `details.resources` list all selectors owned by each
  selected target, including imported prerequisites. Reuse these names with
  `--service` or `--resource`. Empty lists are omitted.
- For producers, `details.declared_outputs` maps exported names to types. Here
  the bundle selects `site` / `out` but exports `{"path": "path"}`. If a
  Terraform root requires a boolean output to be true,
  `details.readiness_output` names it. This is the requirement, not a readiness
  result.
- `graph --why ID` explains an exact target in the current selection. Here
  `production/site` selects `platform/dns` through its zone input. JSON reports
  `target`, the responsible `roots` and a `dependencies` map from each consumer
  to its direct prerequisites on those paths. When a typed input explains a
  link, `inputs` records its producer, output and type by consumer and input
  name. Here `inputs["production/site"].zone` points to `platform/dns.zone`; the
  unrelated bundle input is omitted. This includes `connection.host` references,
  never resolved values. A root can select itself. Ordering alone never counts.
  An unselected ID is an error, not a new root. Use separately from `--allow`,
  `--details` and `--impact`.
- `--why` lists check-only imports on those paths. Selecting only the website
  gives `check_only: ["platform/dns"]`. Selecting DNS independently as well
  removes it from that list without granting write access. JSON omits an empty
  list.
- `graph --impact` traces declared consumers across all stacks, starting only
  from the selected roots. Here `platform/dns` affects `production/site`, not
  its bundle. JSON maps each downstream ID in `consumers` to the direct
  predecessors that explain its inclusion. As in `--why`, `inputs` identifies
  the affected bindings by consumer and input name. The trace follows `requires`
  and typed inputs transitively, never `after`. It accepts no `--allow` and does
  not select those consumers for deployment.
- With multiple producers, `--impact` also lists the downstream targets for each
  producer (`by_root` in JSON), sorted by ID. A producer with no consumers gets
  an empty list. If one producer depends on another, the upstream list includes
  both that producer and its consumers. The combined `consumers` map excludes
  all selected producers.
- To see which deployment entry points depend on a change, check
  `affected_project_roots` and `affected_stack_roots` in the impact report. For
  `platform/dns` here, the first lists `production/site` and the second lists it
  under `production`. A selected producer counts only if it depends on another
  selected producer. Output filters apply. Empty lists and maps are omitted.
- Both traces report explicit prerequisites in `requires`, keyed by consumer. If
  `production/site` also lists `platform/dns` in `requires`, removing the `zone`
  input alone won't remove that dependency. An unfiltered trace shows both
  reasons. Tracing just `zone` shows only the input at that link. JSON omits an
  empty `requires` map.
- Impact lists each affected target's service and resource names. Here
  `selectors["production/site"]` contains `services: ["production/website"]` and
  `resources: ["production/worker"]`. Only downstream targets with selectors
  appear in this map. Empty lists and an empty map are omitted.
- To trace one export within the selection, use
  `az fleet graph --why platform/dns --from-output zone`. A producer doesn't
  consume its own output. If no selected root needs the export, `roots` is
  empty. To check all consumers instead, select exactly one producer:
  `az fleet graph --impact --target platform/dns --from-output zone`. Use the
  declared output name, not a Nix output selector.
- Repeat `--from-output` with either trace to see who depends on **any** of
  several exports, e.g. `--from-output address --from-output ready`. JSON
  reports one distinct name in `from_output` or several in a sorted
  `from_outputs` list. AZ starts with matching reads (including
  `connection.host`), then follows all hard dependencies downstream. Selecting a
  Terraform readiness output includes every hard dependent, but doesn't list
  unrelated reads.
- With several distinct outputs, both traces also report `by_output`. For each
  export, `--why` lists the selected roots that need it; `--impact` lists all
  downstream targets. A worker that requires the producer but doesn't read its
  address can appear under `ready` alone. A site that reads the address appears
  under both. Unused exports get empty lists.
- Both traces name these gates separately from `inputs`. For example,
  `readiness_outputs: {"platform/edge": "ready"}` means dependents require
  `platform/edge.ready` to be true, not that it was checked. Tracing a different
  output on that producer hides its gate but keeps gates farther downstream. The
  map is omitted when no gate applies.
- Terraform directories resolve from the manifest or flake directory (`engine`:
  `tofu` by default or `terraform`). A `nixos` target requires `configuration`
  and `connection.host` (literal or string output). An `artifact` declares
  `builder = "nix"` and `package`. Set `output = "doc"` to select one named
  package output instead of `out`. Optional `categories` label targets for
  inspection, not execution.
- Declare outputs as `string`, `number`, `bool` or `path`. An input may specify
  a matching `type`. The graph reports references awaiting verification, never
  live values, readiness or a saved plan.

#### Read a Nix flake

Use `--flake DIR` instead of `--manifest` for any of these commands. For
example, add this output to a flake and run `az fleet graph --flake .`:

```nix
{
  az.fleet = {
    schemaVersion = 1;
    roots = ["api"];
    targets.api = { type = "terraform"; directory = "infra/api"; };
  };
}
```

This uses the standalone schema with `schemaVersion` instead of `version`. The
[repository fold](../../README.md#assemble-a-repository) can supply stacks.

For a host-only graph, keep your existing `nixosConfigurations` and add just
`az.fleet.hosts.web.target = "web.example.org";` to the outputs. For example, to
include a database and make the web host the default root:

```nix
{
  az.fleet = {
    config.defaultHosts = "web";
    hosts.db.target = "db.example.org";
    hosts.web = { target = "web.example.org"; deps = ["db"]; };
  };
}
```

- Host keys are NixOS configuration names. `target` is a transport address, not
  a graph ID. `deps` and `parent` select required hosts; `after` only orders
  selected hosts. Shorthand defaults to schema version 1. Use the long form for
  mixed graphs, alternate configuration names or computed addresses.
- `targets` lists all declarations. `graph` honors `config.defaultGroup` and
  `config.defaultHosts`, otherwise starting with all deployable hosts.
  Repeatable `--target ID` replaces those defaults with exact IDs. Skipped hosts
  cannot be roots. Required hosts cannot be excluded, skipped or non-strict.
- `nixbot.hosts` and `nixbot.config` use the same reader. If both `az.fleet` and
  `nixbot.hosts` exist, choose one, e.g.
  `az fleet graph --flake . --inventory nixbot` or `--inventory az.fleet`. AZ
  never merges inventories or falls back on error. The inspection views do not
  inspect `nixosConfigurations`, `nixbot.plans` or `nixbot.deployDependencies`.
- Use a trusted project with locked inputs. Nix may fetch inputs; AZ disables
  lock updates, builds and import-from-derivation during inspection. On
  non-NixOS systems set `AZ_NIX` to the absolute path to Nix or pass
  `--nix-program` before `fleet`.

#### Plan NixOS systems and packages locally

```console
az fleet plan --flake . --host web
az --json fleet plan --flake . --target web
```

With the inventory above, both commands list `db` before `web`. Only
`plan --flake DIR` uses this metadata-only planner. Without either explicit
source, `plan` still uses the managed host workflow and can contact hosts.

- Use project roots, one stack, target IDs, binding selectors or one exact
  `--host` from a host inventory. The same `--inventory` choices apply as for
  `graph`. By default, select only NixOS systems and Nix packages with no
  unresolved inputs.
- For a [mixed flake](../../README.md#put-it-all-in-one-flake), use
  `az fleet plan --flake . --stack production --nix-only`. JSON sets
  `result.nix_only` to `true`. Terraform targets stay in order with
  `unplanned: true`; their inputs and any NixOS `connection.host` references
  remain unresolved. In both modes, NixOS targets cannot declare outputs or
  accept inputs other than `connection.host`. Package inputs must be pinned.
- Add `--details` to see which roots need each target, check-only prerequisites,
  waves, selectors and declarations alongside the desired Nix paths. For
  example, `az fleet plan --flake . --stack production --nix-only --details`
  shows the workspace and readiness requirement of each unplanned Terraform root
  without querying it. You can combine `--details` with `--status-file`.
- The preview requires at least one selected system or package and rejects
  `--allow`. Success means the desired Nix paths resolved, not that deployment
  is ready. Use `graph` for inspection-only exports.
- AZ resolves only selected derivations and rechecks the inventory before
  reporting. It does not build, check output presence or contact hosts.
- For NixOS, JSON reports `nixos.configuration`, `nixos.drv_path` and
  `nixos.system_path` for the configuration's `system.build.toplevel`. By
  default `nixos.transition` is `not_assessed` and there is no generation
  comparison.
- For a local package, `artifact.package`, `artifact.drv_path` and
  `artifact.output_path` describe the selected output. `artifact.output` is
  present only when the target names an output explicitly.

To compare with an existing v1 `az --json fleet status` report, supply the saved
file explicitly. Keep the report outside the flake source. The local planner
never runs `status` or contacts a host. Collecting a fresh managed report is a
separate, authenticated operation.

```console
az --json fleet plan --flake . --host web --status-file ../status.json
az --json fleet plan --flake . --stack production --nix-only --status-file ../status.json
```

- `--status-file` requires a selected NixOS system. It skips packages and
  unplanned Terraform targets, leaving runtime address references unresolved.
  Use a trusted report from the intended fleet. Match each system by exact ID
  and configuration, not address or stack-local name. Duplicate hosts and
  mismatched configurations are errors. Saved facts can be stale.
- `nixos.comparison` shows the running (`current`) and persistent (`profile`)
  paths. `change` is `unchanged` only if both match the desired system,
  `change_required` if they agree on another system, `profile_drift` if they
  disagree, or `unavailable` for missing observations or a missing profile.
- Only `profile_drift` includes `comparison.desired_matches`: `running` if the
  running system matches the desired path, `persistent` if the profile does, or
  `neither` if both differ.
- Only `unavailable` includes `comparison.unavailable_reason`: `missing_host`
  (no row for this ID), `host_unavailable` (the report couldn't observe it) or
  `missing_profile` (the running generation is known).
- `result.root_changes` shows generation differences on each selected root and
  its hard prerequisites. For example,
  `{"web": {"db": "change_required", "web": "profile_drift"}}` includes both the
  database and the web host. Packages and unplanned Terraform targets can link
  them. Ordering alone doesn't count. Unchanged or unavailable hosts and empty
  maps are omitted. Differences alone don't block a plan.
- A missing dispatcher, polling predecessor or unsettled activation blocks
  independently of path equality. Missing observations or blockers on required
  targets return nonzero with the per-target report. The plan determines which
  targets are required, not the saved file. No report proves readiness or
  authorizes activation or recovery.
- Start with `result.blocking_hosts` for required hosts whose own status blocks
  the plan. The list is omitted when empty. If `web` matches its desired system
  but depends on an unavailable `db`, only `db` appears here.
- `result.blocked_roots` maps each affected root to its blocking hosts. In that
  example, selecting `web` gives `{"web": ["db"]}`. If `web` also has a missing
  dispatcher, the list becomes `["db", "web"]`. Unaffected roots and an empty
  map are omitted.
- Follow each target's `waiting_for` links to trace that dependency, even
  through a package or an unplanned Terraform target. An unplanned target alone,
  ordering (`after`) and ordinary generation differences don't block dependents.

### Run a local deployment

Use a **trusted** project. Put the verb first and choose one explicit source.
Without `--manifest PATH` or `--flake DIR`, the existing managed commands keep
their meanings. Never use local execution to bypass a managed deployment owner.

```console
az fleet graph --service production/website --resource production/worker
az fleet plan --manifest az.toml --service production/website
az fleet status --manifest az.toml --resource production/worker
az fleet deploy --manifest az.toml --target production/site --allow build:production/bundle --allow apply:production/site
```

- `bindings` lists scoped `resources` and `services`, their unique owner,
  optional provider label and operation. Each selector addresses the **whole
  target**, never a subset of a state file. Categories, provider labels and
  service names are not capabilities, credentials or grants. Host-agent commands
  are unchanged.
- `plan --manifest` initializes and plans selected Terraform roots and checks
  artifacts; hosts remain unobserved. `status` with either source also contacts
  selected hosts. Neither applies, builds or switches. They can read state,
  acquire locks and invoke providers. Local status is a graph report, not a
  managed `--status-file` input.
- `run` converges the selection. `deploy` additionally forbids applying a
  Terraform prerequisite unless it is itself a root. Both require a separate
  `--allow OPERATION:ID` for every necessary change. No wildcards or implicit
  grants. To change an import, explicitly select it in its own scope too. Graph
  and plan grants only preview authority. These operator choices do not replace
  backend authorization or target admission.
- In the example, `platform/dns` must already be current. If it needs changes,
  review and run it separately. A verified repeat needs no grants. Inspect
  `authority`, `selection`, `inputs` and `outcome` in JSON. Missing grants or
  failed readiness block consumers and return nonzero. Check progress on stderr.
  No global rollback or retry of an ambiguous mutation.
- On a local driver error, JSON includes both `error.message` and the partial
  graph in `result`. Earlier outcomes describe checks at that point in the run,
  not a fresh observation. `check_failed` stops before the target's change;
  `unconfirmed` means AZ entered the change step but could not verify success.
  Inspect the native state or receipt before retrying. `not_attempted` means
  execution stopped before assessing that target. If a known blocker prevented
  it from running, `waiting_for` names the direct prerequisites to follow. A
  target skipped only because execution stopped has no `waiting_for`; that does
  not mean it is ready.
- In local plans, status and execution reports, `result.blocked_roots` follows
  those waits to the original producers. If `site` waits on `edge` and `edge`
  waits on `dns`, the map shows `{"site": ["dns"]}`. Check the `outcome` of
  `dns` in `targets`. A planned change or drift on a root doesn't block that
  root. Ordering alone and unrelated skipped work don't appear in the map.
- Set `inspectionOnly = true` at the top level of a long-form declaration for a
  comparison view. It rejects grants, planning, status and execution.

#### Terraform and artifacts

- One target per root. Use `engine = "tofu"` (default) or `"terraform"`, on PATH
  or via absolute `AZ_TOFU` or `AZ_TERRAFORM`. Optional `workspace` defaults to
  `default`. `var_files` and `backend_config` are lists of paths relative to the
  project. Use the native backend and credentials. A unique `state` label
  identifies ownership; it does **not** configure or migrate state. Do not alias
  one backend under multiple labels.
- Keep provider lock files ready. AZ takes local directory locks, uses normal
  backend locking and applies only its private saved plan. A fresh plan must
  show no remaining changes. Inputs supply Terraform variables by name. Only
  declared, type-checked, non-sensitive outputs may cross roots. Set
  `readiness = "ready"` with `outputs.ready = "bool"` to require a true value.
  Never use ordinary outputs for secrets.
- `output` selects what to build; `outputs` names the paths consumers can use.
  If you omit `output`, the package itself must select `out`. AZ checks that the
  path belongs to the selected output of that derivation. For example,
  `output = "doc"` with `outputs.path = "path"` builds `^doc` and exports its
  absolute store path as `path`. All exports must be `path` and refer to that
  same output. Use separate targets for different outputs.
- A waiting target lists its unavailable direct prerequisites in `waiting_for`.
  Follow those IDs to the missing input, readiness check or grant. Ordering-only
  edges never block on readiness. AZ rechecks hard prerequisites, including
  indirect producers, before using inputs and again before committing a change.
  Plans are not reusable approvals.

#### Plain NixOS deployment and reversal

```console
az fleet status --flake . --host web
az fleet deploy --flake . --host web --allow activate:db --allow activate:web
```

- Install Nix and OpenSSH. Literal destinations can use SSH aliases. Long form
  accepts `connection.user` and `connection.port`; a dynamic `connection.host`
  uses a bare address, not user SSH config. Require trusted host keys, Nix
  transfer rights and non-interactive elevation. No credential bootstrap. Use
  the managed workflow for controllers, managed owners, routed inventory or
  parent provisioning.
- AZ checks both generations, builds the selected output, copies it and uses
  fleet's supervised switch, writer lock, admission and target receipt. Health
  and both installed paths must agree before dependents proceed. On loss of
  observation, inspect the latest attempt and health. Do not resubmit a switch
  to recover missing evidence.
- To reverse one **completed** switch, restore the exact previous declaration,
  check the latest `HOST:RUN` in status progress and use
  `az fleet deploy --flake . --host web --allow rollback:web:RUN`, replacing
  `RUN` with the 32-hex attempt ID. This must be the sole grant and selection.
  The target rechecks receipt ownership, generation pair and admission under
  lock. An unsettled writer, stale receipt or changed ownership blocks reversal.

### Mixed generations

AZ uses `.#az`, `.#az-cli` and `services.abird.az` in the requested checkout;
Nixbot re-exec uses `.#nixbot`. Neither retries a failed operation under a
different name. Use a revision that provides these interfaces.

The native CI sender and compatibility binary use the same NUL-delimited Base64
argument frame. One frame carries one complete request. Unframed SSH commands
must fit on one line. For native re-exec the parent resolves a ref once, applies
any staged input and passes the full commit ID. The workflow child verifies it
against checkout HEAD without resolving the ref again, reapplying a patch or
taking cleanup ownership.

Health probes require `az-agent` on managed hosts. The **current**
`az-agent-generation-preflight` owns admission, never a candidate substitute. A
generation must use only `/etc/az/agent`. A retired `/etc/abird-host-agent` view
blocks admission in either direction, even if identical or dangling. Use the
original release for pre-AZ recovery. A broken dispatcher or agent is not
evidence that the host is unmanaged.

### Stage an OS upgrade for reboot

Use direct `az fleet prepare --goal=boot --host HOST` first, then
`az fleet deploy --goal=boot --host HOST` on the same source. Prepare only
acquires artifacts. Deploy promotes the profile and updates the physical
bootloader without switching running services or rebooting. CI forwarding does
not carry this goal.

- `serviceMoves` must already be registered, with unchanged placement, no moves,
  empty desired states and idle agent storage. Only the configuration revision
  and store paths of the rsync and tar tools may differ in the resource
  manifest. An older dispatcher needs `jq` on the running system and an incoming
  adapter that proves these conditions. A missing proof or rejected check stops
  staging.
- Keep the host free of new jobs, moves and deployments until reboot. Review
  `az fleet status --host HOST --verbose` before reboot. Expect the new profile
  and the previous running system. If promotion or loader installation failed,
  inspect both before rebooting; there is no automatic live rollback for boot.
- After reboot, verify the booted, running and persistent paths and check
  service health. A successful boot deployment verifies staging, not startup.

### Controller repository sync

When the AZ controller repository matches a managed Nixbot mirror, the
generation installs `/etc/az/controller-repository.json` from that repository
and the controller's `projectionBranch`. Use the installed packages. Boot,
revision-triggered refresh, forced SSH and agent runs use the same native sync
as `az fleet repo sync`. Provision the declared SSH identities and trusted
known-hosts file first. No branch is selected from the checkout's inventory.

Bound refresh advances `refs/remotes/origin/<branch>` only if the fetched tip is
a fast-forward of both the last accepted tip and the attached branch. The
attached checkout stays put. `repo sync` prints the selected SHA, not
necessarily `HEAD`. A fresh clone selects the installed branch. Neither explicit
sync nor execution switches an existing checkout, even from a clean, published
`master`. A branch mismatch, dirt (even with `--dirty`), divergent local
history, missing refs and mismatched origins require review. Fleet and installed
controller operations read their inventory in detached worktrees. An explicit
`--sha` pins execution, not the writable branch or remote-default comparison
base. Publication still uses its own checkout and lease. Unbound mirrors retain
their existing policy.

### Plan and inspect a deployment

```console
az fleet plan --host app
az fleet status --host app --verbose
az --json fleet status --host app
az fleet deploy --resume app:0123456789abcdef0123456789abcdef
```

Use inventory names and the actual `HOST:ATTEMPT` from `status`. `plan` and
`status` resolve the source, effective roster and routes. They can refresh a
managed mirror and use authenticated, bounded target reads. They do not
bootstrap targets, realize systems, prefetch, reconcile parents or switch.
`--dry` is different: a dry deployment still builds.

- Read the summary first, then the rows in roster order. Unmarked hosts are
  required. `compatible` means ownership matches, not that the system is up to
  date. `status` uses short store hashes and compares the full running and
  profile paths. Use `--verbose` on either command for paths, unit names,
  attempt IDs and recovery details, or `--json` for the full structured report.
- `plan` compares the installed facts against the selected, lazy
  `nixbot.plans.<configuration>.transition` exports. `--nix-config` applies to
  one explicit positive selector (`--host` or `--hosts`), never an expanded
  dependency. Inspection uses deployment concurrency limits. The report marks
  skipped and optional hosts, parent provisioning, first installs and known
  blockers. `--verbose` also lists dependencies. A required blocker or missing
  assessment fails the explicit plan. No plan grants later permission to
  activate.
- Native Nix `deploy` and `run` use the same early check. Older sources without
  transition facts fall back to exact admission, not inferred compatibility. An
  evaluation error stops deployment. Acquisition checks the exact candidate with
  current authority before prefetch. The target supervisor rechecks admission
  before preparation and again before switch. A change to either the running
  system or the persistent profile after the snapshot stops activation. NixOS
  pre-switch checks retain the final veto. A completed receipt does not block a
  fresh deployment after later drift, but it cannot certify that drifted host
  through `--resume`.
- `status` reports running and persistent generations, installed bindings and
  the latest retained native attempt where available. An unreadable required
  target returns `unavailable` and a nonzero exit status. `--json` returns one
  schema-versioned document, including per-host reasons on a blocked plan. Check
  `detail` for the failure category, not raw SSH output. If the connection to a
  guest was refused or lost, verify its presence and address on the parent.
  Authentication and host key failures block inspection even if a proxy also
  reports a disconnect. They do not request parent provisioning.

### Recover a native switch

The existing target result directory `/var/lib/nixbot/activation-results`
retains a versioned checkpoint, not a new workflow journal. `--resume` selects
one attempt; do not combine it with another host selection, revision, goal or
recovery override. It never submits another switch or guesses a rollback.

During resume, each observation must match the same goal, candidate, previous
system and profile, and promotion mode. A repeated attempt ID alone is not
enough. If an observation goes backwards or a promotion or health reply is lost,
inspect `az fleet status` before resuming. An unavailable health probe is not a
failed health verdict.

- `reattach`: observe the active unit within a finite budget. SSH loss or a
  deadline is not proof that the writer stopped.
- `retry_preparation`: the switch was not entered and both generations still
  match the preimage. Use a fresh admitted deployment, not a replayed switch.
  For `primary-group=unresolved`, compare `loginctl list-users` with `id -g`.
  Check sessions, jobs and processes before retiring an orphaned manager. A
  failed lookup alone does not establish that the account was removed.
- `retry_after_rejection`: an operator confirmed an agent pre-switch veto. The
  failed receipt remains failed. Run a new plan and an admitted deployment, not
  `--resume`.
- `resume_promotion`: only a completed switch on a container with no pending
  managed restart can finish profile promotion. Recheck evidence, writer state,
  current admission and both paths under lock. Never replay the bootloader.
- `verify`: check managed health and re-read the exact attempt and generations.
  Only then release any remaining matching candidate lease from this attempt.
- `blocked`: inspect the unit and retained result. An interrupted switch,
  contradictory evidence or a superseding rollback cannot certify success.
  Preserve the record, candidate root and any external fence for recovery.

For a blocked container switch, independently verify the latest unit, its
journal and retained log, the unchanged running system and profile, and the
agent state. Only if the agent vetoed the switch **before any activation**, use
`az fleet deploy --acknowledge-rejection HOST:ATTEMPT` as a direct operator. Do
not use this for an interruption, a partial switch or uncertain evidence.

Under both target locks the command requires a settled, admitted, profile-only
forward switch at `switching`, exit 1, the agent pre-switch failure diagnostic,
no active or queued writer and both paths still at the same preimage. It binds
the operator decision to the exact result without replacing it, releasing the
candidate or submitting a switch. On a lost reply, inspect `az fleet status`.
Fix the rejection cause before retrying. The next deployment still checks
current authority and runs all pre-switch checks.

The local action lock uses `NIXBOT_STATE_LOCK_TIMEOUT` (default 30 seconds).
Submission, observation and reconnect share a monotonic activation budget based
on the target runtime and stop limits. Only a settled, admitted post-switch
failure or a confirmed switch followed by failed health can enter normal
automatic rollback. If NixOS reports failed units (exit 4) before promotion, the
reverse check requires a change from the recorded previous generation to the
exact candidate with the original profile still in place. The reverse path
rechecks the attempt and current authority. Exit status or a matching running
path alone does not justify a skip, promotion or rollback. Activation logs are
diagnostic only. A missing or contradictory failure frame cannot establish
rejection or authorize reversal; inspect `az fleet status` before retrying.

### Force admission for a fresh switch

```console
az fleet status --hosts app,worker --verbose
az fleet plan --hosts app,worker --force-admission
az fleet deploy --hosts app,worker --force-admission
```

Use `--force-admission` when you have inspected the host and want a **new**
switch from its actual state, not a continuation of the previous attempt. Check
the journal and running services independently if the record is missing or
incomplete. Stop competing deployments first. No particular failure, exit code
or prior attempt is required. The flag also works on initialized NixOS hosts
with no history. For initial SSH access, `deploy` can additionally use
`--bootstrap` with the configured operator. It does not install a bare host.

- Use `--host`, `--hosts` (one name, a list, patterns or `all`) or `--group`.
  The usual exclusions and dependency order apply. Only directly selected,
  deployable hosts get forced admission; include a parent explicitly to force it
  too. Dependencies added by AZ keep normal admission and unchanged-system
  skips. Skipped hosts stay skipped. A forced target's failure is never
  optional.
- Direct native `switch` only, without inventory overrides. `plan` identifies
  the forced targets without granting permission or bootstrapping access.
  `--force` alone does not clear a prior attempt block.
- AZ ignores the old outcome, not active or queued writers. It takes a fresh
  snapshot and rechecks the running system, profile and latest checkpoint under
  lock. The new attempt supersedes `latest` but keeps old records and logs. It
  runs even when both paths already match the candidate.
- Authority, generation admission, NixOS pre-switch checks, health and final
  path verification still apply per host. **No automatic rollback for this
  run:** the starting state may be broken. Inspect the affected hosts again
  after a failure or lost reply.

### Prepare before deployment

```console
nix run .#az -- fleet prepare --dirty-staged
nix run .#az -- fleet deploy --dirty-staged
```

`prepare` runs Build → Acquire, without generation snapshots, activation or
post-deployment health checks. It warms target closures, Podman images and AI
models through the existing admission checks. It is not read-only: acquisition
may also install declared identities and reconcile parent readiness. Prefetch
that requires first activation is reported as deferred, not fully prepared.

Preparation is cache warming, not a retained deployment transaction. Run-owned
candidate roots are released; ordinary cache/GC policy applies. Deployment
captures fresh rollback generations and verifies/reacquires artifacts. Use the
same `--sha` and host selection for committed inputs; `--dirty-staged` captures
the current index again, so changing staged content changes the candidate. The
native Nix backend supports preparation; unsupported agent/remote CI preparation
fails before dispatch rather than changing backend implicitly.

### Nix GC and fleet generation cache

Import `ab.services.az.module` on the builder. Set
`services.abird.az.nix-gc.enable = true` for GC protection alone, or enable the
cache to get both:

```nix
services.abird.az.nix-gc.fleetCache = {
  enable = true;
  maxGenerations = 3;
  retentionDays = 14;
};
```

Neither option enables the AZ controller or schedules GC. Scheduled Nix GC and
AZ agent maintenance wait for builder leases on `/nix/var/nix`. The cache
requires this guard. Keep scheduling and profile retention under `nix.gc`.

The cache defaults to the agent's `nixbotDeploy.repository` key, the selected
Nixbot repository URL, the Nixbot account and the inventory's exact host keys.
Standalone builders can supply `repository`, `repoUrl`, `user` and `hosts` under
`fleetCache` instead. AZ sends a SHA-256 digest of inventory `config.repoUrl`,
not a directory name or the URL itself. The builder requires an exact match.
Changing the URL on both sides keeps the same namespace. No inventory URL or no
installed helper means no cache updates.

Both limits are positive integers; the example shows the defaults. Each exact
inventory host keeps its three most recently used distinct outputs. A fourth
replaces the least recently used. Each expires independently after 14 idle days,
including the newest. Updates and coordinated GC prune links, not store objects.
References shared with other hosts or profiles remain live. To retain available
build outputs of live derivations, set `nix.settings.keep-outputs = true` on the
builder. This is store-wide, not limited to the fleet cache.

Native `az fleet run` and `deploy` with the switch goal stage a temporary cache
pin before releasing the builder lease. An exact running and profile match skips
activation, not health verification. Recheck the running generation and profile
after health before refreshing history. An unchanged host cannot be rolled back
by this invocation. A failed or superseded attempt cannot replace a verified
entry. Interruption can leave one extra pin per host until superseded or
expired. Cache failures warn; target admission, rollback and acquisition
protections are unchanged. Dry runs, `--no-verify`, local builds, `prepare` and
the agent build backend do not publish these roots.

### Rollout health

Use `rolloutHealth` on an exact system service, or a user service with a literal
`ConditionUser`. It changes the post-switch verdict, not the unit file,
execution, or activation. Readiness requirements and durable holds still apply.

```nix
systemd.services."systemd-backlight@backlight:nvidia_wmi_ec_backlight" = {
  overrideStrategy = "asDropin"; # the existing instance drop-in
  rolloutHealth = "ignore";
};
systemd.user.services.import-views = {
  unitConfig.ConditionUser = "publisher";
  rolloutHealth = "advisory";
};
```

| Policy               | Observed failure                 | Observed transition             |
| -------------------- | -------------------------------- | ------------------------------- |
| `blocking` (default) | Normal failure handling          | Normal settling rules           |
| `advisory`           | Yellow summary warning, no block | Yellow summary warning, no wait |
| `ignore`             | Diagnostic only, no warning      | Normal settling rules           |

An idle or healthy service produces no warning. Both controllers read the active
generation's exact markers under
`/etc/abird/fleet/rollout-health/<policy>/{system,user/<user>}/<unit>.service`.
Disabled and blocking services install none.

**Host-owned policy is also supported.** If a system unit is supplied externally
or only one host should exempt it, use the fleet inventory instead:

```nix
hosts.my-host.healthCheck.ignore = ["vendor-helper.service"];
```

This ignores only the exact failed **system** unit on that host. It never
exempts a user unit or skips a settling check. An explicit service marker wins
over the inventory entry; with no marker the inventory applies. Declare the
policy once. When moving an existing exemption, upgrade the controllers before
removing its inventory entry.

### Terraform progress

`fleet terraform all|dns|platform|apps` and `fleet terraform project NAME` show
projects, not a host roster. Project rows follow preparation, initialization,
planning and applying as the commands start. `--dry` stops after planning.
Unchanged projects are marked skipped, not applied. Results and timings appear
under each phase in the summary.

`fleet run` keeps the host roster for build and deployment phases and shows
project rows during Terraform phases. `fleet deploy` has no Terraform phases.

### Live concurrency and timing

`+` (or `=`) increases the displayed admission limit by one; `-` decreases it
(minimum one), letting admitted work drain without cancellation. The first
adjustment establishes one session-wide target for new work in all remaining
waves and stages, including deployment. It does not change Nix/compiler thread
counts. The footer advertises controls only for a live adjustable local pool.

Snapshot and Deploy admit one dependency level at a time. Acquire checks parent
readiness in selection order, then admits all eligible hosts to one pool. A slow
image or model pull does not block hosts in a later deployment level; the same
global and per-domain limits still apply.

For native remote builds, `--build-host-deploy-mode=auto` normally pulls from CI
on the target. If the target cannot resolve or connect to the cache, fleet
relays from the workstation over the target's existing SSH route. If the
workstation also cannot reach the cache, `cache relay via <owner>` reads the
same HTTP(S) URL through the registry owner's inventory SSH route. Neither a
workstation route to the private cache IP nor a second cache URL is required.
The owner must be able to reach the publisher and allow SSH forwarding.
Signature, TLS, missing-path, and target SSH failures do not select another
route. Explicit `cache` stays target-only; `local-copy` uses the workstation's
network. Overriding the publisher URL or host does not authorize an owner relay
for a different endpoint.

Before adjustment, existing stage defaults apply: `--build-jobs` for builds,
`--jobs` / `--deploy-jobs` for deployment stages, and `--jobs-per-domain` /
`--deploy-jobs-per-domain` for each domain's initial allowance. The displayed
startup limit reflects remaining work under those defaults, not an unreachable
global cap. Manual adjustment replaces soft startup limits with the one global
target; it does not increment separate domain budgets.

Optional `--jobs-per-domain-max` (`--deploy-jobs-per-domain-max`,
`NIXBOT_JOBS_PER_DOMAIN_MAX`) remains a hard domain ceiling even after manual
adjustment. Dependencies, control-plane exclusivity and backend restrictions
also remain authoritative. A higher target is capacity, not a promise to start
work blocked by those constraints. Saturated keys and keys outside an active
pool have no effect or feedback; accepted targets persist until the invocation
exits. Controls are shown only while adjustable work is active—not during
exclusive builds, stopped admission, cleanup or unrelated infrastructure phases.
The handler remains attached across phases; no stage needs to re-enable it.
Accepted key hints briefly flash pink-red; changed concurrency limits and
running counts flash with them. Feedback fades after 800ms without adding log
lines or timers per key. `NO_COLOR` and redirected output remain plain.

The target is absolute, not a delta from each stage's defaults. For example,
with `--jobs 8`, pressing `+` while a two-host level shows `limit 2` selects
`limit 3` for the remaining invocation—even when the next level has ten hosts.
Further presses adjust that chosen limit; they do not restore stage defaults.

The initial host roster is a compact parent tree: every root is a clean `-` list
item, descendants use tree branches, parentage is structural, host names use the
stable Nixbot identity palette, and muted parentheses show only a differing
target plus `via <route>` when applicable. Exact execution source is printed
once as invocation metadata, immediately before build strategy; build strategy
reports the requested value first and the resolved backend as muted metadata,
e.g. `auto (nix)`. Live phase headings keep the phase/title on one line and wrap
only phase-local occupancy, outcomes and elapsed time into indented muted
continuation lines at semantic boundaries. Final summary headings use the same
two-tier grammar: result first, then elapsed metadata on an indented muted line.

Timings are always visible. Each host row uses compact stage/outcome language
such as `build done`, `acquire skip`, `deploy blocked` and `health skip`. Benign
skips are muted; blocked, deferred or unavailable nonfatal states are
warning-colored while still counted as skipped for phase accounting. Real
failures retain their diagnostic detail. Each row accumulates all its work in
the current stage, including retries/finalization but excluding scheduler queue
gaps; step changes never reset that total. Distinct current-step time appears
alongside it. Completed stages retain counts and wall times. Final `Hosts:` rows
render a composable typed result (`milestone + qualifier`) plus measured-only
timing metadata, e.g. `app  acquired, fail deploy [b2.8s s327ms a23s d11s]`. The
timing keys are `b` build, `s` snapshot, `a` acquire, `d` deploy, `h` health and
`c` bootstrap check; each value keeps a compact explicit unit and
skipped/not-run phases are omitted. Host names retain the stable Nixbot identity
palette. Successful skip rows that stop before the command's final host goal are
wholly dimmed; warning/failure skip-like outcomes retain their semantic color.
Live `elapsed` is the current stage's wall time; total runtime appears once in
the final summary heading. Neither is the sum of parallel host durations.
Completions update as each host finishes.

Canonical `fleet` parsing and help share one Clap command schema. Commands and
Selection, Build, Deployment, Repository, CI, Behavior and Authentication
options are therefore declared once; environment-derived defaults are overlaid
only when CLI values are absent. The Rust `nixbot` test binary translates
compatibility arguments before entering that same parser. Help respects the
actual terminal width rather than Clap's default width cap, so wide terminals
keep option/help rows dense while narrow terminals wrap naturally. Terminal help
uses a restrained cyan/green/yellow Clap palette while redirected/NO_COLOR
output stays plain.

The startup `Source:` line identifies the exact execution source: short commit
SHA plus an applied-content fingerprint for staged changes. `dev-build`
identifies a mutable checkout; full source identity annotates existing
diagnostics best-effort without changing run success or empty-log retention. It
describes the requested candidate, not a claim that every target activated it.

### Logs and cancellation

Human output follows the same progress grammar as move commands. Interactive
terminals keep one active status line, redirected output emits stable start and
completion lines, and GitHub Actions mode uses groups and annotations. Normal
output is concise. `--verbose` streams detailed command output, automatically
attributed for multi-host phases; attribution stays stable across exclusive
substeps, draining and cancellation while the phase is active. Failure
diagnostics retain raw, uncolored stdout, stderr, status, and duration files in
the reported private diagnostics directory. `--prefix-host-logs` forces
attribution; an explicit false `NIXBOT_PREFIX_HOST_LOGS` disables the automatic
behavior. Verbose lines are muted gray so phase progress stays dominant, with
errors in red and warnings in a milder amber. On a terminal they render as a
bounded live tail in the same overwriteable region as the dashboard, with one
blank row between the tail and the dashboard, a blank row before the key footer,
and the whole region sized to the viewport, so the stream is cleared and redrawn
like progress rather than appended. Redirected output still appends plain lines.
Native fleet runs on an interactive terminal capture the `v` key and advertise
it in a footer while running; an active scheduler also advertises `+/-`:
`keys: +/-: concurrency · v: verbose · ctrl-c: cancel`. A `● Logs` header opens
the block whenever verbose is on, naming the active view and when the oldest
line it holds was recorded (`● Logs · run · since 14:32:05`). Outside the Errors
view, the footer shows `ctrl/alt-e: view errors` in red if any error is
retained, or `ctrl/alt-e: view warnings` in amber if only warnings are retained.
The shortcut works even with logs closed. `v` opens directly to Errors when
errors are retained; `ctrl/alt-r` switches to the live Run view. Hiding drops
the live ring but preserves the Errors view's bounded digest of errors and
warnings, with two lines of context on each side and `...` between non-adjacent
excerpts. On narrow terminals the error shortcut takes priority over ordinary
hints, and the escalating `ctrl-c` label is kept. No hint is printed after the
run summary. The `since` label always dates the oldest line the shown view still
holds, so it restarts with the ring after a hide and moves forward as older
lines are evicted, while the errors view dates its own retained digest. Agent
jobs share that one section, so `--nixbot-deploy` behaves like a native run, and
the section renders even while a wait owns no dashboard. When a view is taller
than the window, `ctrl-k`/`ctrl-j` (or `alt-k`/`alt-j`) scroll by lines and
`ctrl-h`/`ctrl-l` (or `alt-h`/`alt-l`) by pages, and the separator row below the
logs becomes a muted `▲ N above · ▼ M below · ctrl/alt-h/j/k/l: scroll` marker.
Ctrl-C is a two-step confirm whose footer label tracks the escalation (`cancel`,
`confirm cancel`, `force exit`): the first press only arms the cancel, a lone
first press expires after the confirmation window without cancelling, the
confirmed second press cancels gracefully (waiting for an in-flight activation),
and the third press forces an immediate exit. Once the cancel is confirmed, a
`Cancel interrupt received · cancelling` line appears just above the footer.

The installed `nixbot` still runs Bash. Its forced commands, repository sync, CI
workflows and agent deployment adapter must switch together after parity review.
Cargo tests the native entry point, but `az-cli` does not install a competing
`bin/nixbot`.

The operator checkout may be behind the authoritative branch because the
controller publishes projection commits. It may not have unpublished commits or
divergent history; the dispatcher fails closed on either condition. The
controller's private checkout, not the operator checkout, remains the only
publication worktree.

## Native configuration

For ordinary inventory, SSH, logs, service, and fleet operations, the manager
can evaluate the repository's existing Nixbot inventory directly. When invoked
from the repository root or any directory below it, the manager discovers the
root and uses `hosts/nixbot.nix` automatically:

```console
az host list --group production
```

`--config` / `AZ_CONFIG` selects an explicit inventory, including standalone
JSON policy, for direct operations and explicit local workflows. `--repo-root` /
`AZ_REPO_ROOT` selects a specific repository when discovery should not start at
the current directory.

Public manager settings use `AZ_*`. No environment setting moves a journal. The
installed controller and agent use `NIXBOT_EXECUTOR_KIND=managed` for fleet
policy. This does not select workflow authority.

Nix and JSON inventories and new Nix transfer declarations default to
`/run/current-system/sw/bin/az-agent`. Stored job endpoints are not rewritten.

For a Nix inventory, the sibling `*.override.nix` file is applied automatically
with Nixbot's recursive attribute-set merge semantics. Override its location
with `AZ_CONFIG_OVERRIDE` or, at lower precedence,
`NIXBOT_CONFIG_OVERRIDE_PATH`. An empty overlay does not name a file. Managed
execution and CI forwarding reject explicit overlays even with `--no-override`.
Host commands use the effective operator user/key, while host-agent, migration,
and backup traffic keeps the primary Nixbot user/key. Every proxy hop resolves
its own effective operator transport.

Plain identity paths are used directly. An identity ending in `.age` is
decrypted lazily into a private process-owned temporary directory, cached for
the process lifetime, and removed on exit. `AGE_KEY_FILE` selects the decrypt
identity; otherwise the manager checks the same user and Nixbot identity paths
as Nixbot. Decryption happens in-process with the RustCrypto `age` crate, so
there is no external Age program and no program-path override; `age-plugin-*`
identities and passphrase-protected keys are unsupported. With `knownHosts`, the
manager uses strict checking against a private copy. Without pins it uses
`accept-new` with an initially empty per-process file, not persistent trust.
[Controller agent forwarding](#controller-ssh-trust) refuses that fallback. The
manager does not use the operator's persistent SSH configuration or trust store
for repository inventory.

It maps Nixbot targets, users, nested proxy hops, groups, resource IDs, and
deployment identities without a generated mirror file. Proxy hops are resolved
from inventory to concrete OpenSSH commands, with an explicit null OpenSSH
configuration and global trust store, so they do not depend on ambient aliases
or credentials. Repository config names controller and transfer-broker
capabilities independently; workflow and deploy routes use only the controller,
while data movement uses only the transfer broker. For moves, the adapter also
derives the target's existing parent as its provisioning endpoint, endpoint
deployments for target setup, and the stack's shared proxy role for cutover and
rollback. An explicit JSON policy is therefore optional and is reserved for
standalone or unusual infrastructure whose controller, routes, or polling policy
cannot be inferred safely. Repository inventory uses this capability shape:

```nix
config = {
  controller = "controller";
  transferBroker = "broker";
  builders = ["builder"];
  registries.nix = {
    host = "builder";
    url = "https://cache.example.invalid";
  };
};
```

These values are canonical host resource IDs, not SSH aliases. The first builder
is Nixbot's default unless the operator passes `--build-host`. Registry entries
remain protocol-specific so a future `registries.podman` does not inherit Nix
cache semantics. Neither `ci.host` nor `buildCache` grants workflow controller
or transfer-broker authority. Set both roles explicitly, even when colocated.

```json
{
  "schema_version": 1,
  "controller": "controller",
  "transfer_broker": "controller",
  "adoption_stability_interval_ms": 2000,
  "ssh": {
    "program": "/run/current-system/sw/bin/ssh",
    "args": ["-o", "StrictHostKeyChecking=yes"],
    "connect_timeout_seconds": 10,
    "agent_poll_interval_ms": 1000,
    "job_timeout_seconds": 86400
  },
  "hosts": {
    "source": {
      "address": "192.0.2.10",
      "user": "operator",
      "proxy_jump": "bastion",
      "nixbot_deploy": { "host": "source-real" },
      "agent_prefix": ["/run/wrappers/bin/sudo", "-n"],
      "broker_ssh_args": []
    },
    "target": {
      "address": "192.0.2.20",
      "user": "operator",
      "nixbot_deploy": { "host": "target-real" },
      "agent_prefix": ["/run/wrappers/bin/sudo", "-n"],
      "broker_ssh_args": []
    },
    "bastion": {
      "address": "bastion.example.test",
      "user": "operator",
      "proxy_command": "cloudflared access ssh --hostname %h"
    },
    "controller": {
      "address": "local",
      "local": true
    }
  },
  "operation_routes": {
    "deploy-target-gated": {
      "executor": "controller",
      "resource": "controller:nixbot",
      "kind": "nixbot_deploy",
      "nixbot_deploy": { "endpoint": "target" }
    },
    "deploy-cutover": {
      "executor": "controller",
      "resource": "controller:nixbot",
      "kind": "nixbot_deploy",
      "nixbot_deploy": {
        "host": "proxy",
        "nix_config": "proxy-target"
      }
    },
    "deploy-rollback": {
      "executor": "controller",
      "resource": "controller:nixbot",
      "kind": "nixbot_deploy",
      "nixbot_deploy": { "endpoint": "source" }
    }
  }
}
```

Executors are inventory names, `$source`, or `$target`. Preflight and dispatch
use the same resource on that executor. Unless the route supplies `resource`,
setup and cutover use the target's resource and rollback uses the source's. This
includes endpoint aliases and distinct Incus projects on one controller.

Routed kinds are `named`, `transfer`, `verify_transfer`, `file_state`, `ready`,
`provision`, and `deploy`, plus the typed `nixbot_deploy` controller capability.
A routed phase boundary may also name its `phase_projection` executor and
resource; that owner applies the allowlisted effect directly instead of
initiating a deployment. A Nixbot request keeps the real connection `host`
separate from its optional `nix_config`; the corresponding Nixbot CLI uses
`--host`/`--hosts` and `--nix-config`. A move requires strict deployment of
`host` and every additional `required_hosts` entry. A successful dependency
cannot stand in for the endpoint. For reusable move inventories,
`{"endpoint":"source"}` and `{"endpoint":"target"}` resolve the selected host's
`nixbot_deploy` request; literal requests remain available for fixed
infrastructure or ingress routes. Only declarative boundary actions are routed.
Setup skips deployment when the target agent is reachable and exposes matching
named data roots; otherwise it optionally provisions the target and deploys it
held. Cutover and rollback require their respective routes except for typed
instance moves, where routes are optional. A controller host agent can continue
an accepted Nixbot/repository deployment if the manager disconnects.

Seed, final copy, reverse copy, verification, and backup are not profiles. The
manager resolves source and target data roots by stable name, requires identical
exact-subtree exclusions, and persists the immutable path mapping in its
transaction before the first copy. Legacy `data_paths` remain an identical-path
shorthand.

Preflight asks the transfer broker to resolve each planned copy or verification
without submitting it. A reverse copy uses the target's resource and swaps the
paths, keeping the same exclusions. Verification alone doesn't request a copy.
Rollback before target activation still checks declarations and routes but
doesn't need a broker for data transfer.

The manager submits the mapping and pinned endpoints to the configured transfer
broker. Its durable job delegates the existing Nixbot identity through a
short-lived forwarded SSH agent; this broker-scoped transfer credential is
separate from the operator agent lent to a phase command for Git publication.
Rsync and tar payloads travel directly source-to-target. No peer key,
target-side credential, controller staging tree, or additional listener is
required. `broker_ssh_args` describes reachability from within the managed
network independently from the manager's ordinary SSH path.

Each inventory host may set `host_resource` to the Nix-generated aggregate
resource ID for whole-host backups and moves. It defaults to
`host:<inventory-name>`. Source and target IDs may differ, so host renames do
not require aliasing their manifests. Hosts may also declare `groups`;
`host list --group NAME --hosts SELECTORS` supports exact names, `*`/`?` globs,
`all`, and ordered `-` exclusions while failing closed when a selector matches
nothing. Remote rsync inherits `agent_prefix` by default, so an ordinary
`nixbot` inventory entry with `agent_prefix = ["/run/wrappers/bin/sudo", "-n"]`
reads root-owned data while retaining numeric owners, ACLs, and xattrs. Set
`rsync_prefix` explicitly only when its privilege boundary differs.

## CLI

Use `--config` for a standalone inventory, or omit it to discover the checkout's
Nixbot inventory. For routed workflow commands, omitting both the path and the
authority selects the configured controller.

`host create` records ownership in `hosts/<host>/.az.json` and pairs each
registration with `# az:<host>:begin` and `# az:<host>:end`. Regeneration and
deletion require the complete set. Do not rename just the marker or mix old and
new delimiters; AZ refuses legacy ownership rather than adopting it.

The public surface is noun-first: each movable entity owns `move`, durable
continuations use `prepare`, `run`, and `close`, and logical services cannot be
mistaken for raw systemd units. Mutations execute by default; pass `--dry` for a
strictly read-only plan. Inspection and log commands require neither. Host-agent
job submission is an internal orchestration protocol. Operators use
`job show|list|retry` to inspect or explicitly retry its durable records.

```console
az --config /etc/az/inventory.json host list
az --config /etc/az/inventory.json host list \
  --group production --hosts 'all,-*dev*'
az --config /etc/az/inventory.json host show target
az --config /etc/az/inventory.json host logs target --since today --output text
az --config /etc/az/inventory.json host logs target --since today -f --output json
az --config /etc/az/inventory.json host ssh target
az --config /etc/az/inventory.json host exec target -- uname -a
az --config /etc/az/inventory.json host reboot \
  --group production --hosts 'all,-*dev*' --jobs 8 --dry-run
az --config /etc/az/inventory.json host gc \
  --hosts target --delete-older-than 7d
az --config /etc/az/inventory.json host gc \
  --hosts target --all-generations --dry-run
az --config /etc/az/inventory.json host clean \
  --hosts target --scope deploy
az --config /etc/az/inventory.json host drain target \
  --owner maintenance-20260801 --dry-run
az --config /etc/az/inventory.json host activate target \
  --owner maintenance-20260801
az --config /etc/az/inventory.json host holds target
az service status mail
az service logs mail --output text
az service logs mail -f --output json
az --config /etc/az/inventory.json service status mail --host target
az --config /etc/az/inventory.json service restart mail \
  --host target
az --config /etc/az/inventory.json unit status target mail.service
az --config /etc/az/inventory.json unit logs target mail.service -f
az --config /etc/az/inventory.json unit restart target mail.service \
  --scope user --user service
az --config /etc/az/inventory.json resource describe target service:mail
az --config /etc/az/inventory.json resource logs target service:mail
az --config /etc/az/inventory.json resource logs target service:mail -f
az --config /etc/az/inventory.json resource hold show \
  target service:mail
az --config /etc/az/inventory.json resource hold acquire \
  target service:mail \
  --owner move-20260801

az service move mail calendar \
  --from source --to target --dry-run
az service move mail calendar \
  --from source --to target
az --controller local --config /etc/az/inventory.json \
  host move --from old-corp --to new-corp --dry-run
az --controller local --config /etc/az/inventory.json \
  instance move app-instance --from-controller old-controller \
  --to-controller new-controller --from-project old-project \
  --to-project new-project

az transaction create --spec ./multi-host-move.json --dry-run
az transaction create --spec ./multi-host-move.json

az --repo-root "$PWD" host create incus example \
  --stack production --incus-parent virtualization-host \
  --incus-ipv4 192.0.2.210 --group production --dry-run
az --repo-root "$PWD" host build example
az --repo-root "$PWD" host create physical physical-example \
  --disk /dev/disk/by-id/nvme-example --boot-mode efi \
  --swap-size-mib 65536
az --repo-root "$PWD" host build physical-example \
  --offline-cache /media/live-usb/nix-cache
az --repo-root "$PWD" host install physical-example \
  --root /mnt --offline-cache /media/live-usb/nix-cache --wipe-disks --dry
az --repo-root "$PWD" host delete example --dry-run

az transaction prepare TRANSACTION_ID
az transaction run TRANSACTION_ID
az transaction close TRANSACTION_ID
az transaction close TRANSACTION_ID --rollback
az transaction close TRANSACTION_ID --complete --force
az transaction resume TRANSACTION_ID
az transaction resume TRANSACTION_ID \
  --supersede-failed-job
az transaction show TRANSACTION_ID

az service wipe mail \
  --host target --id reset-mail-target --dry-run
az service wipe mail \
  --host target --id reset-mail-target \
  --owner EXISTING_MIGRATION_ID
az resource wipe target service:mail \
  --id reset-mail-target

az --config /etc/az/inventory.json \
  backup create resource service:mail --from source --to source \
  --id backup-20260801

sudo -n az --config /etc/az/inventory.json \
  backup create service mail --from source --to backup-host \
  --to /srv/backups/mail --id backup-20260801

sudo -n az --config /etc/az/inventory.json \
  backup create host source --to /srv/backups/source \
  --id backup-20260801

az backup create --spec ./heterogeneous-backup.json
az backup show BACKUP_ID
az backup list
az backup verify BACKUP_ID
az backup resume BACKUP_ID
az backup abort BACKUP_ID
az backup restore BACKUP_ID --from backup-host
az backup rollback BACKUP_ID
az backup activate BACKUP_ID
az backup delete BACKUP_ID
az backup prune --older-than 30d --keep-last 3 --dry-run

az --config /etc/az/inventory.json job list source
az --config /etc/az/inventory.json job show source \
  --job-id backup-20260731
az --config /etc/az/inventory.json job retry source \
  --job-id backup-20260731
```

All host, service, unit, and resource log commands support `--output text|json`
for both bounded snapshots and `--follow`/`-f`; text is the default. JSON is
emitted as one journal object per line rather than an unbounded array. Both
snapshot and follow keep stdio attached through the resolved Nixbot transport,
so Ctrl-C behaves normally and a non-zero remote status fails the command.
`--lines` bounds snapshots and selects the initial followed entries. User-scoped
targets run in their declared user-manager owner's journal context; mixed
resources use one concurrent stream for the system and for each distinct user.
`host holds` lists all enforced holds and `resource hold show` inspects one
without mutation. Transaction-owned `host drain`/`activate` and
`resource hold acquire`/`activate` remain the explicit manager mutation
boundaries.

`transaction resume` is the single operator recovery command. For a projected
transaction it refreshes and validates the already-published projection, then
converges only the missing actions up to that desired phase. A current record
without a projection is an incomplete registration and cannot be resumed. If
controller or repository policy intentionally changes after a job has terminally
failed, add `--supersede-failed-job`. The manager checks the exact job and child
transaction IDs on the executor, preserves the failed record and assigns the
same step a new attempt ID. For a transfer, inspect the configured broker, not
the source or destination. A pending, running or mismatched job cannot be
superseded. Nor can a compound Incus step be replaced based on one sub-job.

If a deployment command fails after dispatch or the worker restarts during the
switch, `job show` reports an unconfirmed outcome. Inspect the target and
confirm a new attempt is safe before using
`transaction resume --supersede-failed-job`. A standing controller retry setting
cannot make that decision.

The flag retries only the pending action under the exact projection retained by
the journal. It cannot adopt an interrupted result, publish new intent or finish
closeout. If a rollback failed during close, retry it only after the rollback
projection is published. Inspect the result, then use plain
`transaction resume ID` to continue closeout. Likewise, retrying preparation
does not start a waiting cutover. Check `remaining_actions` in JSON for later
runtime work. An unprojected move or already deployed closeout rejects the flag.

The one-argument service form is repository-aware. `--scope` selects one exact
canonical or placement scope, while `--stack` limits lookup to all scopes of one
stack; the flags are mutually exclusive. Within that selection, prefer the
unique stable placement, then the configured default scope, then a unique
canonical scope. Ambiguous bindings fail closed: use `--stack` or `--scope`. A
move additionally requires a stable owner and exact resource declarations on
both hosts. The manager binds the placement's inventory identity to the declared
agent resource (for example, `service:mail`); it does not infer the host from a
network address or substitute a route executor for the writer. Grouped units and
user ownership remain agent metadata. `--host` bypasses placement while still
resolving the declared resource when a repository is available. Raw systemd
operations are deliberately separate under `unit <verb> HOST UNIT`; this
standalone surface cannot be confused with a logical service lookup.

Service authors can declare optional `bindingAliases` on the owning native
service, Podman instance, or explicitly managed service group. The module
derives the exact resource binding; aliases never change the managed resource
identity or durable state. Prefer this API to authoring internal registry
entries or relying on resource-name suffixes.

`service wipe` and `resource wipe` are destructive, metadata-owned reset
operations. The manager generates or accepts one stable wipe ID. By default it
uses that ID to own the durable hold; `--owner` instead reuses an existing hold
such as the target side of an open migration. It proves every declared service
inactive, then submits one recoverable agent wipe job. The agent accepts only
its current declared data roots, preserves each root directory and exact
excluded subtrees, removes all other contents, verifies emptiness, and leaves
the resource held. Repeating the same `--id` and `--owner` is idempotent;
changing its resolved declaration is rejected as job drift. Wipe never creates a
backup and never releases or starts the resource. It is not required before
`backup restore`, whose exact-mirror copy already replaces existing contents
after creating a pre-restore safety snapshot.

Physical generation uses typed partition sizes and reusable `ab-system` Disko
primitives. Storage and LUKS UUIDs survive forced unrelated updates and rotate
only with `--fresh-storage-ids --force`. If `--hardware-config` is omitted, AZ
probes hardware through its narrow privilege adapter.

An offline build archives the flake and caches the system, disko script, AZ, Nix
and installer closures before atomically publishing
`<cache>/az/hosts/<host>.json`. Live install verifies the exact system and disko
outputs without network fallback before touching disks. The only supported mount
root is `/mnt`, as compiled into the disko script.

Use a fresh cache for new builds. AZ refuses predecessor and mixed media for
both build and install. Use the original release for old media. The v1 `manager`
field still identifies the packaged CLI closure.

Whole-instance items capture the source and target controller, remote, project,
instance identity in the immutable transaction. `instance move` persists the
record, durably reserves and stops the target, then performs the initial
verified seed. A single controller agent executes both Incus endpoints;
`--executor-controller` selects it when the source controller is not the common
executor. No manager-side Incus command or peer key is required.

`prepare` durably gates and stops the source, records whether it was originally
running, creates an owned safety snapshot, finishes the authoritative refresh,
and verifies both endpoints and the target ownership markers while leaving both
stopped. The typed stop request is part of each hold, so controller boot
reconciliation re-enforces it after Incus starts. Only `cutover` starts the
target. Rollback starts the source only when it was active before prepare;
otherwise it releases the source still stopped, while the inactive target stays
held until `close`. The safety snapshot is deleted only by `close`. Existing
unmarked targets fail closed unless the initial record explicitly uses
`--adopt-existing-target`. Adoption does not override a conflicting ownership
namespace. Moves write `user.az.source-*` and use `az-*` snapshots. For
`transaction create --spec` and `backup create --spec`, each instance item must
include `"policy": {"identity": "az"}` alongside any other policy settings.
Typed commands set this automatically. Never add it to a retained record; use
the [original release](docs/state-cutover.md#incus-recovery) instead. Before
close releases the inactive endpoint, it disables that instance's Incus
autostart flag so a later controller reboot cannot revive the old writer.
Stateful VM runtime preservation requires a fresh low-level copy target and is
intentionally rejected by the orchestrated move because its prepare contract
proves the source stopped before final copy. Whole-instance snapshot/export
backups remain fail-closed until their typed artifact adapter is implemented.

`backup create resource` reads the resource's `backup_consistency`. Live
resources are copied directly. Quiesced resources are durably held, proven
inactive, backed up, and then restored to the exact set of services that was
active before the hold. Services that were already stopped remain stopped. Any
backup failure leaves the hold in place for an explicit retry or recovery.

`backup create service|resource|host|instance` is the typed, record-oriented
interface. `--from` is an inventory host for service/resource items; host and
instance forms carry their source explicitly. Repeat `--to` for any mix of
inventory-host and absolute controller-directory destinations. The immutable
record expands this to an item-by-destination copy matrix and resumes only
incomplete cells. Heterogeneous sources use `backup create --spec`. The manager
resolves all data roots from source metadata unless the specification pins an
exact matching declaration; arbitrary remote paths are not accepted.
Controller-directory backups use the controller's normal inventory SSH identity
and the same `nixbot` sudo path as other native host operations.
Controller-directory execution requires local root so the receiver and
independent verifier can reproduce owners, ACLs, xattrs, and restrictive modes.
Configure the inventory identity path explicitly so the sudoed manager does not
depend on a user's home directory or forwarded agent. Every transfer uses rsync
first, falls back to tar-over-SSH, and verifies a fresh source manifest against
the destination before a quiesced source is restored. A failure leaves the
source held.

Each completed matrix cell records a typed immutable artifact: either an exact
controller directory or a host/resource/snapshot identity. `backup restore`
selects one destination that contains every item, persists that intent, and
acquires every source hold before overwriting any data. It then creates and
records a verified pre-restore safety snapshot for every item. The restored
resources remain held. `backup rollback` restores only overwritten items from
those safety snapshots, in reverse order, and also remains held. Only
`backup activate` releases the holds and starts the services that were active
before restore; it never starts a previously stopped service.

Host-to-host restore uses the same controller-brokered, direct Nixbot transfer
lane as backup. The source agent accepts only paths that correspond exactly to
the selected resource and snapshot below its configured backup namespace.
Controller artifacts are re-derived from the immutable record before restore or
deletion, so a persisted arbitrary path cannot become a deletion target.
`backup delete` durably deletes each artifact and any pre-restore safety
snapshots, then retains the record as a `deleted` tombstone. `backup prune`
groups records by their exact authority set and destinations, keeps the newest
`--keep-last` records in each group, and selects only terminal records older
than `--older-than`. Use `--dry-run` to inspect the exact selected IDs first.

Mutating migration and backup actions execute by default. Move creation `--dry`
writes no journal and asks the relevant agents only to describe and
readiness-check resources. If setup must first create an unreachable target, the
report validates setup and marks seed preflight as deferred until that target
exists. Before submitting a mutation, the manager asks the selected agent to
materialize resource policy into one complete versioned `JobSpec`. The manager
checks the job and transaction IDs, resource, projection, full operation,
expected service state and any supplied data-root mapping. Only the agent
resolves host policy. The manager submits the original document, including
unknown policy fields. The agent persists it before execution and rejects
same-ID drift. The manager checks the full specification again on submission,
reuse, retry and each poll, before displaying progress or accepting success. A
transport drop can be polled through. A mismatched reply stops the operation; it
does not prove the original job stopped.

External processes are invoked through structured Rust adapters. A shared
`CommandSpec` and `cmd!` builder preserve argv and environment boundaries, bound
captured output, and redact marked secrets. Program-specific modules own Incus,
Podman, Nix, systemd, privilege, and installer vocabulary; orchestration does
not build shell command strings.
