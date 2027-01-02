# AZ architecture

## From declarations to a selection

- [File manifests](../../pkgs/az-cli/src/fleet/graph/manifest.rs) and
  [flake inventory](../../pkgs/az-cli/src/fleet/graph/flake.rs) feed the
  [same graph](../../pkgs/az-cli/src/fleet/graph.rs). Resolve services and
  resources by kind and scoped name. Check explicit Terraform state identities
  globally. Report both owners on conflict, not the state identity. The graph
  deduplicates whole owners; rollback still requires one selector. Ordering
  never selects a target. A cross-stack import is a check, not an implicit write
  grant. On ordering failure, follow unresolved predecessors to the first
  repeat. Report that cycle separately from the full blocked set.
- [Graph commands](../../pkgs/az-cli/src/fleet/graph/commands.rs) expose the
  selection. `graph --all-stacks` combines normalized stack roots and rejects an
  empty union before project or inventory defaults can apply. `graph --provider`
  and `graph --category` match labels on targets, not through bindings. Check
  every requested label, but select each matching target once. These graph-only
  selectors reject unknown labels, mixed selectors and grants. `graph --dot`
  labels each hard edge once with input/output names, explicit requirements and
  readiness gates. Hard edges supersede duplicate ordering links. Trace diagrams
  use the filtered reasons. Links between selected impact producers use
  declarations directly: only unfiltered multi-root traces have them. These
  producers stay out of the JSON consumer list. No external renderer or
  execution data.
- `graph --details` and `plan --flake DIR --details` share the same projection,
  including unplanned roots in mixed previews. Both use the scoped service and
  resource names from `bindings` and show declared output types and the
  Terraform readiness output name, not values. Keep these separate from the
  selected Nix package output. Details reuse the ordering pass's one-based
  waves. `wave_set_by` names direct predecessors in the preceding wave, with
  hard dependencies taking precedence over `after`. Inspection and execution
  share engine and workspace defaults. `graph --why ID` follows hard
  dependencies within the ordered selection to identify the roots that need that
  target. Its `check_only` list uses the selected nodes' import status, not
  scope changes along a path. An unused output has no path and lists no imports.
  `graph --impact` finds downstream consumers across the full declaration and
  shows their scoped selectors using the same projection as `--details`. For
  multiple producers, `by_root` traces through other selected producers while
  the combined `consumers` map excludes them. Intersect declared project and
  stack roots with both consumers and downstream producers to report affected
  entry points without expanding selection. Both traces distinguish explicit
  `requires`, typed `inputs` and `readiness_outputs` on traced links, never
  values or grants. Repeated `--from-output` names form one set at a single
  producer. Keep only matching reads there. If the set includes readiness,
  follow every hard edge there, even a bare `requires`. Downstream links are
  unfiltered. For `by_output`, `--impact` follows downstream links from each
  export's direct readers. `--why` uses one reverse walk to attribute selected
  roots to those readers. A selected readiness gate covers all roots in the
  combined trace. The producer never reads its own output.
- Flake plans and the artifact driver share package output selection and store
  path validation. Both implicit `out` and named outputs must carry the selected
  derivation and output in their Nix string context. Build that exact output.
  The inventory check runs even for packages alone. Only execution checks output
  presence or builds. Flake planning and local execution reject NixOS exports
  and inputs other than `connection.host` on selected targets. Inspection still
  shows declarations. `plan --flake DIR --nix-only` keeps Terraform nodes
  unplanned and NixOS runtime addresses unresolved. `--status-file` compares
  only NixOS systems. On profile drift, `desired_matches` identifies the
  matching generation, if any. Missing rows, unavailable observations and
  missing profiles have distinct reasons derived from saved facts, not report
  diagnostics. Installed blockers retain precedence for the transition.
  `blocking_hosts` lists only required hosts whose own transition blocks. Use
  that set for exit status and to propagate `waiting_for` through hard
  dependencies, including packages and unplanned Terraform nodes. Saved plans
  follow those links to collect each selected root's own and inherited blocking
  hosts in `blocked_roots`. Separately, `root_changes` traces generation
  differences by passing selected roots back through all hard edges in reverse
  graph order. In one such pass, details collect imported prerequisites per root
  (`check_only`) and the other selected roots that need each target
  (`required_by_roots`). Neither changes admission.
