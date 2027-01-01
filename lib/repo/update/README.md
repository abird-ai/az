# Repository update task

Reusable source-maintenance engine for flake inputs, external source units and
image pins. It belongs to `ab-repo`, not the runtime or an application package.

An AZ fleet enables the task with its policy alone:

```nix
tasks.update.policy = import ./update-policy.nix;
```

The [default query](image-query.nix) reads the target's `nixosConfigurations`.
Local image pins are editable. AZ Compose defaults are checked and reported, not
edited by the consumer. No per-service allowlist or copied query is needed.

On the bound repository, `ab.repo.tasks.update` is the executable derivation and
`ab.repo.tasks.apps.update` is the flake app. Neither exists without an update
binding. Forward the package as well as the app for `.#update.unit`.

On the **static** registry, `ab.repo.update` exposes:

- `bash`: standalone Bash library, including the staged build helpers.
- `stagedPackage`: Nix entry for candidate builds, with its sibling resolver.
- `support`: immutable directory for tools that need multiple files.
- `unit pkgs`: Bash unit runner. The task exposes the instantiated package as
  `update.unit` and the three resources under the same names.

For a Nix-built script, `source ${ab.repo.update.bash}` directly. Inject the
same paths into test fixtures. No checkout-local loader, copied source tree or
preconfigured development shell is required.

## Policy

`policy` is a plain Nix attribute set. Define it inline or import it. Use
strings for paths relative to the target checkout (e.g. `"lib/ext"`, not
`./lib/ext`). The task serializes the value to a store file for Bash and Python.
There is no runtime policy evaluation and no repository JSON file to maintain.

The three sections are:

- `sourceRoots.external`, `sourceRoots.packages`: checkout-relative source unit
  directories, selected by the existing `--only-ext` and `--only-pkgs-ext`
  options. Omit unowned roots (use `sourceRoots = {};` for neither). Explicit
  requests for unconfigured roots fail, as do missing configured directories.
- `childFlakes.root`, `childFlakes.binder`, `childFlakes.inputs`: package root,
  canonical child-composition binder and rules for root input URLs. Each input
  rule may declare a GitHub repository and original-ref pattern with a
  diagnostic description. `required` controls whether the input must be declared
  in each child; all configured inputs must exist in the root lock. Optional
  `opaquePackageChildren` lists directory basenames that belong to package data
  rather than the wrapper-discovery tree. These children are pruned only at
  package boundaries; other directory aliases and symlink flake files are still
  rejected. Set `childFlakes = null;` to update only the root flake.
- `images.sharedRoot` (optional), `releaseTags`, `evenMinorStable`, and
  `sameMajor`: tracked shared Compose source root and explicit image-version
  policy. The bound `update.imageQuery` exposes the selected query path.
  Override `tasks.update.imageQuery` only for a different inventory contract,
  such as a nonstandard framework input name. A repository with only reusable
  defaults can set `images.sharedOnly = true;`, supply `images.sharedRoot` and
  bind `imageQuery = null;`. Never use this on a deployed fleet: its inventory
  query (including holds) is required and a failed query is not a fallback.

The installed task uses its bound policy and query even when `--repo PATH`
selects another checkout. `scripts/update.sh` runs its own checkout's `.#update`
app; neither launcher infers policy from the target directory.

```bash
nix run .#update -- --report                    # report versions; no writes
nix run .#update -- --only-flake=az             # update one root input; skip child writes
nix run .#update -- --only-images --dry-run     # also validate candidate edits
nix run .#update -- --only-images               # apply image edits
```

## Bash units

A source unit owns its `sources.nix`, executable `update.sh` and release policy.
The suite still **executes** each updater, whatever its language. A Bash unit
opts in by delegating to the task's `AB_UPDATE_UNIT` executable. The standalone
entry selects the script's own checkout, not the caller's current directory:

```bash
#!/usr/bin/env bash
set -Eeuo pipefail

main() {
    # Use REPO_ROOT, UNIT_DIR and the shared Bash functions here.
    init_update_options
    TARGET_FILE="$UNIT_DIR/sources.nix"
    parse_update_args "$@"
    # Resolve the upstream version, report or stage the change.
}

# Optional, only for a unit that also needs Node.js:
update_requires=(nodejs)

if [[ $0 == "${BASH_SOURCE[0]}" ]]; then
    if [[ ${AB_UPDATE_UNIT:-} =~ ^/nix/store/[^/]+/bin/update-unit$ ]]; then
        exec "$AB_UPDATE_UNIT" "$0" "$@"
    fi
    script="$(realpath -s -- "$0")"
    cd -- "$(git -C "${script%/*}" rev-parse --show-toplevel)"
    exec nix --quiet --no-warn-dirty run --no-write-lock-file .#update.unit -- "$script" "$@"
fi
```

