# az

**Deploy applications and infrastructure as one dependency graph.**

AZ is a Rust deployment engine. Start with one NixOS machine or an existing
Terraform project. Connect builds, services and cloud resources through typed
outputs. Deploy just the part you own.

Use the CLI on its own or compose applications in Nix with `ab`. The goal is to
grow from one machine to a multi-cloud platform without reorganizing your
repository around a new tool.

[Quick start](#quick-start) · [Deployment graph](#the-deployment-graph) ·
[NixOS](#bring-your-own-flake) · [The ab framework](#use-the-framework) ·
[Architecture](#architecture) · [Roadmap](#implementation-status-and-roadmap) ·
[Engineering](#engineering)

## Quick start

**What would it take to ship a new version of a website?** The site needs a
build and a DNS zone. The application team owns the build and the site. The
platform team owns DNS.

Save this as `az.toml`. You can inspect it with the
[standalone CLI](#release-downloads) before creating any of the referenced
directories, installing Nix or OpenTofu, or setting up credentials.

```toml
version = 1
roots = ["production/site"]

[stacks.platform.targets.dns]
type = "terraform"
directory = "infra/dns"
outputs.zone_id = "string"

[stacks.production.targets.bundle]
type = "artifact"
builder = "nix"
package = "site"
outputs.path = "path"

[stacks.production.targets.site]
type = "terraform"
directory = "infra/site"
services = ["website"]
inputs.zone_id = { from = "platform/dns", output = "zone_id" }
inputs.bundle = { from = "bundle", output = "path" }
```

Run `az fleet graph` next to the file. Or, from this repository on x86-64 Linux
with Nix, run `nix run .#az -- fleet graph --manifest /path/to/az.toml`.

```console
$ az fleet graph
platform/dns  terraform  check_only
  apply: check only (outside scope)
production/bundle  artifact  dependency
  build: not granted
production/site  terraform  root
  apply: not granted
  waiting: bundle <- production/bundle.path
  waiting: zone_id <- platform/dns.zone_id
```

The site depends on the zone, but **selecting the website does not grant
permission to change DNS**. The two `waiting` lines are typed references.
Inspecting the graph doesn't read live values, run providers or contact a host.

```sh
az fleet targets                                  # Everything declared
az fleet bindings                                 # Which target owns each name
az --json fleet graph --service production/website # The website and its dependencies
```

Microsoft's Azure CLI also installs an `az` command. If both are installed, use
the explicit executable path or the Nix app above.

## The deployment graph

A **target** is something you can deploy independently: a whole Terraform root,
a Nix package or a NixOS system. A **stack** gives related targets a namespace
and a set of entry points. A service or resource name selects its owning target,
never just part of a Terraform state file.

| Declaration | Effect when you select a target                                   |
| ----------- | ----------------------------------------------------------------- |
| `inputs`    | Include the producer and verify a named, typed output before use. |
| `requires`  | Include a prerequisite without passing a value.                   |
| `after`     | Order two targets only if both are already selected.              |
| `roots`     | Choose where selection starts by default.                         |

For the website, AZ can check DNS and resolve the bundle independently. Only the
site needs both results. If the zone needs a change, the website deployment
stops. The platform team can review `platform/dns` in its own scope.

### From inspection to deployment

Preview what would happen if you allowed just two operations. This command still
only reads the declaration:

```sh
az fleet graph --service production/website \
  --allow build:production/bundle --allow apply:production/site
```

To run the example, the project needs a flake package `.#site`, a DNS root
exporting `zone_id` and a site root accepting `zone_id` and `bundle` as
variables. The bundle is a local Nix store path. Use OpenTofu by default or set
`engine = "terraform"` on a root. Each root keeps its own provider locks,
backend and credentials.

In a configured project, **plan** can read state and take backend locks.
**Deploy** can build the bundle and apply changes to the site:

```sh
az fleet plan --manifest az.toml --target production/site
az fleet deploy --manifest az.toml --target production/site \
  --allow build:production/bundle --allow apply:production/site
```

Grants don't carry over from a preview. AZ applies the saved plan it prepared
for that invocation and checks for remaining changes. A failed readiness check
blocks dependents. Each system retains its own recovery procedure.

[Graph schema and selectors](pkgs/tools/az-cli/README.md#inspect-a-deployment-graph)
·
[Local execution and recovery](pkgs/tools/az-cli/README.md#run-a-local-deployment)

## Bring your own flake

Already have `nixosConfigurations.web`? Add one output to the same flake:

```nix
az.fleet.hosts.web.target = "web.example.org";
```

```sh
az fleet graph --flake .
az fleet plan --flake . --host web
```

The local plan evaluates the desired system without building it or opening an
SSH connection. To compare against a previously collected managed status report,
add `--status-file ../status.json`. AZ distinguishes the running system from the
persistent profile, so a machine that would boot a different generation shows up
as drift.

Add `az.fleet.hosts.web.deps = ["db"];` once you declare a database host. The
same plan now evaluates `db` before `web`. You don't need an AZ flake input, a
controller or a host agent for this path.

Use a trusted, locked flake. Nix can fetch inputs. Outside NixOS, set `AZ_NIX`
to the absolute path of the intended Nix executable. Keep `--flake .` explicit:
the managed `az fleet plan` can contact hosts.

[Host inventory](pkgs/tools/az-cli/README.md#read-a-nix-flake) ·
[Local planning](pkgs/tools/az-cli/README.md#plan-nixos-systems-locally) ·
[Switch and reversal](pkgs/tools/az-cli/README.md#plain-nixos-deployment-and-reversal)

## Use the framework

**AZ executes deployments. `ab` is a Nix library for defining what to deploy.**
Use either independently. A package can use the builders without a fleet. An
application can use the service modules without adopting a new deployment
workflow.

Add the private input to your flake and commit the reviewed `flake.lock`:

```nix
inputs.az.url = "git+ssh://git@github.com/abird-ai/az?ref=main";
```

### Add consumer services

Keep a new service in your own repository. In `lib/registry.nix`, extend the
built-in registry with your NixOS module:

```nix
az: az.lib.withExtensions [
  {services.portal = _: {module = ./services/portal.nix;};}
]
```

Bind the registry to your package set. A host definition can now import the
local portal and the built-in Kache module through the same interface:

```nix
{inputs, pkgs}: let
  ab = (import ./lib/registry.nix inputs.az).forPkgs {inherit pkgs;};
in {
  imports = [
    ab.services.kache.module
    ab.services.portal.module
  ];
}
```

A service factory receives `{pkgs, lib, support}`. Unused factories stay lazy;
duplicate names fail. If the service moves upstream, remove the registration
when you update the pin. Hosts still import `ab.services.portal.module`.

### Assemble a repository

Use the same registry for flake outputs. A package-only repository needs
Nixpkgs, flake-utils and a manifest, but no inventory or deployment scripts:

```nix
outputs = inputs @ {az, ...}: let
  ab = import ./lib/registry.nix az;
in
  ab.mkFlake {
    inherit inputs;
    repository = {
      root = ./.;
      manifest = import ./pkgs/manifest.nix;
    };
  };
```

Without local extensions, use `ab = az.lib;` directly. Add shells, checks, hosts
and deployment stacks independently. To expose a graph, declare
`deployment.targets` on the owning stacks and pass
`fleet.deployment = config.deployment;` to `mkFlake`, or export
`az.fleet = config.deployment;` directly. No second inventory to maintain.

[Package a web release](ab/core/packaging/web/README.md#http-releases) ·
[Publish a website](ab/services/websites/README.md) ·
[Allocate PostgreSQL databases](ab/services/postgres/README.md) ·
[Collect signals](ab/services/observability/README.md) ·
[Route analytics](ab/services/analytics/README.md)

## Architecture

```text
az.toml / az.json ──────────┐
ordinary NixOS flake ───────┼──► target graph ──► select ──► plan
ab stacks ──► az.fleet ─────┘                                 │
                                                              ▼
                          release dependents ◄── verify ◄── execute
```

Choose one source per invocation. The graph describes **what depends on what**.
The selected adapter knows **how to make and verify a change**. Your project
supplies the accounts, placement, policy and authority.

- **Builds** use Nix derivations and store paths. Consumers can require the
  exact artifact rather than a mutable version label.
- **Infrastructure** stays in native OpenTofu or Terraform roots. Cross-root
  dependencies use declared, non-sensitive outputs. State stays with the
  backend.
- **Hosts** keep their NixOS configurations. A supervised switch records the
  attempt on the target. After a lost connection, check that attempt and the
  installed generations before deciding whether another change is safe.

### Managed fleets and durable operations

Consider moving a stateful service between hosts. The old writer must stop
before the new writer takes over, and a rollback must preserve writes made after
the move.

The [AZ controller](pkgs/tools/az-cli/README.md#workflow-authority) journals the
move. The [host agent](pkgs/tools/az-agent/README.md#durable-operations)
persists jobs and service holds across restarts. A
[service move](pkgs/tools/az-cli/README.md#migration-commands-and-states) can
seed data while the source is active, hold both writers for a final checkpoint,
switch traffic after verification and synchronize back before a reversal. The
controller and agents are optional for ordinary local deployments.

## Implementation status and roadmap

**From a website to a platform.** Imagine the site now needs an API, a database
and an inference service. The application declares what it needs. The deployment
chooses where to satisfy those requirements:

```text
public route
├── /       website       CDN serving a Nix-built bundle
└── /api    API           managed Kubernetes
            ├── database  PostgreSQL on NixOS
            └── inference self-hosted GPU cluster
```

This is the target architecture, not a runnable cluster example. In staging, the
API could use an external inference endpoint instead. Its contract stays the
same. AZ coordinates the rollout; the cluster controller still reconciles the
workload.

| Area                    | Available today                                                                       | Next                                                                   |
| ----------------------- | ------------------------------------------------------------------------------------- | ---------------------------------------------------------------------- |
| Deployment graph        | TOML, JSON and Nix inputs; scoped selection, typed outputs and explicit grants        | Extend the same model to more runtimes                                 |
| Local execution         | Nix artifacts, NixOS systems, OpenTofu and Terraform roots                            | Broader provider and recovery coverage                                 |
| Application composition | Website routes, access policies, analytics and observability components               | Compose identity, network and gateway policies across placements       |
| Infrastructure bindings | Inspect resource ownership, operations, readiness declarations and cluster references | Verify live provider bindings before allowing execution                |
| Kubernetes              | Inspect a cluster reference exported by a Terraform root                              | Deploy workloads on existing, self-hosted and managed clusters         |
| Managed fleets          | Rust CLI and agent; Bash still owns the installed `nixbot` entry point                | Complete native caller, packaging and recovery checks before switching |

**Inspection is not enforcement.** Rich `ab` capability declarations make the
whole exported graph inspection-only. They can catch a missing grant or a
misrouted origin during evaluation. They don't prove live IAM permissions, DNS
resolution or TLS readiness.

## Engineering

- [CLI and fleet workflows](pkgs/tools/az-cli/README.md) ·
  [Graph implementation](pkgs/tools/az-cli/src/fleet/graph) ·
  [Agent jobs and holds](pkgs/tools/az-agent/README.md)
- [Component registry](ab/default.nix) · [Flake assembly](lib/flake) ·
  [Isolated consumer tests](lib/tests) ·
  [Update tasks](ab/repo/update/README.md)
- [Rust packaging](ab/core/packaging/rust/README.md) ·
  [Bun packaging](ab/core/packaging/bun/README.md) ·
  [HTTP releases](ab/core/packaging/web/README.md)

<!-- markdownlint-configure-file { "MD033": { "allowed_elements": ["details", "summary"] } } -->

<details>
<summary>Bind components, overlays and upstream packages</summary>

### Standalone consumers

Set `ab = inputs.az.lib;` for named resources such as `ab.runtime.incus.images`,
`ab.repo.update.bash`, `ab.services.analytics.umami.compose` and
`ab.services.stalwart.scripts.helper`. Prefer these to importing private paths.
Use `ab.core.mk` for package authors, `ab.forPkgs` to bind a package set and
`ab.withRepository` for a repository. Only `services` is open to
`withExtensions`; registration works on either side of `withRepository`.
Component `testing` attributes are for integration tests.

- `repository.externalPackagesFor system` takes upstream derivations or
  constructors keyed by manifest name. `packages.stdPackages` includes them;
  `packages.localPackages` excludes them, their aliases and their tools from
  local source tasks. Run those tasks in the provider's checkout.
- `mkFlake` installs toolchain overlays before repository packages. Override
  `overlays = {inputs, toolchains, packages}: ...;` to insert local overlays.
  `moduleSystem` selects the platform for module exports.
- `devShells` and `extendedChecks` receive `{system, pkgs, packageSet, tasks}`.
  `checks` also has host and output context. Refer to sibling checks lazily.
- `fleet` takes `config`, an inventory or function of canonical stacks, and a
  host factory. The same hosts feed image generation. Only canonical stacks
  export deployment targets, never their placement aliases. See
  [fleet assembly](lib/flake/fleet.nix).

To try tracked edits from a local checkout, add
`--override-input az git+file:///absolute/path/to/az --no-write-lock-file` to
the consumer's root flake check. Append `?rev=<full-commit>` for a fixed
revision. File-based entry points are separate. Review the resulting upstream
pin, shared inputs and deployment changes; never commit the local URL. Retain
the prior consumer revision, lock and matching tools together for rollback.

</details>

<details>
<summary>Connect storage, websites and public routes in ab</summary>

### Inspect infrastructure bindings

The website example passes values between targets. What if you also need to
check **which application may read an asset bucket**? In the owning stacks,
describe a resource on the producer and request an operation on the consumer:

```nix
{
  platform.deployment.targets.storage = {
    type = "terraform";
    directory = "infra/storage";
    provider = "edge-prod";
    outputs = { bucket = "string"; ready = "bool"; };
    readiness = "ready";
    provides.assets = {
      kind = "bucket";
      output = "bucket";
      native = true;
      operations.read."production/site" = {
        identity = "site";
        policy = "read-assets";
      };
    };
  };

  production.deployment.targets.site = {
    type = "terraform";
    directory = "infra/site";
    provider = "edge-prod";
    bindings.assets = {
      resource = "platform/assets";
      kind = "bucket";
      operation = "read";
    };
  };
}
```

These are `ab` declarations, not standalone manifest fields. The
[repository fold](lib/tests/deployment-bindings.nix) checks the consumer,
operation, resource kind and provider instance. The grant names nonsecret
identity and policy references. Native bindings cannot cross instances.

For Terraform the fold derives an input from a string export and boolean
readiness output. A NixOS offer adds the host to `requires` without claiming
application readiness. An existing external resource can use
`deployment.external.NAME` with a provider and no invented target or value.
Inspect `config.deploymentBindings."production/site".assets` and export
`config.deployment` intact: the graph is **inspection-only**.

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

</details>

<details>
<summary>Integrate the controller, agent and Nixbot into a managed fleet</summary>

### Use the products

Forward `az-cli`, `az-agent` and `nixbot` from `inputs.az.packages.${system}`
and `az` and `nixbot` from `inputs.az.apps.${system}`. Expose the same packages
to `inputs.az.nixosModules.az-agent` and `inputs.az.nixosModules.nixbot`.
Optional age identity management needs the consumer's age module. The controller
is `ab.services.az.module` on the bound registry.

- Keep `bin/az`, its `libexec/az` worker and the matching Nix adapter together.
  Bash Nixbot uses the matching AZ delegate and generation admission helper. The
  Rust compatibility binary is for testing, not a second installed launcher.
- Managed inventory needs a Git worktree and its deployment dependencies. Keep
  `hosts/nixbot.nix`, controller policy, Terraform roots and service
  declarations in the infrastructure repository. Generated physical hosts use
  `ab.system.storage.disko` and the consumer's `lib/profiles/disko.nix`.
- For Bash re-execution, `pkgs/tools/nixbot/nixbot.sh` must dispatch the
  selected worktree's own locked `#nixbot` app. Preserve the directory,
  arguments, overlay selection and exit status. Never pick an ambient launcher.
- The creator waits and removes only its own checkout. A child borrows that
  worktree and allocates its own runtime and diagnostics. Never pass a user
  checkout or user state through internal handoff variables. Failed Git removal
  preserves the checkout; explicit `clean` is a separate operation.

</details>

<details>
<summary>Build and test on x86-64 Linux</summary>

### Develop on x86_64-linux

Run both the native workspace and flake checks. The
[CLI](pkgs/tools/az-cli/default.nix) and
[agent](pkgs/tools/az-agent/default.nix) reserve tests of trusted ancestors,
ownership, ACLs and devices for a normal Linux host. In a sandbox that remaps
root, the packaged worker must refuse the native adapter.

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

The [update policy](lib/update-policy.nix) covers AZ's flake, child wrappers and
shared Compose defaults, not consumer pins or deployed images.
`nix run .#update -- --report` contacts registries; the checks use fixtures.

</details>

### Release downloads

Choose a [standalone binary](lib/standalone.nix) for the CLI on x86-64 Linux
(glibc 2.39 target, standard loader and libgcc). It runs without a Nix store but
omits the native Nix adapter. Use the signed Nix cache for the full CLI, agent,
Bash launcher, private source and support paths. Keep an
[offline recovery bundle](#retain-a-runtime-for-recovery) separately if needed.

<details>
<summary>Download the CLI or signed Nix cache</summary>

Use a reviewed [downloader](lib/distribution.py), Python 3.11+ and `gh` with
read-only access to this private repository. Get the **full revision** and
**index SHA-256** from independent trusted policy, not the download itself.
Releases are tagged `az-<full Git revision>`. Use a fresh private directory
under a trusted parent for each download.

```bash
python3 lib/distribution.py fetch standalone "$rev" --index-sha256 "$digest" --output "$fresh"
# Or, for a Nix bootstrap (omit --reuse on the first download):
python3 lib/distribution.py fetch nix "$rev" --index-sha256 "$digest" \
  --output "$fresh" --reuse "$previous"
```

End the credentialed step before execution. Decompress the standalone
`az-x86_64-linux-gnu.gz` to a fresh executable named `az`. For Nix, expose
`$fresh/cache` read-only as a `file://` substituter alongside the approved
public cache. Require signatures and provision the approved AZ key separately.
`--reuse` rechecks compressed objects by digest across releases. Never share
private caches with untrusted jobs.

</details>

<details>
<summary>Retain and restore an offline runtime</summary>

### Retain a runtime for recovery

Use the reviewed [recovery helper](lib/recovery.py) from the repository that
produced the tools. Keep its signed revision, Git history, locks and required
sources separately. Recovery covers the runtime, not credentials, infrastructure
or service data.

```bash
# From the producing repository; AZ is an absolute path to reviewed tooling.
python3 -IB "$AZ/lib/recovery.py" pack "$rev" --output "$assets"
```

Packing needs existing trusted x86-64 Linux outputs and offline inputs. It never
builds. A disposable Nix key signs only the three products, native adapter and
Bash support paths. Preserve third-party signatures. Review the resulting
`az-recovery-x86_64-linux.json` and `az-recovery-x86_64-linux.nar` against the
producing revision. Keep the index digest and public verifier independently.

```bash
check=("$rev" --assets "$assets" --index-sha256 "$digest" --public-key "$verifier")
python3 -IB "$AZ/lib/recovery.py" verify "${check[@]}"
# Linux rehearsal: Nix-store Python and Nix, Bubblewrap, no publishing credentials.
python3 -IB "$AZ/lib/tests/recovery.py" "${check[@]}"
```

Verification imports into an empty private store without changing machine trust.
`--restore-to <new-directory>` retains the store under a private parent without
installing or activating it. The [rehearsal](lib/tests/recovery.py) rejects a
damaged archive and an untrusted signer before exercising the three tools
without a network.

Only after explicit publication approval, the producing repository can use
`verify … --publish OWNER/REPO`. Requires an existing signed annotated tag
`REPO-tools-<full revision>` pointing to that commit, subject
`OWNER/REPO tools <revision> <index SHA-256>` and body line
`Nix-Public-Key: <verifier>`. The publisher requires the same tag object on
private GitHub and uploads only the two verified copies. It never creates or
moves tags. Qualify a fresh read-only download independently before relying on
it. Keep current, previous and any still-supported recovery routes.

</details>

<details>
<summary>Rehearse, sign and qualify a release</summary>

### Rehearse a compatibility release

Start with the three products built in a clean Linux checkout with unprivileged
user namespaces:

```bash
nix build --offline .#az-standalone --no-link
nix develop --offline -f dev.nix default --command python3 -B lib/tests/release.py
```

The [rehearsal](lib/tests/release.py) uses a disposable signer and local assets
under `.cache/runs/`. It verifies both downloads and the full closure, then
exercises a synthetic consumer lock pointing at the actual source NAR. Separate
networkless stores start with bootstrap tools and public inputs only. The test
requires the exact package and app paths, matching versions, zero builds and the
same CI request across two inventories. A missing or untrusted CLI must stop
before dispatch. It publishes nothing and changes no machine trust.

For development, `--source /nix/store/…-source` accepts a prepared export.
`--upgrade-source /nix/store/…-source` checks a second, already-built CLI-only
change against the first store with no public cache. It must reuse unchanged
private blobs. Neither export proves a clean Git release.

### Prepare and qualify a release

Keep signing keys and publication credentials **outside Actions**. The
[manual workflow](.github/workflows/qualify-release.yml) only reads releases.
Signing, tag approval, publication and consumer trust are separate decisions.

1. Build and qualify the reviewed revision with its own locks, including
   `az-standalone`. On an isolated signing host with the verified paths and a
   clean signed checkout, use a new Nix key named `az-release-<revision prefix>`
   on private temporary storage. Never reuse Git, fleet or rehearsal keys.

   ```bash
   python3 lib/distribution.py pack "$rev" --key-file "$keyfile" \
     --against "$prior_index" "$prior_approved_digest" \
     --public-key "$verifier" --output "$new_assets"
   ```

   Supply `--against` for **every** supported release, including rollback pins.
   The packer compares local NARs at overlapping paths against independently
   approved indexes. If bytes differ, recover the verified object in a clean
   store or produce a new path. Never sign conflicting bytes. Discard the
   private key after packing. Keep the public verifier and index digest with the
   approval.
2. Transfer only the assets to the publisher. Verify the source, outputs, digest
   and key against independent policy before authorizing a tag:

   ```bash
   check=(python3 lib/distribution.py verify "$rev" --assets "$new_assets"
     --index-sha256 "$digest" --public-key "$verifier")
   "${check[@]}"
   ```

3. Only after approval, use a signed annotated tag `az-$rev` on private
   `abird-ai/az` at that exact commit. Its subject must be `AZ $rev $digest`;
   include `Nix-Public-Key: $verifier` on its own body line. Expand all values.
   Verify the tag against trusted Git signer policy. With explicit publication
   approval, `"${check[@]}" --publish` checks the signatures, remote tag object
   and payloads before calling `gh release create --verify-tag`. Inspect drafts
   after interruption. Never overwrite a tag or asset.
4. With authorization, run the [cold check](lib/tests/published.py) from
   reviewed `main` with approved public metadata:

   ```bash
   gh workflow run qualify-release.yml --repo abird-ai/az --ref main \
     -f revision="$rev" -f index_sha256="$digest" -f cache_public_key="$verifier"
   ```

   Check the workflow revision and result. It verifies the tag and non-draft
   release, runs [standalone checks](lib/tests/standalone.sh) before installing
   Nix, verifies the signed cache and exercises the consumer in separate stores.
   This doesn't grant another repository access.
5. Separately test a real locked consumer on a fresh runner. Enforce cache and
   signature policy with no warm AZ paths, local builds or remote builders:

   ```bash
   export AZ_NIX="$(command -v nix)"
   flags=(--max-jobs 0 --option builders "" --option allow-import-from-derivation false
     --no-update-lock-file --no-write-lock-file)
   nix run "${flags[@]}" .#az -- fleet version
   nix run "${flags[@]}" .#nixbot -- version
   nix build "${flags[@]}" --no-link --print-out-paths .#az-cli .#az-agent .#nixbot
   ```

   Compare paths, not just versions. Exercise request construction with an
   isolated receiver. Missing or untrusted outputs must block dispatch without a
   source build. Apply the same acquisition policy in CI. Intentional builds of
   deployment targets are separate. Retain supported rollback releases, their
   locks, verifiers and recoverable dependencies. Recheck a prior pin before
   retiring a recovery route.

</details>

## FAQ

**Do I need Nix?** Not for standalone graph inspection or a Terraform-only
project. Use the selected Terraform engine for planning and changes. NixOS
systems, Nix artifacts and the `ab` library need Nix.

**Do I have to adopt the whole framework?** No. Keep your flake, use `az.toml`
or `az.json`, or export a graph from `ab`. The graph is the interface. You can
also use just one builder or service module without running AZ.

**Does a successful plan authorize a deployment?** No. Selection, permission,
backend authorization and target admission are separate checks. A managed
`deploy --dry` can still build systems; use `graph` for declaration-only review.

**Does changing the source pin require a binary release?** No. A project can
build from its locked input. A runner with builds disabled needs trusted
substitutes for the exact paths the lock selects.

## Related projects

- **[AW](https://github.com/abird-ai/aw)** programs agents, tools and graphs of
  work.
- **[ZeroGravity](https://github.com/abird-ai/zerogravity)** programs model
  inference, from kernels to serving.

AZ can deploy the hosts and services behind either project. It requires neither.

## Contributing

Keep examples small enough to run outside a managed fleet. For a change to
selection or execution, show which targets are selected, which operations are
allowed and what happens when a prerequisite fails. For an `ab` change, test the
public interface from a consumer.

## AI disclosure

AI assists with implementation, tests and documentation. Humans own the design,
review and release decisions.

## License

AZ will be released under the [MIT License](https://opensource.org/license/mit).
Third-party components retain their respective licenses. See
[source attribution and notices](NOTICE.md).
