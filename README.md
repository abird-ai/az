# AZ

The `ab/` framework composes packages, NixOS services, runtimes and deployment
stacks. This repository packages the [AZ CLI](pkgs/tools/az-cli/README.md),
[host agent](pkgs/tools/az-agent/README.md) and Bash Nixbot together. It doesn't
contain a deployment inventory or manage a fleet by itself.

## Use the framework

For a flake input named `ab`, the static registry is `inputs.ab.lib`. Bind it to
the caller's package set as needed:

```nix
{inputs, pkgs}: let
  ab = inputs.ab.lib.forPkgs {pkgs = pkgs;};
in {
  imports = [ab.services.kache.module];
}
```

Use `inputs.ab.lib.core.mk` for the portable package-author surface or
`inputs.ab.lib.withRepository` for explicit repository bindings. Inventory,
deployment authority and package overlays belong to the consumer. A sibling
checkout is not required. No release tag is available yet.

## Use the products

For a pinned input, forward `inputs.ab.packages.${system}` entries `az-cli`,
`az-agent` and `nixbot` directly. Expose the same derivations to the NixOS
package set for the defaults in `inputs.ab.nixosModules.az-agent` and
`inputs.ab.nixosModules.nixbot`. The latter's optional age identity management
requires the consumer's age module. The controller module remains available as
`ab.services.az.module` on the bound registry.

Forward `apps.${system}.az` and `apps.${system}.nixbot` from the same input.
Bash owns the installed `nixbot` and uses the matched AZ delegate and generation
admission helper. The Rust compatibility binary is Cargo-tested only. Keep
`bin/az`, its `libexec/az` worker and its matching Nix adapter together.

Commands operate on the **infrastructure checkout**. Keep its
`hosts/nixbot.nix`, controller policy, Terraform roots and service declarations
there. Generated physical hosts use the bound `ab.system.storage.disko` and the
consumer's `lib/profiles/disko.nix`. Bash also requires
`pkgs/tools/nixbot/nixbot.sh` in the selected worktree. Where re-execution is
used, that entry must dispatch the worktree's own locked `#nixbot` app,
preserving the invocation directory, arguments, overlay selection and exit
status. Do not resolve an ambient or latest Nixbot instead.

Inventory commands require a Git worktree and its configured deployment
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

## Rehearse a compatibility release

After the checks above, from a clean Git checkout on Linux with unprivileged
user namespaces:

```bash
nix develop --offline -f dev.nix default --command python3 lib/tests/release.py
```

The [local rehearsal](lib/tests/release.py) exports the three already-built
runtime closures to a temporary signed file cache. It verifies the signatures
and contents recursively in an empty store. Separate networkless consumers start
with Nix, Git, SSH, Bash and the locked sources, but no AZ products. They cannot
see the host store, daemon or signer. The test checks:

- Cold substitution of the exact CLI, agent and Bash package and app paths. The
  final Nixbot join must allow substitution even with zero builders.
- Both installed versions, then the same CI request across two inventory
  destinations. The infrastructure revision and SSH receiver are fixtures.
- No build activity or dispatch when just the AZ root is missing or the signer
  is untrusted.

The test uses disposable keys and stores under `.cache/runs/`. It changes no
machine trust and publishes nothing. `--source /nix/store/…-source` accepts a
prepared source for development, not proof of a clean Git release.

## Distribute the three tools together

1. Qualify the reviewed source revision and its own locks. Use an isolated
   release builder. Keep the signing key and cache write access out of builds,
   pull requests and consumer jobs.
2. Only after release approval, copy the full runtime closures of `az-cli`,
   `az-agent` and `nixbot` to the approved signed cache. Use recursive Nix
   copies, not individual executables. Verify retrieval, contents and signatures
   from an independent empty store before changing a consumer pin. Keep the
   previous supported revision, locked inputs and closures available for
   rollback.
3. Provision read-only private source access, the cache and its public key
   outside the infrastructure checkout. With no warm AZ paths, run from the
   consumer root with local and remote builders disabled:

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
