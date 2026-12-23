# Source attribution

AZ is licensed under the [MIT License](LICENSE). Third-party material retains
its original licenses and notices.

- Initial framework (`ab/` in Z, now `lib/`), isolated consumer checks and
  Nixpkgs pin: abird-ai/z `eec01ebdd81d53d107cec823369dcaa22ee2f5bc`, Prasanna
  Loganathar and Peter John Bushnell. The latter's web bundling change is
  `3d2b5fc4e60d8426543ae4d5c1d0f32bbc8ac208` (2026-11-28).
- Proxy error logging in `lib/stack/ingress-declarations.nix` and
  `lib/services/nginx/default.nix`: Peter John Bushnell, abird-ai/z
  `1914673b45fbec9edf56b0f6da47c86729dbc711` (2026-12-14). No site declarations
  included.
- AZ CLI, AZ agent, Bash Nixbot, tests and build inputs: the same Z baseline
  (`eec01ebdd`), Prasanna Loganathar, Peter John Bushnell and Bushstar. The
  Nixbot changes include Cloudflare Access routing (`7610fb005`), ordinary-host
  rollback (`625484861`) and the parity ledger (`02e66c1d5`). The CLI retains
  its MIT package declaration. Test key pairs are generated per test; no
  deployment credentials or consumer inventories are included.
- Shared Pvl/Nix lineage: retain the [MIT notice](licenses/pvl-nix-MIT.txt) for
  material from that project. This notice does not relicense other
  contributions.
