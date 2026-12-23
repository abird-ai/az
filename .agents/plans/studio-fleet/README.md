# Studio fleet

Author: GPT-6.3 Astra

Owner: @pvl

Show how a small team can adopt AZ without moving configuration, infrastructure
state or application code into AZ. Use a fictional project, Studio, throughout
the [walkthrough](../../../README.md#bring-your-own-flake). Track work and
verification in [TODO](TODO.md).

## Decisions

- Begin with one SSH-ready machine. Keep ordinary `nixosConfigurations` as the
  system definitions. Introduce selection and ordering before stacks.
- Move to explicit targets when infrastructure and builds enter the graph.
  Preserve the configuration names. Show both a narrow application selection and
  the larger production stack, including what neither may change.
- Separate an application's requirements from placement. Moving the API from
  Podman to GKE changes the runtime, identity and network path, not the database
  owner or the app's contract.
- Use a single producer for each cluster, database, image and public route. Roll
  out only against verified inputs. A provider creates a cluster; its controller
  reconciles workloads. AZ coordinates changes between owners.

## Scope

The README owns the examples. The [architecture](../../docs/ARCHITECTURE.md)
maps them to live code. Show the multi-provider end state as a design, not a
supported manifest or a request to implement adapters. Do not import a
consumer's private inventory or run a deployment to check documentation.
