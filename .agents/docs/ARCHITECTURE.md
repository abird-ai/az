# AZ architecture

## From declarations to a selection

- [File manifests](../../pkgs/tools/az-cli/src/fleet/graph/manifest.rs) and
  [flake inventory](../../pkgs/tools/az-cli/src/fleet/graph/flake.rs) feed the
  [same graph](../../pkgs/tools/az-cli/src/fleet/graph.rs). Choose one input. A
  service or resource selects a whole owner. An ordering edge does not add a
  target. A cross-stack import is a check, not an implicit write grant.
- [Graph commands](../../pkgs/tools/az-cli/src/fleet/graph/commands.rs) expose
  the selection.
  [Local execution](../../pkgs/tools/az-cli/src/fleet/graph/execution.rs)
  verifies prerequisites and applies explicit grants. Keep the
  [local CLI contract](../../pkgs/tools/az-cli/README.md#run-a-local-deployment)
  distinct from managed command defaults.
- [Host jobs and holds](../../pkgs/tools/az-agent/README.md#durable-operations)
  outlive the caller. After a lost response, reconcile with the target's
  recorded attempt and actual state before another mutation.

## From Nix components to the graph

- [Registry](../../ab/default.nix): bind reusable builders and services to a
  package set. Consumers extend the registry locally.
- [Stack declarations](../../ab/stack/deployment.nix) and
  [fleet assembly](../../lib/flake/fleet.nix): derive deployment data from
  canonical stacks. Do not turn placement aliases into duplicate targets.
- [Binding tests](../../lib/tests/deployment-bindings.nix): an offer, grant and
  matching consumer describe intended access. They cannot verify live IAM or
  reachability. Keep the complete export inspection-only when required.

## Distribution

The [flake](../../flake.nix) packages the CLI, agent and Bash Nixbot. The
[standalone CLI](../../lib/standalone.nix) omits the native Nix adapter.
[Distribution](../../lib/distribution.py) and [recovery](../../lib/recovery.py)
handle artifacts, not consumer state or credentials.
