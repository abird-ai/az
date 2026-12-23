# Contributing to az

Welcome — we'd love to build az with you. This guide covers the best ways to
contribute, how work is planned, and the engineering principles we hold to. For
how we use AI, see the AI disclosure in the [README](README.md#ai-disclosure).

## Best ways to contribute

- **Design and architecture.** Open an issue describing the problem,
  alternatives, correctness constraints, and expected impact. For nontrivial
  work, propose a plan under `.agents/plans/<plan>/` (see
  [How work is planned](#how-work-is-planned)) and link it from
  `.agents/plans/TODO.md` so people and AI agents reason from the same
  decisions.
- **Contained implementation.** Send a focused PR with source references, tests,
  and measured results where applicable, working from the plan's `TODO.md`.
  Parallel agents keep their own checklist under
  `.cache/runs/<plan>-<agent-id>/TODO.md` until a coordinator integrates it.
- **Research and verification.** Contribute reproducible analysis, failing
  cases, hardware measurements, counterexamples, or simpler architectural
  options. Keep reproduced evidence separate from hypotheses.
- **Documentation fixes.** Small PRs are welcome; a typo or broken link needs no
  plan.

## How work is planned

Follow the [TODO spec](.agents/plans/README.md#todo-spec) and use the
[plan index](.agents/plans/TODO.md). Keep plan details and decisions with their
owning plan, and implementation and verification in its `TODO.md`.

## Engineering principles

Keep one deployment graph. Selecting a service names its owning target; it
doesn't grant permission to apply a Terraform root or activate a host. Test
which targets are selected, what changes are authorized, and what happens if a
prerequisite fails or a result is unknown.

Keep `ab` usable without the CLI and the CLI usable without `ab`. Test changes
to the public Nix interface from a consumer. Keep inventory, credentials and
deployment policy in the consuming project. Use synthetic hosts and isolated
state in examples and tests.

Prefer minimal, composable changes over new infrastructure. Distinguish graph
inspection from planning and verified execution. Follow the
[repository guidelines](AGENTS.md) and the
[build and test instructions](README.md#develop-on-x86_64-linux). Report what
you ran and what remains unverified.

## AI-assisted contributions

Implementations are AI-assisted by default, so they need no special marking.
Plans record their authorship instead:

- **Human-led:** `Author: Prasanna Loganathar` and
  `Co-authors: GPT-6.1-Sol, GPT-6-Astra, DeepSeek v4.1 Flash`.
- **AI-led:** `Author: GPT-6.1-Sol, GPT-6-Astra, DeepSeek v4.1 Flash`.

Reviewers — human and AI — can then see at a glance how a plan was produced and
weigh its design accordingly.

See the README's [AI disclosure](README.md#ai-disclosure) for how the project
itself is built.

Thank you for helping make az better.