`nix run .#update.unit -- lib/ext/example/update.sh --report` runs one trusted
Bash unit, not suite selection or arbitrary executable discovery. The runner
loads the library, sources declarations and calls `main` with the original
arguments. Keep top-level code side-effect free: units with extra tools are
sourced again inside the target checkout's locked Nixpkgs shell. Ordinary units
use the packaged tools without another flake evaluation.
`AB_UPDATE_IN_NIX_SHELL=1` is reserved for re-entry and fixtures with prepared
tools.

Candidate dependency builds use the canonical package recipe and staged pins.
Dependency-hash probes accept only a single fixed-output mismatch against the
known placeholder hash.

## Execution

The task validates the checkout, explicit policy, selected groups and source
units before starting a write phase. Flake updates preflight child wrapper
synchronization and complete lock discovery before updating the root lock.
Child-wrapper and lock discovery share the same traversal and explicit package
boundaries. Opaque package data, lock-only directories, nested checkouts and
Git-ignored scratch trees are not update targets. Each selected phase runs from
the target checkout, and report concurrency shares one configured job budget.

### Root locks and image holds

With a deployment query, `update` stages the root lock and compares the same
checkout's rendered images under both locks before replacement. A held service
must still resolve to one identical image at the same host, stack, instance and
service, with a hold. A changed default, lost hold or failed evaluation stops
the update before child writes. Keep the reviewed ref explicit in the consumer
or handle the migration separately. No registry lookup is needed for comparison.

This applies to full, `--only-flake` and `--only-flake=INPUT` updates, even with
`--skip-images`. The named form updates one root input and its dependencies, not
child wrappers or locks. It cannot be combined with `--report`. Raw
`nix flake update` does not run this guard. Shared-only repositories have no
deployment inventory and use the ordinary Nix update.

### Input-owned image defaults

The default query uses the configuration key for each deployment, even when
replicas share a hostname. It reads the consumer root from `inputs.self` and
identifies AZ from each configuration’s evaluated `inputs.az`, including under a
candidate lock. Custom queries can declare inputs alongside `repoSource`:

```nix
imageInputs.az = {
  root = toString inputs.az.outPath;
  rev = inputs.az.rev or null;
};
```

- Use the evaluated inputs, not a sibling checkout. Project the selected
  manifest as the instance's `sourcePath` and the rendered Compose as `source`.
  A path-valued source identifies its own manifest. For rendered templates the
  Podman instance can supply `imageUpdateManifest = ./compose.yaml;`.
- A canonical `compose.yaml` under exactly one declared input, separate from the
  consumer, must match the rendered service names and literal image pins. Port
  substitution is fine. The same pin check applies to tracked manifests under
  `sharedRoot`. Duplicate service pins and unresolved holds stop the update.
- Use a distinct host identity for each replica. Two deployments with the same
  stack, host, Podman stack and instance cannot share an inventory entry.
- Local rows and the edit summary come first. The final informational section
  for each input lists each distinct image reference once, including current
  pins. Newer versions are not local edits or holds. Actual holds appear under
  the image with their deployment and reason. Registry failures still fail the
  check.
- Update shared pins in the owning repository, then advance the consumer input.
  A local use of the same image stays independently editable. An unknown
  manifest never falls back to a lookalike literal in the importing module.

### Replacement safety

Root lock, child-ref and image-pin replacements share `source_files.py`:
validate original contents (including exact LF/CRLF line endings), stage beside
the destination, preserve permissions, recheck before replacement, and roll back
completed replacements on failure without overwriting a subsequently changed
file. This is best-effort batch recovery, not a transaction across all update
phases or a lock against non-cooperative writers.

Image planning resolves the actual source spans once per pin and owning source
set. Holds protect overlapping edits, including shared tag constants used by
different images and deployments. An unresolved hold blocks automatic edits in
its potentially affected local source files. Distinct literal Compose service
pins remain independently updateable. Shared source defaults cannot override a
deployment's hold.

## Verification

The component tests run offline with fixture policy and a synthetic repository.
Repository-specific tests validate the actual repository binding. No live
upstream refresh is required for either suite.
