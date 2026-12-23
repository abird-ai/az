# AZ

The `ab/` framework composes packages, NixOS services, runtimes and deployment
stacks. This repository packages the [AZ CLI](pkgs/tools/az-cli/README.md),
[host agent](pkgs/tools/az-agent/README.md) and Bash Nixbot together. It doesn't
contain a deployment inventory or manage a fleet by itself.

## Use the framework

For a flake input named `az`, the static registry is `inputs.az.lib`. Bind it to
the caller's package set as needed:

```nix
{inputs, pkgs}: let
  ab = inputs.az.lib.forPkgs {pkgs = pkgs;};
in {
  imports = [ab.services.kache.module];
}
```

Use `inputs.az.lib.core.mk` for the portable package-author surface or
`inputs.az.lib.withRepository` for explicit repository bindings. Inventory,
deployment authority and package overlays belong to the consumer. A sibling
checkout is not required. Pin a reviewed release by its full revision.

To try a local AZ checkout from a consumer using the input name `az`, add
`--override-input az git+file:///absolute/path/to/az --no-write-lock-file` to a
root flake check. This includes tracked edits, not untracked files or separate
file-based entry points. For a repeatable comparison append `?rev=<full-commit>`
to the Git URL. Promote only a reviewed upstream pin, not the local URL. Review
the resulting lock, shared inputs and effective deployment changes. Keep the
prior consumer revision, lock and matching tools together for rollback.

Pass external derivations or constructors to `withRepository` through
`externalPackagesFor system`, keyed by canonical manifest name. `ab.repo` keeps
the packages and their metadata intact in `packages.stdPackages`. Format and
lint tasks use `packages.localPackages`, which excludes external entries, their
aliases and their tooling. Run source operations in the provider’s checkout.

### Add consumer services

Select factories explicitly, then use the resulting registry for both flake
assembly and package-set bindings:

```nix
let
  ab = inputs.az.lib.withExtensions [
    {services.portal = import ./lib/services/portal;}
  ];
in
  ab.mkFlake {inherit inputs repository;}
```

A factory takes `{pkgs, lib, support}` and returns a service attribute set, for
example `{module = ./module.nix;}`. Read it through
`(ab.forPkgs {pkgs = pkgs;}).services.portal`. Registration composes with
`withRepository` in either order. Only `services` is open; duplicate names
(including built-ins) fail at namespace binding. Unselected factories remain
lazy. No additions to the static module index or package-author scope.

### Assemble a repository

`az.lib.mkFlake` binds one repository to the caller's inputs. A package-only
flake needs Nixpkgs, flake-utils and a manifest, not an inventory or scripts:

```nix
outputs = inputs @ {az, ...}:
  az.lib.mkFlake {
    inputs = inputs;
    repository = {
      root = ./.;
      manifest = import ./pkgs/manifest.nix;
    };
  };
```

- `repository` uses the `withRepository` contract. Add `tasks` for formatting,
  lint and maintenance, and `externalPackagesFor` for upstream packages.
- The default overlays install the toolchains followed by the repository
  packages. Supply `overlays = {inputs, toolchains, packages}: ...;` to place
  local overlays before, between or after them. `moduleSystem` selects the
  platform for module exports independently of the system being deployed.
- `devShells` and `extendedChecks` take `{system, pkgs, packageSet, tasks}`.
  `checks` receives the repository check arguments plus the host context,
  per-system outputs, standard outputs and package constructor for alternate
  package sets. Reference sibling checks lazily, not during registration.
- Add `fleet` for NixOS and deployment outputs. Pass `config`, an `inventory`
  (attribute set or function of canonical stacks) and a `hosts` function of
  effective stacks, machine profiles and `mkNixosSystem`. Options include
  `profiles`, `defaultProfile`, `inputSets`, `phaseDirectory`,
  `resourceForPlacement` and `images`. The image builder receives the same
  hosts, not a second evaluation. The consumer owns those declarations. AZ
  resolves placements, assembles module arguments and publishes lazy deployment
  plans.
