# studio-fleet

Base: `3412434`

## Committed

### `3412434` — Introduce AZ

- Show the website graph, host inventory and optional framework.

## Uncommitted

- [x] Connect the single-host, multi-host and mixed graph examples.
- [x] Show Studio's full deployment and distinguish planned adapters from
      supported operations.

## Tests and verification

- [x] `nix-instantiate --parse` and `bash -n` — README snippets parsed.
- [x] Standalone `az fleet graph`, `stacks`, `bindings` and `targets` in
      networkless fixtures — website output matched; staging stayed separate;
      production rejected a grant to activate the imported database.
- [x] `az fleet plan --flake .` with synthetic derivations — selected `web`
      alone and ordered `db`, `web`, `worker` as documented. No NixOS builds,
      live host observations, provider access or deployment.
- [x] `deno fmt --check`, `markdownlint-cli2` and local link checks passed.
      Shared agent guidance and the TODO spec match AW.
