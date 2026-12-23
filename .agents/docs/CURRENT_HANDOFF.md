# Current handoff

Start with the [plan queue](../plans/TODO.md). Read the owning plan and its TODO
before editing. Check the working tree for concurrent changes. Only the
coordinator updates the shared checklist.

- [Architecture](ARCHITECTURE.md) maps public interfaces to source owners.
- [Build status](BUILD-STATUS.md) distinguishes local checks, native tests,
  release qualification and deployment.
- [Studio](../plans/studio-fleet/README.md) is a fictional consumer. The
  [roadmap](../../README.md#implementation-status-and-roadmap) separates the
  proposed fleet from today's adapters.

The installed Nixbot launcher is Bash. The Rust compatibility path does not
authorize a switch. A consumer update, live operation or release requires its
own approval and verification.