- To expose the
  [deployment graph](pkgs/tools/az-cli/README.md#inspect-a-deployment-graph),
  declare `deployment.targets` and optional `deployment.roots` on the owning
  stacks. The repository fold returns `config.deployment` from canonical stacks
  only, not their placement aliases. Pass it as `fleet.deployment` to `mkFlake`
  or export `az.fleet = config.deployment;` directly. Add project defaults
  explicitly, e.g.
  `fleet.deployment = config.deployment // { roots = ["production/site"]; };`
  inside `mkFlake`. Omitting the option keeps existing flake outputs unchanged.
- For an ordinary NixOS flake, add just
  `az.fleet.hosts.web.target = "web.example.org";` to its outputs. Inspect with
  `az fleet graph --flake .`. Resolve the desired NixOS system with
  `az fleet plan --flake . --host web` without building or contacting the host.
  No AZ input or stack required. The
  [host shorthand](pkgs/tools/az-cli/README.md#read-a-nix-flake) also accepts
  `nixbot.hosts` during migration. For live checks and explicitly permitted
  changes see
  [local execution](pkgs/tools/az-cli/README.md#run-a-local-deployment). Each
  write needs a separate grant; a selected import is check-only.

### Inspect infrastructure bindings

The [consumer check](lib/tests/deployment-bindings.nix) projects a site, shared
storage, a cluster reference and public routes through the same repository fold.
Plain v1 targets need none of this. For richer declarations, add these fields to
the **owning** Terraform targets, not to a standalone manifest:

```nix
{
  platform.deployment.targets.storage = {
    type = "terraform";
    directory = "tf/storage";
    provider = "edge-prod";
    outputs = { bucket = "string"; ready = "bool"; };
    readiness = "ready";
    provides.assets = {
      kind = "bucket";
      output = "bucket";
      native = true;
      operations.read."production/website" = {
        identity = "site";
        policy = "read-assets";
      };
    };
  };

  production.deployment.targets.website = {
    type = "terraform";
    directory = "tf/site";
    provider = "edge-prod";
    services = ["site" "static-assets"];
    bindings.assets = {
      resource = { scope = "platform"; name = "assets"; kind = "bucket"; };
      operation = "read";
    };
  };
}
```

- An offer adds a resource selector on the whole owner. Existing `resources` and
  `services` labels select work but grant no operation. Use a string
  `resource = "platform/assets"; kind = "bucket";` equivalently. Bare names stay
  local; placement aliases never own exports.
- The producer declares each supported operation and exact consumer, with
  nonsecret identity and policy references. Provider IDs identify instances, not
  vendors. A binding defaults to the consumer's instance; specify `provider` to
  expect another. Native bindings cannot cross instances.
- Terraform offers require a string export and boolean readiness output. The
  fold derives `inputs.assets` from the owner. Use native references within one
  root. A NixOS offer instead adds the whole host to `requires`, without
  fabricating an output or claiming that the application is ready. For a
  consumed-only resource, use `deployment.external.NAME` with `provider` instead
  of `output`. It has no target, selector or invented value. Inspect
  `config.deploymentBindings."production/website".assets` for the resolved
  contract; a null owner means unresolved external work.
- A family stack can use `deployment = {publicDomains}: ...` to bind its
  existing domain records. `ab.stack.deployment.httpsRoute` and `publicCname`
  construct bindings for whole-host HTTPS and below-apex public CNAME records.
  They check ownership and declared interfaces, not actual DNS, TLS or endpoint
  values.
- Nonempty capability declarations make the entire `config.deployment`
  **inspection-only**. Export it intact. The v1 graph shows dependencies, not
  runtime grants, credentials or evidence of readiness. It cannot enforce
  external prerequisites or workload policy. No new executor or inventory.

### Route a host-backed website

In the owning stack, use the
[website resolver](ab/services/websites/README.md#routing-and-access) and the
same public domain on both sides. These are fields on an existing NixOS proxy
and Terraform edge target in `production`:

```nix
{
  proxy.provider = "hosts";
  proxy.provides.manual = ab.stack.deployment.websiteOrigin {
    domain = publicDomains.docs;
    origin = websites.publishedOrigins.manual;
    grants."production/edge" = { identity = "edge"; policy = "tls"; };
  };
  edge.bindings.manual = ab.stack.deployment.httpsRoute {
    domain = publicDomains.docs;
    origin = "manual";
    provider = "hosts";
  };
}
```

The offer requires the exact canonical HTTPS host on the default port. Its
`requiredClaim` rules out a missing or remapped route. Only `route` is offered:
forwarding HTTP does not authorize API operations, model use or tool calls.

### Standalone consumers

Use `ab = inputs.az.lib;` for named resources before binding a package set.
Examples: `ab.repo.update.bash`, `ab.services.analytics.umami.compose`,
`ab.services.stalwart.scripts.helper` and `ab.runtime.incus.images`. For an
installed product, use its package, e.g. `packages.${system}.nixbot.completion`.
Each component's `testing` attributes are only for downstream integration tests.
None of these additions change the bound package-author API.

Prefer a named resource over importing paths below the flake source. Use a
[task](ab/repo/update/README.md#bash-units) when the framework owns execution.

AZ owns framework checks, not consumer topology or application libraries. Static
builders require no particular frontend framework. Database bindings supply
deployment metadata, never a bundled client. See
[HTTP releases](ab/core/packaging/web/README.md#http-releases).

## Use the products

For a pinned input, forward `inputs.az.packages.${system}` entries `az-cli`,
`az-agent` and `nixbot` directly. Expose the same derivations to the NixOS
package set for the defaults in `inputs.az.nixosModules.az-agent` and
`inputs.az.nixosModules.nixbot`. The latter's optional age identity management
requires the consumer's age module. The controller module remains available as
`ab.services.az.module` on the bound registry.

Forward `apps.${system}.az` and `apps.${system}.nixbot` from the same input.
Bash owns the installed `nixbot` and uses the matched AZ delegate and generation
admission helper. The Rust compatibility binary is Cargo-tested only. Keep
`bin/az`, its `libexec/az` worker and its matching Nix adapter together.

Managed commands operate on the **infrastructure checkout**. Keep its
`hosts/nixbot.nix`, controller policy, Terraform roots and service declarations
there. Generated physical hosts use the bound `ab.system.storage.disko` and the
consumer's `lib/profiles/disko.nix`. Bash also requires
`pkgs/tools/nixbot/nixbot.sh` in the selected worktree. Where re-execution is
used, that entry must dispatch the worktree's own locked `#nixbot` app,
preserving the invocation directory, arguments, overlay selection and exit
status. Do not resolve an ambient or latest Nixbot instead.

**Checkout lifetime.** The creating process waits for the selected launcher and
removes only its own checkout. A re-executed child borrows the current linked
worktree and creates its own runtime and diagnostics. Never set internal handoff
variables to a user checkout or scratch directory. Failed Git removal preserves
the unresolved checkout for inspection. Ordinary invocations no longer sweep
other runs by age; explicit `clean` is a separate operation.

Managed inventory commands require a Git worktree and its configured deployment
dependencies. Outside NixOS, set `AZ_NIX` to the absolute Nix program for
commands that evaluate inventory. The default is
`/run/current-system/sw/bin/nix`. A version probe does not test this binding.

## Develop on x86_64-linux

Run **both** the native workspace and flake gates from the repository root. The
workspace gate is required on a Linux host with ordinary filesystem ownership,
ACLs and devices. Nix user namespaces can map root to UID 65534. The
[agent](pkgs/tools/az-agent/default.nix) and
[CLI](pkgs/tools/az-cli/default.nix) test selections reserve fixtures that
depend on trusted ancestors or other host semantics for the workspace gate. The
package check requires the native worker to refuse the adapter when ownership is
remapped. Neither build relaxes runtime checks.

```bash
nix develop -f dev.nix default
nix develop -f dev.nix rust --command cargo fmt --all -- --check
nix develop -f dev.nix rust --command cargo test --workspace --locked
nix develop -f dev.nix rust --command cargo clippy --workspace --locked --all-targets -- -D warnings
nix build .#az-cli .#az-agent .#nixbot --no-link
nix run .#az -- fleet version
nix run .#nixbot -- version
nix flake check --no-write-lock-file --option allow-import-from-derivation false
```

On the same host, as an ordinary user with a root-owned Nix store, verify the
installed worker and the pinned Nix 2.34.9 adapter. These checks do not submit
work or import store paths.

```bash
export AZ_TEST_PACKAGE="$(nix build .#az-cli --no-link --print-out-paths)"
export ABIRD_TEST_ACQUISITION_LIBRARY="$AZ_TEST_PACKAGE/libexec/libaz-nix.so"
export ABIRD_TEST_ACQUISITION_NIX="$(nix eval --raw .#az-cli.buildNativeNix.outPath)/bin/nix"
"$AZ_TEST_PACKAGE/bin/az" _owned-acquire-preflight "$ABIRD_TEST_ACQUISITION_NIX"
nix develop -f dev.nix rust --command cargo test --locked --workspace --lib --test fleet_native_admission -- --ignored installed_reader_requires_the_declared_raw_elf exact_native_consumer_passes native_development_preflight
```

The file entry reads the same Nixpkgs pin without acquiring the checkout. The
flake checks include isolated component consumers, stack and service
composition, Cargo checks, packaged commands, Bash characterization, source
maintenance and worktree tests. No deployed controller, host inventory or VM
build is required.

The [update task](ab/repo/update/README.md) uses
[this repository's policy](lib/update-policy.nix). It owns the root flake,
matching input references in the three child wrappers and tracked shared Compose
defaults, not downstream release pins or deployed images. Reporting image
versions with `nix run .#update -- --report` contacts registries; the checks use
fixtures.

## Release downloads

[Release tooling](lib/distribution.py) targets private GitHub Releases tagged
`az-<full Git revision>`. Use **one** download mode, not an offline bundle on
every upgrade:

- **Standalone** (default for ordinary Linux CLI users): one gzipped
  [executable](lib/standalone.nix) for x86-64 Linux with the conventional glibc
  2.39 loader and libgcc. No Nix store at startup. It's the same Rust CLI
  without the Nix wrapper or owned Nix adapter. Read a local JSON inventory with
  `az --controller local --config /path/to/hosts.json host list` without Nix or
  SSH. For Nix inventory on a conventional host, set `AZ_NIX` to the absolute
  path to Nix. Fleet inventory also needs a checkout. Terraform actions need
  OpenTofu, and managed native acquisition needs the matched Nix package.
- **Nix** (including `nix run .#az`): individual signed cache objects for the
  private source, three products and their private support paths. Unchanged
  objects are reusable by digest even across tags. Get public flake inputs
  through the lock and standard dependencies from the trusted Nix cache. A new
  empty store still has a first-download cost.
- **Offline recovery:** [retain the runtime](#retain-a-runtime-for-recovery)
  separately from any locked source archive. Neither is a bootstrap dependency
  of the ordinary downloads.

A trusted bootstrap needs Python 3.11+, `gh` with read-only access to this
repository, and a reviewed copy of the script. Supply the revision and SHA-256
of `az-x86_64-linux.json` from protected policy **outside** the candidate
checkout. The index binds the revision, system, source NAR, expected packages,
signed cache metadata and compressed file digests. Never obtain the trusted
digest from the same download or select a floating tag.

```bash
python3 lib/distribution.py fetch standalone "$rev" --index-sha256 "$digest" --output "$fresh"
# Or, for a Nix bootstrap (omit --reuse on the first download):
python3 lib/distribution.py fetch nix "$rev" --index-sha256 "$digest" \
  --output "$fresh" --reuse "$previous"
```

Use a new private output directory under an existing trusted parent. End the
credentialed step before execution. For standalone, decompress
`az-x86_64-linux-gnu.gz` to a fresh executable named `az`. For Nix, expose
`$fresh/cache` read-only as a `file://` substituter alongside the approved
public cache. Require signatures and separately provision the AZ public key.
Keep a trusted store or cache of public dependencies across CI runs, keyed on
their inputs, not the AZ revision. Do not share private caches with untrusted
jobs. `--reuse` rechecks previous compressed files; it is not a Nix store
backup.

## Retain a runtime for recovery

[Recovery](lib/recovery.py) is separate from normal downloads. Run the reviewed
helper from the Git repository that produced the tools. Use the full signed
revision and its original locks. Do not check out old code to get the verifier.

```bash
# From the producing repository; AZ is an absolute path to reviewed tooling.
python3 -IB "$AZ/lib/recovery.py" pack "$rev" --output "$assets"
```

- Requires existing, trusted x86-64 Linux outputs and offline inputs. Never
  builds. The packer checks the original closure and signs only the three
  products, native adapter and Bash support paths with a disposable Nix key.
  Only the public verifier survives. Third-party signatures remain intact.
- The private directory contains `az-recovery-x86_64-linux.json` and
  `az-recovery-x86_64-linux.nar`: an index and a Nix binary cache with zstd
  objects. It covers the runtime, **not** a checkout, locked source archive,
  credentials, infrastructure or service data. Retain matching Git history and
  locks separately. Fully offline evaluation additionally needs the input
  sources.
- Review the outputs against the producing revision. Keep the approved index
  digest and public verifier independently of the downloads. Repacking uses a
  new key and requires a new review. Never replace published assets.

```bash
check=("$rev" --assets "$assets" --index-sha256 "$digest" --public-key "$verifier")
python3 -IB "$AZ/lib/recovery.py" verify "${check[@]}"
# Linux rehearsal: Nix-store Python and Nix, Bubblewrap, no publishing credentials.
python3 -IB "$AZ/lib/tests/recovery.py" "${check[@]}"
```

Verification imports into an empty private store, using the operator's trusted
Nix keys for dependencies and the approved verifier for private paths. No daemon
trust changes. `--restore-to <new-directory>` keeps that store at
`local?root=<absolute-directory>`; use a private writable parent. It does not
install or activate the tools. The [rehearsal](lib/tests/recovery.py) refuses a
damaged archive and an untrusted signer, then runs the three tools with only the
restored store and no network.

Only after explicit publication approval, the producing repository can use
`verify … --publish OWNER/REPO`. Requires an existing signed annotated tag
`REPO-tools-<full revision>` pointing to that commit, subject
`OWNER/REPO tools <revision> <index SHA-256>` and body line
`Nix-Public-Key: <verifier>`. The publisher requires the same tag object on
private GitHub and uploads only the two verified copies. It never creates or
moves tags. Qualify a fresh read-only download independently before relying on
it. Keep current, previous and any still-supported recovery routes.

## Rehearse a compatibility release

After the checks above, from a clean Git checkout on Linux with unprivileged
user namespaces:

```bash
nix build --offline .#az-standalone --no-link
nix develop --offline -f dev.nix default --command python3 -B lib/tests/release.py
```

The [local rehearsal](lib/tests/release.py) runs both download modes against
local assets with a disposable signer. It verifies the full closure in an empty
store. Networkless consumers start with bootstrap tools and public inputs, but
no private source or products. A synthetic Git lock selects the actual source
NAR. The test checks:

- Cold substitution of the exact CLI, agent and Bash package and app paths. The
  final Nixbot join must allow substitution even with zero builders.
- Both installed versions, then the same CI request across two inventory
  destinations. The infrastructure revision and SSH receiver are fixtures.
- No build activity or dispatch when just the AZ root is missing or the signer
  is untrusted.

The test uses disposable keys and stores under `.cache/runs/`. It changes no
machine trust and publishes nothing. `--source /nix/store/…-source` accepts a
prepared source for development, not proof of a clean Git release. Add
`--upgrade-source /nix/store/…-source` for a second already-built revision with
a CLI-only change. It must reuse unchanged private blobs and run against the
first consumer's store **with the public cache removed**.

## Prepare and qualify a release

Keep the cache key and release writer **outside Actions**. A private repository
on GitHub Free has no protected environment reviewers. The
[qualification workflow](.github/workflows/qualify-release.yml) is manual,
read-only and never publishes. Signing, tag approval, publication and consumer
trust are separate decisions.

1. Build and qualify the reviewed upstream revision, including `az-standalone`,
   using its own locks. Do not expose release credentials to builds or pull
   requests. On an isolated signing host with the same already-verified paths
   and clean signed checkout, run:

   ```bash
   python3 lib/distribution.py pack "$rev" --key-file "$keyfile" \
     --against "$prior_index" "$prior_approved_digest" \
     --public-key "$verifier" --output "$new_assets"
   ```

   Repeat `--against` for every supported release, including rollback pins.
   Supply each retained index file and its independently approved SHA-256.
   Before signing, the packer hashes the local bytes at each overlapping store
   path and compares the NAR hash, not the compressed digest. On a mismatch, use
   the original verified object in a clean store or produce a genuinely new
   output path. Never re-sign conflicting bytes or replace a retained asset.

   Use a dedicated Nix key named `az-release-<revision prefix>`. Generate a
   fresh key for each release on private temporary storage. Discard the signing
   key after packing; retain the public verifier with the approval. No secret in
   source, build inputs, GitHub secrets or logs. Do not reuse the Git identity,
   a fleet key or the rehearsal key. The packer checks the signed commit,
   disables builds and signs only AZ paths. It prints the index digest and does
   not tag, upload or configure trust.
2. Transfer only the assets to the publisher. Use a reviewed verifier and Git
   signer policy, not a trust file supplied by the release. Compare the source,
   expected outputs, index digest and verifier with the independently approved
   values. Verify locally before authorizing a tag:

   ```bash
   check=(python3 lib/distribution.py verify "$rev" --assets "$new_assets"
     --index-sha256 "$digest" --public-key "$verifier")
   "${check[@]}"
   ```

3. Use private `abird-ai/az`. GitHub release immutability is not required. After
   approval, create and push only the signed annotated tag `az-$rev` at that
   exact commit. Its subject must be `AZ $rev $digest`; include
   `Nix-Public-Key: $verifier` on its own line in the body. Expand the full
   values. Verify the tag with trusted Git signer policy before using those
   values, never just the release notes. With explicit publication approval, use
   `"${check[@]}" --publish` from a trusted checkout containing the tag. It
   verifies both Git signatures and the remote tag object, rechecks the approved
   payloads and passes only the verified files to
   `gh release create --verify-tag`. If interrupted, inspect any remote draft or
   release before proceeding. Never overwrite a tag or asset.
4. Dispatch the [cold qualification](lib/tests/published.py) from reviewed
   `main` with the separate approval values (all public metadata):

   ```bash
   gh workflow run qualify-release.yml --repo abird-ai/az --ref main \
     -f revision="$rev" -f index_sha256="$digest" -f cache_public_key="$verifier"
   ```

   Inspect the completed run and workflow SHA. It checks the published tag and
   non-draft release, then downloads both modes with `contents: read`. It runs
   [standalone checks](lib/tests/standalone.sh) before Nix: startup, local JSON
   host listing, refusal of a missing evaluator and selection of an explicit
   `AZ_NIX` fixture. It then installs the pinned official Nix bootstrap,
   verifies the signed cache and runs the locked consumer in separate stores.
   This is not a cross-repository grant or authority to update a consumer.
   Retain current, previous and all supported rollback releases, their locks,
   verifiers and recoverable dependencies. Recheck a previous pin before
   retiring a supported route.
5. Test the [read-only bootstrap](#release-downloads) on a fresh runner. From a
   separate locked consumer with no warm AZ paths, use its enforced substituter
   and signature policy and disable local and remote builds:

   ```bash
   export AZ_NIX="$(command -v nix)"
   flags=(--max-jobs 0 --option builders "" --option allow-import-from-derivation false
     --no-update-lock-file --no-write-lock-file)
   nix run "${flags[@]}" .#az -- fleet version
   nix run "${flags[@]}" .#nixbot -- version
   nix build "${flags[@]}" --no-link --print-out-paths .#az-cli .#az-agent .#nixbot
   ```

   Compare the paths against the reviewed release, not just the versions.
   Exercise request construction with an isolated receiver. Missing or untrusted
   outputs must stop before dispatch. Enforce the same acquisition policy for
   actual CI invocations; do not silently build from source. Intentional
   controller builds of deployment targets are separate.

See [source attribution](NOTICE.md).