- [Local execution](../../pkgs/az-cli/src/fleet/graph/execution.rs) rechecks
  hard ancestors in graph order before use and before committing a change. A
  driver error preserves earlier outcomes and traces known blockers through hard
  dependencies in graph order. Local reports use the same `blocked_roots`
  traversal as saved plans but only follow `waiting_for` to its terminal
  producers. Never infer a blocker from unassessed work alone or retain output
  values or reusable authority. Keep the
  [local CLI contract](../../pkgs/az-cli/README.md#run-a-local-deployment)
  distinct from managed command defaults.
- [Managed resume](../../pkgs/az-cli/src/fleet/native/transition.rs) checks each
  [receipt](../../pkgs/az-cli/src/fleet/plan.rs) against its predecessor. A
  writer may advance without changing the unit, goal, candidate, preimage or
  promotion mode. The [target](../../pkgs/az-cli/src/fleet/deploy.rs) rejects
  malformed or truncated receipts. Observation, profile recovery and veto review
  require successful systemd queries and no queued job before treating a writer
  as idle. After health succeeds, confirm the completed switch again before
  releasing the matching lease. A separately
  [reviewed pre-switch veto](../../pkgs/az-cli/README.md#recover-a-native-switch)
  permits only fresh admission on the unchanged preimage, never a replay or a
  success verdict.
- [Forced admission](../../pkgs/az-cli/README.md#force-admission-for-a-fresh-switch)
  applies to directly selected, deployable hosts, not implicit dependencies. Use
  normal selection, exclusions and waves. Treat each forced target as required.
  Ignore prior outcomes but bind each host's latest checkpoint (including
  absence) and both generation paths to its own snapshot. Recheck with writer
  exclusion before superseding `latest`. Keep generation admission and
  verification; never assume the starting state is a rollback target.
- [Host jobs and holds](../../pkgs/az-agent/README.md#durable-operations)
  outlive the caller. After a lost response, reconcile with the target's
  recorded attempt and actual state before another mutation. Reusing a
  successful activation job requires its release and the current start grant. A
  later hold revokes the grant, not the job history. At the agent-free boundary
  the [pristine-state check](../../pkgs/az-agent/src/state.rs) tolerates only
  empty scaffolding and the two idle, empty, singly linked store mutexes
  (`state.lock`, `jobs/jobs.lock`) in the agent state directory.
- [`az agent relocate`](../../pkgs/az-cli/src/fleet/relocate.rs) is local
  maintenance in the operator CLI, not an installed helper or fleet transition.
  Installed state users share a lock on the directory; the mover takes it
  exclusively and locks the idle mutexes (also `jobs/execution.lock`) through
  one no-replace rename. The switch inherits the open directory and checks the
  incoming path names that inode.
  [Reversal](../../pkgs/az-cli/docs/state-cutover.md#move-an-idle-nixos-agent-online)
  uses the same command. Controller bindings and retirement rules do not change.
- [Generation admission](../../lib/services/az-agent/generation-preflight.sh)
  rejects deferred projection changes. For an idle OS upgrade, every registered
  adapter must explicitly prove boot safety. The running v1 dispatcher can relay
  the placement adapter's proof through structured dry admission. Never retry a
  veto. The incoming pre-switch check repeats admission across profile
  promotion. A loader refresh after a live switch still requires all three paths
  to agree.
- [Durable jobs](../../pkgs/az-agent/src/job.rs) keep the wakeup until the queue
  drains. Preserve the last progress if the worker exits. A failed switch
  command after dispatch can mean a lost reply or a partially changed fleet.
  Block retry and automatic supersession. Even a configured retry projection
  needs operator review of the target before
  `transaction resume --supersede-failed-job`. The
  [manager](../../pkgs/az-cli/src/agent_adapter.rs) checks the job and child
  transaction IDs on the executor. Broker transfers use the broker host, never
  the display label or a guessed endpoint.
- [Broker preflight](../../pkgs/az-cli/src/agent_adapter.rs) reads the
  [action steps](../../pkgs/az-cli/src/lib.rs). Copy and verification share
  endpoint pins within one admission. Dispatch and retained evidence use the
  same producer resource and directional root mapping, with fresh pin checks.
- [Route selection](../../pkgs/az-cli/src/agent_adapter.rs) binds the same
  executor, resource and profile for preflight and dispatch. The default
  resource comes from the target for setup and cutover, the source for rollback.
  A projected file-state effect selects its own executor and resource.
- [Agent replies](../../pkgs/az-cli/src/agent_adapter.rs) must match the job,
  transaction, resource and projection. Both ends use the
  [same decoder](../../pkgs/az-agent/src/cli.rs) for the operation, expected
  state and explicit data-root plan. Only the agent checks the controller
  environment and resolves host policy. Compare the full JSON specification on
  submission, retry, polling and activation adoption before accepting progress
  or completion. Recovery can inspect an older policy by retained job and
  transaction IDs.
- [Repository activation](../../pkgs/az-cli/src/agent_adapter.rs) requires every
  projected activation job to match and succeed. An agent lookup error is
  ambiguous: a complete, validated job list can prove absence, never success.
  Partial or in-flight activation can resume in the same direction but cannot
  establish rollback authority. Transport and decoding errors block adoption.
  Refresh child journals before checking prior cutover. A new observation can
  add writer history during rollback, not reset a step or retry. Child attempts
  survive parent refresh; keep new projection bindings and writer history.
- [Nix publication](../../pkgs/az-cli/src/repository.rs) re-evaluates the owned
  declaration before signing. Require the requested phase, generation, attempts
  and leases. Each endpoint's opaque hold identity must change if and only if
  its lease changes.
- [Rollback](../../pkgs/az-cli/src/projection.rs) checks the evaluated
  publication against durable writer history, before source adoption or
  dispatch. Compare opaque hold identities with the pre-rollback generation:
  preserve the source, rotate a potentially released target. Rollback retries
  inherit the first receipt requirement and reuse the new target lease.
- [Activation receipts](../../pkgs/az-cli/src/projection.rs) use retained jobs.
  For a service stop assertion, require a successful status job with
  `expected_state: inactive` before hashing its evidence. Incus uses the typed
  stopped-instance request instead.
- [Brokered rollback](../../pkgs/az-cli/src/main.rs) stops before source
  activation only for first receipt issuance. On resume, check the compensation
  steps and reproduce the receipt from confirmed jobs. An activation retry may
  reuse those proofs from its rollback lineage with the same requirement and
  hold epochs. The shared activation ID alone cannot turn a brokered attempt
  into a trusted deployment override. A route-only item stops before routing.
  Its receipt entry has no jobs only if neither the journal nor the projection
  requires source activation.
- [Reviewed retries](../../pkgs/az-cli/src/main.rs) bind the retained projection
  digest and the next pending action. Validate the frozen command and all
  [child journals](../../pkgs/az-cli/src/workflow_runtime.rs) before allocating
  successors. A rollback may interrupt another action, but cannot retry that
  action. Retrying rollback during close leaves publication and finalization to
  ordinary resume.
- [Local data jobs](../../pkgs/az-agent/src/cli.rs) derive the root plan,
  exclusions and transfers together at materialization and revalidate them from
  the current declaration. Quiesced backup, restore and wipe share the state
  lock from the service check through verification. Only `inactive` with exit
  code 3 counts; a unit may still be stopping at that exit code.

## From Nix components to the graph

Consumers bind `ab = inputs.az.lib`, not a checkout path. The registry and its
six components live directly in `lib/`.
[Isolated sources](../../lib/tests/isolated-sources.nix) exclude AZ's own flake
assembly and release tooling. Product packages live directly under `pkgs/`. The
Bash path `pkgs/tools/nixbot/nixbot.sh` belongs to the selected consumer
checkout, not AZ.

- [Registry](../../lib/default.nix): bind reusable builders and services to a
  package set. Consumers extend the registry locally.
- [Host construction](../../lib/flake/systems.nix): `fleet.hosts` and
  `fleet.images` receive `inputSets`. `mkNixosSystem` binds the chosen set's
  Nixpkgs, overlays, package modules and shared module arguments together.
  [Input names](../../lib/repo/input-sets.nix) come from the default set;
  consumer flakes own alternate sources and `follows`. Root exports stay on root
  inputs.
- [Incus LXC](../../lib/runtime/incus/profiles/lxc.nix): Getty follows
  `console.enable` by default across the 26.11 option split. Headless guests
  need no host virtual terminal. Where available, `services.getty.enable`
  explicitly overrides this default; VM and physical profiles are unchanged.
- [Mutter scaling](../../lib/system/desktop/mutter-scaling.nix): GNOME and GDM
  share the selected host's scaling flags. Mutter 51 removed the
  `experimental-features` key. Omit it at the source without replacing consumer
  overrides or other greeter databases.
- [Pi Web](../../lib/services/pi-web/nixos.nix) resolves agent tools through
  `/etc/profiles/per-user/<user>` and `/run/current-system/sw`. Profile updates
  leave the unit unchanged. `ExecStart` still pins the server package so NixOS
  restarts it when that package or the service configuration changes.
- [Podman image preparation](../../lib/runtime/podman/compose-image-plan.py):
  Compose and Quadlet use the candidate's plan and resolver, but access the
  owner's store with the active generation's `share/podman-compose/image-tools`.
  Older generations supply `sw/bin/podman`. Podman 6 treats Podman 5's common
  `graphroot` and `runroot` as rootless settings too. Do not switch engines,
  rewrite storage or migrate containers during prepare. Activation uses the
  candidate tools and NixOS storage configuration. Check SQLite, pasta and
  firewall readiness separately before a 5→6 cutover.
- [Rootless Podman lifecycle](../../lib/runtime/podman/nixos.nix): the owner's
  `user@` stop hook drains the declared units before the manager tears down its
  transient scopes. Shared preflight repairs stale runtime PIDs; an application
  exit is handled under that project's start lock.
  [Cleanup](../../lib/runtime/podman/compose-helper.sh) orders only label-owned
  IDs by engine dependencies. Proven stopped leftovers fail the project; unknown
  state still blocks shared mutations.
  [Health](../../lib/runtime/podman/composectl.sh) samples inventory before
  bounded probes, never starts readiness targets and leaves startup retries to
  the verifier units. The owner generator binds each public Quadlet service to
  its compiled containers so a private exit unwinds the public graph, even
  without an explicit systemd stop job.
- [Image inventory](../../lib/repo/update/README.md#input-owned-image-defaults)
  follows the evaluated deployment and its selected Compose manifest. The
  standard task reports AZ-owned defaults and edits consumer pins without a
  service list. A matching tag alone never establishes ownership.
- [Named flake updates](../../lib/repo/update/images.py) select a direct root
  input, not a lock node ID. Compare all other input paths and `follows` edges
  before replacing the lock. Check deployed image holds against the exact old
  and proposed locks. A shared-only policy has no deployment query.
- [Stack declarations](../../lib/stack/deployment.nix) and
  [fleet assembly](../../lib/flake/fleet.nix): derive deployment data from
  canonical stacks. Do not turn placement aliases into duplicate targets.
- [Binding tests](../../lib/tests/deployment-bindings.nix): an offer, grant and
  matching consumer describe intended access. `requiredGrant` matches the
  identity and policy of that consumer's operation grant, independently of
  website access policy or database role. This doesn't verify live IAM or
  reachability. Keep the complete export inspection-only when required.
  [Flake assembly](../../lib/flake/fleet.nix) rejects a downgraded export.
  `config.deploymentStateResources` indexes `deploymentStateOwners` by state
  label and exact native address. Check target ownership of state labels before
  indexing addresses. Force the index on graph-only reads so duplicate addresses
  fail with the scoped resource names. Only the resource name crosses into graph
  selection, never the address. `deploymentResourceConsumers` groups resolved
  bindings by resource, consumer and binding name. It reports only the
  operation, including for external resources with no graph target.
  `deploymentUnusedGrants` compares declared grants with that index by resource,
  operation and consumer. It lists only unbound target IDs, outside v1. For
  bound S3 grants, `deploymentUnusedS3Verbs` subtracts all requests for the same
  triple across binding names and prefixes, preserving grant order.
  `deploymentClaimOwners` maps each exact claim to the consuming target and
  binding name. Check exact claims, then case-folded public CNAMEs across zones.
  Report competing bindings even when only the graph is requested.
  `deploymentPublicRoutes` joins a CNAME's `publish` binding to the same
  hostname's HTTPS `route` only when the publisher's resource owner consumes
  that route. `deploymentUnpairedRoutes` reports one-sided declarations and
  gateway mismatches from the same join. Keep both views outside v1 and omit
  listener and grant details.
  [HTTPS gateways](../../README.md#route-a-host-backed-website) pair a route
  binding and a hostname offer for one domain. `httpsGateway` forwards
  `requiredGrant` only to `httpsRoute`. The DNS consumer sets its own
  requirement on `publicCname`. A NixOS gateway accepts only a granted,
  canonical HTTPS route from another NixOS owner. Both host dependencies use
  `requires`, not inputs. `requireEndpoint` checks the gateway's own route
  grant. The listener stays in `config.deploymentBindings`, not the public claim
  or the v1 graph. The [fold](../../lib/repo/deployment.nix) keeps the host
  (including bare IPv6) separate from the port for service, route, PostgreSQL
  and S3 grants. `requiredS3` matches the offer's bucket and region, not the
  grant's endpoint or permissions. Resolved `s3.endpointUrl` uses the granted
  scheme and registry host and port formatting. It stays outside v1.
  [Published sites](../../lib/services/websites/README.md#routing-and-access)
  expose the renderer's effective policy names, not its runtime settings. A
  gateway's `requiredPolicy` matches only the origin's whole-site policy.
  `requirePublicRoot` emits an explicit null requirement. Only a declared null
  `sitePolicy` matches it; a URL alone leaves the field absent. `requiredRoutes`
  compares published mount keys, modes and effective policies without resolving
  URLs. An explicit null policy requires a public mount; it isn't a wildcard.
  These checks don't use the route grant's `policy`. The fold checks every
  published mount against any whole-site policy, as the
  [website resolver](../../lib/services/websites/routes.nix) does. Resolved
  bindings retain nonempty `siteRoutes`, not backend or identity configuration.
  `ab.stack.deployment.cloudflareState` projects Worker and R2 module keys
  without exporting provider values.

### Host identity

- [Incus assignments](../../lib/runtime/incus/lib.nix):
  `ab.runtime.incus.helpers.instanceAssignments` on the package-bound library
  takes managers keyed by inventory name, each with an explicit `controller` and
  evaluated NixOS `config`. Use one controller identity for managers sharing an
  Incus namespace. Do not use `global.controllerId`: that marks an individual
  manager's ownership for garbage collection. The controller, project and actual
  instance name must be unique together, including stopped instances.
  `compareAssignments` joins `projectFleet` and `instanceAssignments` on that
  triple. It reports unmatched rows separately rather than inferring a move from
  a guest or unit name. It neither schedules nor observes placement.
- [Memory budgets](../../lib/stack/incus-memory.nix) use the full set of
  projected assignments and explicit physical owners. Each budget subtracts its
  direct guests' `guestBytes` by assignment name. A nested controller spends its
  containing guest's hard limit, less its own reserve. Its budget identifies the
  `guest`, `parentController` and `physicalHost` from that assignment, not from
  the manager or SSH route.
- [Fleet projection](../../README.md#derive-incus-instances-and-fleet-hosts-together)
  feeds the manager and inventory from one placement. A role has one concrete
  [segment](../../lib/stack/fabric/mk.nix) per network; endpoints and access
  selectors follow it. Stack assembly defaults to IPv4 for services when
  available, otherwise IPv6. Config families pass through explicit service
  preferences. A member or reservation can select its sole attached target.
  Multiple matches require an explicit target. Inventory defaults to IPv4 except
  on IPv6-only attachments. The inventory family never narrows the machine's
  addresses or their per-fabric exclusivity. Normalize IPv6 only for ownership
  comparisons across attachments. Subnet-wide grants and DNS/TLS trust do not
  expand on their own. `guestsForAccess` groups projected endpoints by concrete
  fabric. Subnet selectors cover the group; role selectors match addresses in
  every enabled family. Raw networks stay outside this projection.
- [Service access traces](../../lib/stack/fabric/access.nix) require registry
  admission before matching directional grants. Use each service's role and
  placement, checking its address against the contract's preferred family. A
  container host alias is not a fabric identity. `forListener` indexes
  `forService` traces by admitted client name, not address. Both its `missing`
  list and `listenerGrants` with `requireFabricAccess` use `missingGrant`: only
  crossings need a match. No trace metadata enters the grant. Matches describe
  explicit grants, not firewall installation.
- [Incus routing inputs](../../lib/stack/fabric/incus.nix) bind concrete
  segments to a local bridge and project both families into existing firewall
  rules. The router plan retains every expanded grant in contract order,
  including same-fabric and unattached pairs. Concatenating its per-grant rules
  gives the policy input. `planListenerAccess` uses that router's contract for
  admission traces and the same attachment check as the rules. A missing grant
  takes precedence over missing attachments without hiding them.
  `forwardRulesForListener` rejects incomplete crossings and projects only
  assigned role addresses and the listener's port and protocol through the same
  rule generator. `routeCalls` resolves each distinct call once on a shared
  contract. `grantUsage` groups trace matches by expanded grant ID and compares
  private ports per protocol without requiring a router assignment. Check all
  crossings before exposing router or listener rules. `inputs` replaces each
  router's grant rules with its assigned call rules, including an empty list on
  idle routers. `listenerInputs` groups all calls by destination fabric and
  registry host, deduplicating accepts across services on that host. A directed
  pair needs one common router. An explicit `via` selects among attached
  candidates without changing the grants or the reverse path. Never break ties
  implicitly or substitute a different router. Force IPv6 parsing during
  validation so policy assertions report malformed subnets and overlap checks
  skip them. Reject unknown forwarding fields before rendering so a typo cannot
  widen a grant. Check explicit addresses against `enabledFamilies` even for
  interface selectors without a family. The physical owner still installs
  routes.
- The [service registry](../../lib/stack/registry.nix) projects each listener's
  explicit callers by address family, deduplicated in policy order.
  `clientSourcesForCalls` checks named callers before grouping by service,
  private listener and protocol. It deduplicates sources in call order instead.
  Both views share the source calculation with `clientSourceCidrForService`. For
  a co-located Podman caller, the endpoint uses the Podman host and the source
  is the caller's subnet. Shared placement alone grants no access.
  `incus.listenerInputRulesForCalls` renders additive nftables rules for one
  service using only validated CIDRs, protocols and private ports. Role
  upstreams follow the active group; service upstreams and private URLs follow
  the service placement. `upstreamForClient` and `urlPrivateForClient` render
  the endpoint admitted by `clientEndpointForService`. Only the rendered
  host-port pair brackets IPv6. `ab.stack.deployment.listenerGrants` calls that
  lookup per deployment target, replacing each explicit `client` with its
  `endpoint`. `listenerAccess` reuses these grants and checks every endpoint
  before projecting one network call per distinct client, even if only
  `clientCalls` is read. The fold still validates identity, policy and
  operation-specific fields.
- [Ingress declarations](../../lib/stack/ingress-declarations.nix) resolve a
  named client's service listener during normalization. Protected proxies and
  routes also accept an independent `edgeAuthClient` for `oauth2-proxy.http`.
  Callback routes take only that caller, not an application `client`.
  [`nginx.ingressFromDeclarations`](../../lib/services/default.nix) uses the
  package-bound adapters and `mkIngressModel` before splitting or rendering. It
  keeps streams separate from HTTP and rejects colliding upstream keys. Explicit
  callback routes require separate composition. `mkDeclaredServiceProxy` covers
  the domain group; `mkDeclaredServiceRoute` serves a literal prefix or exact
  path on one host. Prefix routes can replace their mount with a literal
  `upstreamPath` using the renderer's `stripPath` and `prependPath`. Exact
  matches preserve the trailing slash and cannot shadow OAuth2 callbacks. For
  HTTPS, both adapters require one DNS hostname for Host, SNI and certificate
  verification with the system CA bundle. Only the exact protected alias profile
  uses the alias composer. The private endpoint still comes from the selected
  listener. Both adapters use the same mapping for auth, rates, headers and
  independent request/response buffering. Header buffer size is independent of
  body streaming. Resolve named body limits and read/send timeouts to literals
  before rendering. OAuth2 inherits the request limit unless explicitly
  configured; all users of a callback must agree on its limit. The proxy adds
  logging switches and an optional redirect for `/` to a path or named URL.
  Check for direct root loops against all proxy hostnames. Both adapters
  translate structured upstream redirects into ordered `proxy_redirect` rules
  before nginx's path fallback. Only the composer supplies regexes and captures.
  Unsupported overrides fail rather than dropping policy.
- [`ingress.clientCalls`](../../lib/stack/ingress-model.nix) projects explicit
  application, stream and auth calls from normalized declarations.
  `ingress.explainCalls` indexes the same uses by caller, service, private port
  name and protocol. Only caller field paths enter the plan, not declaration
  contents. Incus `planCallAccess` and `forwardRulesForCalls` resolve the same
  distinct calls through `forService`, not the listener's full caller list. The
  preview reports incomplete paths; only the strict projection produces
  forwarding rules.
- [Protected aliases](../../lib/stack/protected-ingress.nix) share both checks
  and a fixed edge policy. Their `upstreamProtocol` is independent of the
  listener. `mkProtectedAliasProxy` consumes that normalized profile and the
  stack's registry. It binds the vhost, sign-in origin and Host to one name and
  verifies that name for HTTPS upstreams using the gateway's CA defaults.
- [nginx HTTP and stream proxies](../../lib/services/nginx/ingress-composer.nix)
  and `websites.backendForClient` use the same
  [registry lookup](../../lib/services/support/backend-for-client.nix). The
  composer rejects competing upstreams. `withEdgeAuthClient` selects the
  registry's `oauth2-proxy.http` endpoint; `withEdgeAuthBinding` selects a
  private listener instead. Auth subrequests and callbacks share that endpoint
  independently of application admission. Each logout hop chooses its own HTTP
  upstream without changing public redirects. The composer's `binding` and
  `websites.backendForBinding` use the NixOS target's resolved
  [private listener](../../README.md#bind-a-private-service-listener) instead of
  repeating registry selection. Both require `connect`, not `route`. A binding
  replaces only upstreams, retaining origin, policy and transport. It fixes the
  upstream port independently of the public listener. Only the dependency enters
  v1, never the endpoint or a public claim.
- [Static declarations](../../lib/services/nginx/static-declarations.nix)
  resolve root hosts, path mounts or both into `mkStaticSite`. For a site with
  only mounts, leave `serverNames` empty and use the first route host as the
  OAuth2 fallback. Normalize a package `root` to its selected `outPath` with Nix
  context intact. Only inline files need a new store directory. Mount the
  directory read-only at `/srv/<name>`; links to other store paths would break.
  Pass the literal index filename to nginx. Declared SPAs use nginx's reserved
  paths so even public mounts reject missing assets and keep navigation under
  the mount prefix. Stack profiles and nginx
  [split sites](../../lib/core/split-static-sites.nix) by root group and
  individual route hostname. A route-only partition has no root hosts but
  retains the mount and access policy. nginx derives mount and rate-limit keys
  from the site, serving host and normalized path without folding punctuation.
  Reject duplicate host/path pairs and generated keys that would overwrite
  another mount or an authored route, proxy or static host. Admit
  `edgeAuthClient` on the whole site or individual mounts, never both. Each
  caller adds only an OAuth2 call before hostname expansion. Require unique
  host/prefix pairs for mount sign-in so a public duplicate cannot hide it.
  nginx compares callbacks on the serving hostname so a mounted site can share
  the proxy's callback without relaxing upstream, port or policy checks.
- `nginx.redirectVhostsFromDeclarations` uses the source domain group and
  `urlPublicFor` for the target. Only a literal path enters the nginx return
  directive; the renderer appends the query. No private service call.
- `nginx.streamProxiesFromDeclarations` passes named clients through the TCP and
  UDP composers and reuses the exposed-port projection. Only TCP carries domain
  names into the stream renderer; UDP has no SNI preread. Optional `listenPort`
  sets the public listener and port mappings, never the named upstream used for
  registry admission and fabric calls. Only explicit TCP `portOnly` without a
  domain normalizes to a null host group. A sole unnamed upstream bypasses
  preread; alongside SNI names it supplies the listener's one fallback. Resolve
  named TCP profiles from `limits.tcpTimeouts` using the HTTP duration
  validator. Compare connect and idle values across the whole listener before
  rendering one pair of directives.
- `mkHttpsGatewayProxy` binds the vhost, Host and SNI to one HTTPS claim. It
  checks the named client's admitted upstream against the route endpoint before
  exposing any proxy fields. The gateway supplies certificate trust; a route
  grant authorizes neither private access nor users.
  `mkEdgeProtectedHttpsGateway` adds the composer's auth listener and returns
  the callback URL for that claim. The renderer owns the `/oauth2/` location
  through `authRequest.publicOrigin`; a separate route would duplicate it.
- [Instance proxies and routes](../../lib/services/nginx/podman-projection.nix)
  use `nginxDefaultHost` and the exposed port unless the port supplies
  `upstreams`. Both bracket IPv6 once and leave explicit upstreams unchanged.
- [AI service APIs](../../lib/services/ai/projection.nix) resolve each alias
  independently. A named client must be admitted to that listener, even for
  aliases on the same service. A resolved private `connect` binding replaces the
  registry client and listener selection. Both paths check admission before
  exposing `instance`, `device` or `modelIds`. The alias selects HTTP (default)
  or HTTPS for both URLs. `mkConsumers` preserves native URLs, group order and
  explicit instance names. Service APIs, consumer groups and local inference
  share the same `/v1` join. Remote providers supply complete API bases.
  `resolveInference` checks instance uniqueness across backends and exact
  catalog model admission, not group membership. Only host/port inputs need the
  [IPv6 formatter](../../lib/services/support/host-port.nix) shared with nginx
  and website upstreams.
- [Object storage](../../README.md#bind-a-garage-bucket-to-a-backup-client)
  resolves a permitted service endpoint and bucket grant per client. A binding
  can narrow verbs and select a prefix within the grant on a path boundary. An
  optional `scheme` must match the grant's transport; it never rewrites the
  endpoint. A host-backed bucket adds a prerequisite, not a runtime input.
  Client settings stay outside v1; the application supplies credentials and
  restore checks.
- [PostgreSQL allocations](../../lib/services/postgres/README.md#resolve-a-client-connection)
  check the named service against both the active database role and registry
  listener. An owner-bound listener limits client lookups without changing
  server policy. `allocation.listenerAccess` joins the listener's callers with
  the original service names on active database connections. Neither side
  implies the other. Only their intersection feeds `allocation.clientCalls`, one
  TCP call per service without SQL identities. Address-based HBA rules do not
  identify the application. A separate
  [connect grant](../../README.md#bind-a-postgresql-database-to-an-application-host)
  binds host, port, database and role to a NixOS target.
  `ab.stack.deployment.postgresGrants` uses one bound allocation and database
  but resolves each target's service and role independently. A consumer's
  `requiredPostgres` checks the exact database and role without constraining
  placement. Only the host dependency enters v1, never client settings, server
  policy or credentials.
- [Address bindings](../../lib/repo/deployment.nix) project a granted
  `host-address` to the existing v1 `connection.host`. Switching a machine
  provider need not change the consuming NixOS identity. This is the only
  runtime input for a bound host, not an SSH trust decision.

### Native compatibility boundary

- The [managed launcher](../../pkgs/nixbot/nixos-module.nix) binds SSH ingress,
  boot sync and new controller jobs to the same mirror, host-key database and
  repository identities. It ignores inherited lock overrides. Job recovery
  checks the standard activation lock even when the controller also specifies a
  custom lock. Neither changes target lock paths or the installed executable.
- The [native action mutex](../../pkgs/az-cli/src/fleet/run_state.rs) opens the
  directory without following links. Only the creator sets its mode. A
  self-target reuses the controller lock when it covers the same inode; skipping
  the controller lock does not suppress the target lock.
- [Fleet routing](../../pkgs/az-cli/src/fleet/inventory_routing.rs) and Bash
  Nixbot use the inventory default unless a local override or explicit route
  selects another path. Summarize the selected paths using per-host
  `routing.effective`, which includes jump hosts. Never infer the transport from
  the workstation name or forward local route choices to managed execution.

- [Move requests](../../pkgs/az-agent/src/deployment.rs) use one argument
  builder for the local runner, controller and manual handoff. Host selectors
  must be concrete, including exclusions. One Nix configuration can map only one
  positive selector. Every positive selector enters `--require-hosts`. Bash and
  native execution (including retained handoff) require strict policy for these
  hosts on `deploy` and `run`; a build selection alone cannot prove activation.
  Old jobs remain readable. Dispatch rejects invalid requests and uncommitted
  controllers.
- Automated moves require a verified switch. Reject inherited dry runs, disabled
  verification, alternate goals and ambient `NIXBOT_NIX_CONFIG` rather than
  changing intent or recording a false success. Manual handoff leaves the
  journal pending.
- [CI planning](../../pkgs/az-cli/src/fleet/repository.rs) and
  [forced commands](../../pkgs/az-cli/src/fleet/forced_command.rs) share an argv
  codec. Staged bytes stay on stdin, separate from host selection.
- A [borrowed execution checkout](../../pkgs/az-cli/src/fleet/workspace.rs) must
  match the full commit passed by the native parent. Only the parent may
  synchronize, patch or clean it. This does not change the Bash launcher.

## Distribution

The [flake](../../flake.nix) packages the CLI, agent and Bash Nixbot. The
[standalone CLI](../../lib/standalone.nix) omits the native Nix adapter.
[Distribution](../../lib/distribution.py) and [recovery](../../lib/recovery.py)
handle artifacts, not consumer state or credentials. AZ releases target public
`abird-ai/az`; recovery bundles require a private consumer repository. Public
downloads still require an independently approved index digest. The
[manual qualification job](../../.github/workflows/qualify-release.yml) checks
release metadata on `main` with read-only access, then downloads and tests the
assets without the token.
