# Local deployments

Author: GPT-6.3 Astra

Owner: @pvl

Follow the [AZ roadmap](../../../README.md#implementation-status-and-roadmap)
for local execution, recovery and inspection-only route composition. Start from
the relocated component tree and the three independent packages. Keep the public
library, package names and consumer checkout contract stable.

## Decisions

- Use the [existing graph](../../../pkgs/az-cli/src/fleet/graph.rs) for files
  and flakes. Selection, grants and backend admission stay separate.
- Preserve progress when a driver stops. A failure before a mutation and a
  change without verification call for different recovery decisions. Report what
  was observed, not live values, provider output or a reusable approval.
- Explain which hard prerequisites block a cold plan. An ordering edge isn't a
  readiness check. Don't plan a consumer against missing or stale inputs.
- Keep a public CNAME exclusive across parent and delegated zone declarations.
  Preserve the declared zone for inspection. Do not infer live DNS authority.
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
