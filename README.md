# az

**Deploy applications and infrastructure as one dependency graph.**

AZ is a Rust deployment engine. Start with one NixOS machine or an existing
Terraform project. Connect builds, services and cloud resources through typed
outputs. Deploy just the part you own.

Use the CLI on its own or compose applications in Nix with `ab`. The goal is to
grow from one machine to a multi-cloud platform without reorganizing your
repository around a new tool.

[Quick start](#quick-start) · [Several hosts](#deploy-a-group-of-hosts) ·
[Without Nix](#try-the-graph-without-nix) ·
[Mixed fleet](#put-it-all-in-one-flake) · [The ab framework](#use-the-framework)
· [Full Studio fleet](#the-studio-fleet) · [Architecture](#architecture) ·
[Roadmap](#implementation-status-and-roadmap) · [Engineering](#engineering)

## Quick start

Studio starts with **one NixOS machine**. Later it adds a database, a worker, a
staging server and a website on the edge. You can follow the same project all
the way to a [multi-cloud fleet](#the-studio-fleet), or
[try the graph without Nix](#try-the-graph-without-nix).

### Bring your own flake

Get the [AZ CLI](#release-downloads), or run `nix shell .#az-cli` from an AZ
checkout on x86-64 Linux and change to your infrastructure project. If you also
use Microsoft's Azure CLI, check which `az` is on your path.

Already have `nixosConfigurations.web`? Add **one line** to your flake's
outputs:

```nix
az.fleet.hosts.web.target = "web.example.org";
```

That's the entire AZ configuration. The key `web` selects your NixOS system;
`web.example.org` is its SSH destination. No AZ flake input, module, agent or
controller required.

<details>
<summary>Starting without a flake? Here's the complete flake.nix</summary>

Start with the machine's working NixOS configuration, including its hardware
imports, in `hosts/web/configuration.nix`. Keep SSH access enabled. Choose the
Nixpkgs branch and architecture appropriate to that installation.

```nix
{
  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-26.05";

  outputs = {nixpkgs, ...}: {
    nixosConfigurations.web = nixpkgs.lib.nixosSystem {
      system = "x86_64-linux";
      modules = [./hosts/web/configuration.nix];
    };

    az.fleet.hosts.web.target = "web.example.org";
  };
}
```

Run `nix flake lock` for the new project. In a Git repository, track the flake,
lock and all imported files. Review the system before switching. This deploys to
an installed machine; it doesn't partition a disk or bootstrap credentials.

</details>

From the trusted, locked project, inspect the selection and evaluate the desired
system. Nix may fetch inputs. Outside NixOS, set `AZ_NIX` to the absolute path
of your Nix executable.

```sh
az fleet graph --flake .
az fleet plan --flake . --host web
```

This plan doesn't build or open SSH. It reports the desired system, not what's
running. Keep `--flake .` explicit: managed `az fleet plan` can contact hosts.

**Live operations.** Substitute your own SSH destination. With OpenSSH, trusted
host keys, Nix transfer rights and non-interactive elevation, check the host
first. Run the second command only when you intend to switch it:

```sh
az fleet status --flake . --host web
az fleet deploy --flake . --host web --allow activate:web
```

AZ builds, copies and switches the system when needed. It checks health and both
the running system and persistent profile. If the connection drops, inspect the
last attempt before retrying.

### Deploy a group of hosts

Studio moves PostgreSQL to `db`, adds a background `worker` and keeps `preview`
for staging. Put each machine's configuration under `hosts/<name>/` as above.
Replace just the `outputs` definition:

```nix
outputs = {nixpkgs, ...}: {
  nixosConfigurations = nixpkgs.lib.genAttrs ["db" "web" "worker" "preview"]
    (name: nixpkgs.lib.nixosSystem {
      system = "x86_64-linux";
      modules = [./hosts/${name}/configuration.nix];
    });

  az.fleet = {
    config.defaultHosts = "web";
    hosts = {
      db.target = "db.example.org";
      web = { target = "web.example.org"; deps = ["db"]; };
      worker = {
        target = "worker.example.org";
        deps = ["db"];
        after = ["web"];
      };
      preview.target = "preview.example.org";
    };
  };
};
```

```sh
az fleet graph --flake .                              # db → web
az fleet graph --flake . --target worker              # db → worker
az fleet plan --flake . --target web --target worker  # db → web → worker
```

Both hosts **need** `db`. The worker goes **after** the web host only when both
are selected. The database appears once. None of these commands selects
`preview`. Host ordering doesn't move data or check a database schema.

To switch all three after review, grant each activation explicitly:

```sh
az fleet deploy --flake . --target web --target worker \
  --allow activate:db --allow activate:web --allow activate:worker
```

[Host inventory](pkgs/az-cli/README.md#read-a-nix-flake) ·
[Compare with saved status](pkgs/az-cli/README.md#plan-nixos-systems-and-packages-locally)
·
[Switch and reversal](pkgs/az-cli/README.md#plain-nixos-deployment-and-reversal)

## The deployment graph

A **target** is something you can deploy independently: a whole Terraform root,
a Nix package or a NixOS system. A **stack** gives related targets a namespace
and a set of entry points. Repeat or combine `--service` and `--resource` to
select several names. AZ includes each whole owner once, never just part of a
Terraform state file.

| Declaration | Effect when you select a target                                   |
| ----------- | ----------------------------------------------------------------- |
| `inputs`    | Include the producer and verify a named, typed output before use. |
| `requires`  | Include a prerequisite without passing a value.                   |
| `after`     | Order two targets only if both are already selected.              |
| `roots`     | Choose where selection starts by default.                         |

### Try the graph without Nix

**What would it take to ship Studio's website?** The site needs a build and a
DNS zone. The application team owns the build and the site. The platform team
owns DNS.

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
az fleet graph --why platform/dns --service production/website
az fleet graph --impact --target platform/dns      # Who depends on this zone?
az fleet graph --impact --target platform/dns --from-output zone_id
```

The last command starts with consumers of `zone_id`, then follows their
dependents. It finds `production/site`, not the bundle that supplies it.

For the website, AZ can check DNS and resolve the bundle independently. Only the
site needs both results. If the zone needs a change, the website deployment
stops. The platform team can review `platform/dns` in its own scope.

### From inspection to deployment

Preview two grants with `--details`. The bundle selects the Nix output `out` and
exports it as `path` (type `path`). DNS declares `zone_id` (type `string`). You
can also see each Terraform workspace and any required readiness output. This
command reads declarations, not values:

```sh
az fleet graph --details --service production/website \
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

[Graph schema and selectors](pkgs/az-cli/README.md#inspect-a-deployment-graph) ·
[Local execution and recovery](pkgs/az-cli/README.md#run-a-local-deployment)

### Put it all in one flake

Studio now runs its API on `web` and publishes the public site separately. Keep
the four `nixosConfigurations` above. In `outputs`, replace the shorthand
`az.fleet` block and keep your existing `.#site` package. If you don't have one,
the sample package below is enough for both plans:

```nix
az.fleet = import ./fleet.nix;
packages.x86_64-linux.site =
  nixpkgs.legacyPackages.x86_64-linux.writeTextDir "index.txt" "Studio";
```

Use the system running AZ for the package, not the remote host's architecture.
In a Git project, track `fleet.nix` before planning.

The same graph now spans three stacks. A release of the website doesn't touch a
NixOS host. A rollout of the API doesn't build the website.

```text
platform       db                    dns
               │                     │ zone_id
production     ├─► web               └──► site ◄── bundle
               └─► worker
staging        web (preview)
```

<details>
<summary>Complete fleet.nix — hosts, Terraform roots and a Nix package</summary>

This is the long form of the inventory. It includes the website declarations
from `az.toml` directly; don't maintain a second copy. The `host` helper keeps
each machine's original NixOS configuration and SSH destination.

```nix
let
  host = name: {
    type = "nixos";
    configuration = name;
    connection.host = "${name}.example.org";
  };
in {
  schemaVersion = 1;
  roots = ["production/web"];

  stacks.platform = {
    roots = ["db" "dns"];
    targets.db = host "db";
    targets.dns = {
      type = "terraform";
      directory = "infra/dns";
      outputs.zone_id = "string";
    };
  };

  stacks.production = {
    roots = ["web" "worker" "site"];
    targets = {
      web = host "web" // { requires = ["platform/db"]; };
      worker = host "worker" // {
        requires = ["platform/db"];
        after = ["web"];
      };
      bundle = {
        type = "artifact";
        builder = "nix";
        package = "site";
        outputs.path = "path";
      };
      site = {
        type = "terraform";
        directory = "infra/site";
        services = ["website"];
        inputs.zone_id = { from = "platform/dns"; output = "zone_id"; };
        inputs.bundle = { from = "bundle"; output = "path"; };
      };
    };
  };

  stacks.staging = {
    roots = ["web"];
    targets.web = host "preview";
  };
}
```

</details>

```sh
az fleet stacks --flake .
az fleet graph --flake .                              # production/web and its db
az fleet graph --flake . --target staging/web         # just preview
az fleet graph --flake . --service production/website # DNS, bundle and site
az fleet graph --flake . --stack production           # both production branches
az fleet plan --flake . --target production/web --target production/bundle
az fleet plan --flake . --stack production --nix-only
```

The project default and each stack's roots are separate. The first plan resolves
only Nix targets. The `--nix-only` preview keeps the whole production selection:
it shows the desired systems and bundle without building them and marks
`platform/dns` and `production/site` as unplanned. It doesn't check whether the
rollout can proceed.

**What changed for the database?** It now belongs to the platform team. With
`--stack production`, AZ checks `platform/db` and rejects
`--allow activate:platform/db`. The platform team must select the database in
its own scope to change it.

With the [website package and Terraform roots](#from-inspection-to-deployment)
in place and the platform current, this is the **live** production rollout:

```sh
az fleet run --flake . --stack production \
  --allow activate:production/web --allow activate:production/worker \
  --allow build:production/bundle --allow apply:production/site
```

`run` can converge permitted prerequisites. `deploy` also requires any Terraform
root it applies to be explicitly selected as a root. Neither command grants
itself permission to change the platform or staging.

## Use the framework

**AZ executes deployments. `ab` is a Nix library for defining what to deploy.**
Bind `ab = inputs.az.lib;` rather than importing the [source](lib/) directly.
Use either independently. A package can use the builders without a fleet. An
application can use the service modules without adopting a new deployment
workflow.

Add AZ to your flake and commit the reviewed `flake.lock`. The public source
doesn't require GitHub credentials.

```nix
inputs.az.url = "git+https://github.com/abird-ai/az?ref=main";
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

[Package a web release](lib/core/packaging/web/README.md#http-releases) ·
[Publish a website](lib/services/websites/README.md) ·
[Allocate PostgreSQL databases](lib/services/postgres/README.md) ·
[Collect signals](lib/services/observability/README.md) ·
[Route analytics](lib/services/analytics/README.md)

## The Studio fleet

**Design preview, not a runnable manifest.** Studio has outgrown its four
machines. Its public API needs rolling updates, inference needs GPUs, and
PostgreSQL must stay on Studio's hardware. The aim is to change **where a
workload runs** without rewriting **what it needs**.

```text
                        Cloudflare DNS and ingress
                     ┌────────────┼────────────────┐
                     ▼            ▼                ▼
                 Website         API            Webhooks
                 Workers      GKE × 4           Cloud Run
                     │            │                │
                 R2 assets        └───────┬────────┘
                                  Private network
                       ┌──────────────────┼─────────────────┐
                       ▼                  ▼                 ▼
                NixOS + Incus       Internal K3s        NixOS + Podman
                PostgreSQL          GPU inference       Studio agent
                Kanidm                                  Model/tool clients
                Garage backups
                Daily maintenance

              VictoriaMetrics, logs and traces · GoatCounter and Umami
```

This is a map of the fleet, not a deployment order. Studio can release a website
without touching the cluster. It can move the API from Podman to GKE without
moving the database. That move still needs a compatible image, private
connectivity, a new workload identity and verified access.

### Six workloads, two placements

| Workload    | Small self-hosted installation       | Production                        |
| ----------- | ------------------------------------ | --------------------------------- |
| Website     | nginx on `studio-srv`                | Cloudflare Workers and R2         |
| API         | Podman on `studio-srv`               | Four replicas on GKE in `studio`  |
| Webhooks    | Podman on `studio-srv`               | Cloud Run in Singapore            |
| Inference   | Podman on `studio-gpu`               | GPU nodes on internal K3s in `ai` |
| Agent       | Podman on `studio-srv`               | Podman on `studio-agents`         |
| Maintenance | Daily systemd timer on `studio-data` | Same timer next to PostgreSQL     |

<details>
<summary>Studio's repository, workload catalog and production placement</summary>

One possible layout in Studio's own repository. Keep each infrastructure root
independently deployable and keep credentials out of the graph.

```text
studio/
├── flake.nix, flake.lock
├── hosts/                         # NixOS: physical, Incus guests and GCE
├── pkgs/                          # Website, OCI images and native packages
├── infra/
│   ├── dns/                       # Public zones
│   ├── cloudflare-platform/       # R2 and access policy
│   ├── site/                      # Worker release
│   ├── gcp-network/               # VPC and private connectivity
│   └── gcp-gke/                   # Cluster provisioning
└── config/
    ├── platform/                  # Networks, hosts and cluster references
    └── studio/
        ├── resources/             # Database, uploads, identity and routes
        ├── workloads/default.nix
        └── placements/
            ├── self-hosted.nix
            ├── staging.nix
            └── production.nix
```

**Proposed** `config/studio/workloads/default.nix`. The API asks for a database,
an uploads bucket and a client identity, not a PostgreSQL address or a cloud
account.

```nix
{pkgs}: {
  website = {
    artifact = pkgs.studio-website;
    analytics.pageviews = "traffic";
  };
  api = {
    image = pkgs.studio-api.oci;
    ports.http = 8080;
    bindings.database = "databases.studio";
    bindings.uploads = "objectStores.assets";
    bindings.identity = "identities.studio-api";
  };
  webhooks = {
    image = pkgs.studio-webhooks.oci;
    ports.http = 8080;
  };
  inference = {
    image = pkgs.studio-inference.oci;
    resources = { gpu = 1; memory = "24Gi"; };
  };
  agent = {
    image = pkgs.studio-agent.oci;
    bindings.models = "gateways.models";
    bindings.tools = "gateways.tools";
  };
  maintenance = {
    package = pkgs.studio-maintenance;
    schedule = "daily";
  };
}
```

**Proposed** `config/studio/placements/production.nix`:

```nix
{
  website = { runtime = "cloudflare-workers"; provider = "cloudflare"; };
  api = {
    runtime = "kubernetes";
    cluster = "production";
    namespace = "studio";
    replicas = 4;
  };
  webhooks = { runtime = "cloud-run"; provider = "gcp-sg"; };
  inference = {
    runtime = "kubernetes";
    cluster = "internal";
    namespace = "ai";
  };
  agent = { runtime = "podman"; host = "studio-agents"; };
  maintenance = { runtime = "systemd"; host = "studio-data"; };
}
```

Staging can bind a different database and use an external inference endpoint.
Placement still has to satisfy the workload: a CPU-only pool can't run this
inference service, and nginx needs a static bundle, not a Worker entry point.

</details>

### What would an API release touch?

In the proposed graph, selecting `production/api` follows five inputs:

```text
production/api
├── production/api-image            published OCI digest
├── platform/gcp-gke                cluster_ref
│   └── platform/gcp-network         VPC and private connectivity
├── platform/studio-data            PostgreSQL database and access
├── platform/cloudflare-platform    R2 uploads and access
└── platform/studio-identity        Kanidm client binding
```

The cluster reference comes from the Terraform root that owns GKE, not a second
cluster target or the operator's current Kubernetes context. Bindings carry
nonsecret references. A database address alone doesn't prove the API can reach
it or log in.

For a new image, the intended deployment verifies the published digest and
existing bindings, rolls out four replicas, then checks readiness and the API
route. A missing cluster blocks the release. Provisioning it is a separate
platform operation. Kubernetes keeps reconciling the workload after AZ exits.

<details>
<summary>Design preview: an image update versus an empty environment</summary>

On an existing platform, only the API needs a rollout. This is illustrative
output, not a command transcript:

```text
production/api                   Proposed image update
  Network and GKE                Ready
  Database, uploads, identity    Bound
  Image digest                   Waiting for publication
  Deployment                     studio/studio-api · RollingUpdate · 4 replicas
  Service and NetworkPolicy      Unchanged
  Infrastructure changes         None
  Verify                         Ready replicas, application health, route
```

The image change is provisional until the digest is known. Planning should
neither publish the image nor authorize a rollout.

For a new environment, a broader selection that includes platform and route
owners would instead show what can be planned and what's still unknown:

```text
platform/gcp-network             Create network
platform/gcp-gke                 Waiting for network output
production/api                   Waiting for cluster, image and bindings
production/routes                Waiting for API readiness
```

Provision only the authorized roots. Resolve the next inputs from their verified
outputs before planning the next change.

</details>

**Today**, AZ can inspect a cluster reference and its producer. A local Nix
artifact exports a store path, not a published image digest. OCI publication and
Kubernetes rollout are future adapters. See the
[Studio design](.agents/plans/studio-fleet/README.md) and
[implementation status](#implementation-status-and-roadmap).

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

The [AZ controller](pkgs/az-cli/README.md#workflow-authority) journals the move.
The [host agent](pkgs/az-agent/README.md#durable-operations) persists jobs and
service holds across restarts. A
[service move](pkgs/az-cli/README.md#migration-commands-and-states) can seed
data while the source is active, hold both writers for a final checkpoint,
switch traffic after verification and synchronize back before a reversal. The
controller and agents are optional for ordinary local deployments.

## Implementation status and roadmap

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

- [Architecture and source owners](.agents/docs/ARCHITECTURE.md) ·
  [Plan index](.agents/plans/TODO.md) · [Contributing](CONTRIBUTING.md)
- [CLI and fleet workflows](pkgs/az-cli/README.md) ·
  [Graph implementation](pkgs/az-cli/src/fleet/graph) ·
  [Agent jobs and holds](pkgs/az-agent/README.md)
- [Component registry](lib/default.nix) · [Flake assembly](lib/flake) ·
  [Isolated consumer tests](lib/tests) ·
  [Update tasks](lib/repo/update/README.md)
- [Rust packaging](lib/core/packaging/rust/README.md) ·
  [Bun packaging](lib/core/packaging/bun/README.md) ·
  [HTTP releases](lib/core/packaging/web/README.md)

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
  export deployment targets, never their placement aliases. If the folded graph
  is inspection-only, `mkFlake` rejects an export that drops that restriction.
  Omit `fleet.deployment` to export no graph. See
  [fleet assembly](lib/flake/fleet.nix).

`fleet.hosts` and `fleet.images` receive `inputSets`. Select a set **before**
module evaluation. For example, inside `mkFlake`:

```nix
{
  fleet.inputSets.next = {
    nixpkgs = "nixpkgs-next";
    homeManager = "home-manager-next";
  };
  fleet.hosts = { mkNixosSystem, inputSets, ... }: {
    edge = mkNixosSystem {
      hostName = "edge";
      inputSet = inputSets.next;
      modules = [ ./edge ];
    };
  };
}
```

Omitting `inputSet` selects `inputSets.default`. `fleet.inputSets.default` maps
logical keys to canonical flake input names (e.g. `homeManager` to
`home-manager`). Other sets inherit omitted keys. AZ rebinds `inputs` for host
overlays, NixOS and Home Manager, not the root flake outputs. Declare the
alternate inputs and their `follows` edges in the consumer flake, including any
other packages or modules that must follow the selected Nixpkgs.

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
      requiredGrant = { identity = "site"; policy = "read-assets"; };
    };
  };
}
```

These are `ab` declarations, not standalone manifest fields. The
[repository fold](lib/tests/deployment-bindings.nix) checks the consumer,
operation, resource kind and provider instance. The grant names nonsecret
identity and policy references. Native bindings cannot cross instances.

Set `requiredGrant` on a binding to require both references exactly as declared
for this target and operation. Omit it to accept the granted pair. The grant's
`policy` is separate from the whole-site access policy checked by
`requiredPolicy`. AZ doesn't verify live permissions.

For Terraform the fold derives an input from a string export and boolean
readiness output. A NixOS offer adds the host to `requires` without claiming
application readiness. An existing external resource can use
`deployment.external.NAME` with a provider and no invented target or value.
Inspect `config.deploymentBindings."production/site".assets` and export
`config.deployment` intact: the graph is **inspection-only**.

For the reverse lookup, `config.deploymentResourceConsumers."platform/assets"`
returns `{ "production/site".assets = "read"; }`. Each target lists its binding
names and requested operations. This includes direct bindings to external
resources, not unused grants, ordinary inputs or transitive users.

To find grants without a matching binding, inspect
`config.deploymentUnusedGrants`. If the bucket also grants `write` to
`production/site`, `deploymentUnusedGrants."platform/assets".write` lists
`["production/site"]` even though the site binds `read`. Fully bound operations
and resources are omitted. This compares declarations, not live usage or IAM.

For the [gateway example](#route-a-host-backed-website), if the domain is
`docs.example.test`, `config.deploymentClaimOwners."https:docs.example.test/"`
returns `{ consumer = "production/edge"; binding = "manual"; }`. Follow that
pair into `config.deploymentBindings` to find the origin. DNS claims include the
zone and point to the publishing binding, not the gateway. If two bindings claim
the same name, the error lists both targets and binding names. This includes
public CNAMEs published from different zones.

To trace the whole path, read
`config.deploymentPublicRoutes."docs.example.test"`. Its `dns` and `gateway`
entries each name a `consumer` and `binding`. The `origin` names the resource
(`production/manual`) and its owner (`production/proxy`). A CNAME appears only
when the target offering that hostname also binds the HTTPS route for that name.
An alias alone doesn't imply a route or prove live DNS.

For names outside that map, check
`config.deploymentUnpairedRoutes."docs.example.test".status`:

- `dns-only` names the `dns` binding, for example an additional alias.
- `https-only` names the `gateway` binding, for example with customer-managed
  DNS.
- `gateway-mismatch` lists both. Compare `dnsTarget`, the target offering the
  published hostname (or `null` for an external resource), with
  `gateway.consumer`, the target binding the HTTPS origin.

These are declaration statuses, not deployment errors.

### Bind a Garage bucket to a backup client

A stack's `deployment = {serviceRegistry}: ...` function can request the
caller's existing service endpoint. For a NixOS storage target and client, add
these fields to their declarations:

```nix
{
  store.provider = "garage";
  store.provides.archive = {
    kind = "bucket";
    s3 = { bucket = "controller-backups"; region = "garage"; };
    operations.backup."production/proxy" = {
      identity = "backup-client";
      policy = "verified-snapshots";
      endpoint = serviceRegistry.clientEndpointForService {
        client = "backup";
        service = "garage";
        portName = "s3";
      };
      scheme = "http"; # Existing private listener, not a public endpoint.
      prefix = "controller-prod";
      verbs = ["list" "get" "put" "delete"];
    };
  };

  proxy.provider = "hosts";
  proxy.bindings.archive = {
    resource = "archive";
    kind = "bucket";
    provider = "garage";
    operation = "backup";
    requiredS3 = { bucket = "controller-backups"; region = "garage"; };
    verbs = ["list" "get" "put" "delete"];
  };
}
```

The registry checks listener access. Optional `requiredS3` checks both the
bucket and region so a change to the destination behind `archive` fails
evaluation. Omit it to accept the offered pair. The fold checks the requested
verbs and prefix against the grant, then exposes path-style SigV4 settings at
`config.deploymentBindings."production/proxy".archive.s3`.

Use `s3.endpointUrl` for the client endpoint, for example
`http://10.10.1.40:3900` or `https://[fd42::40]:3900`. It includes the granted
port but no bucket, prefix or credentials. `s3.endpoint.host` stays unbracketed.

Set `proxy.bindings.archive.scheme = "https";` to require HTTPS. This would
reject the HTTP grant above, not upgrade it. Omit `scheme` to accept the granted
transport. The fold doesn't verify certificates or contact the server.

Omit `proxy.bindings.archive.prefix` to use the granted prefix, or set it to the
same path or a child such as `"controller-prod/reports"`. Use the full
bucket-relative path: `"controller-prod-old"` is a sibling, not a child. An
empty grant prefix denotes the bucket root.

To review a bound grant, inspect
`config.deploymentUnusedS3Verbs."production/archive".backup."production/proxy"`.
If one binding requests `list` and `get` and another requests `put` under a
child prefix, the result is `["delete"]`. Fully requested grants are omitted.
Grants without any binding appear only in `deploymentUnusedGrants`.

Bindings configure the client, not live permissions. The exported graph records
the host dependency, not S3 settings or credentials. The application still owns
its secrets, repository identity, retention and restore verification.

### Bind a PostgreSQL database to an application host

Bind the
[managed allocation](lib/services/postgres/README.md#resolve-a-client-connection)
to one listener, for example
`listener = { service = "postgres"; portName = "sql"; };`. For each NixOS target
that needs the database, declare a `connect` grant:

```nix
{
  store.provider = "data";
  store.provides.reporting = {
    kind = "postgres";
    operations.connect = ab.stack.deployment.postgresGrants {
      inherit allocation;
      database = "reporting";
      grants."production/proxy" = {
        client = "grafana";
        role = "report_reader";
        identity = "dashboard";
        policy = "reports";
      };
      grants."production/jobs" = {
        client = "exporter";
        role = "archiver";
        identity = "batch";
        policy = "archive";
      };
    };
  };

  proxy.provider = "hosts";
  proxy.bindings.reports = {
    resource = "reporting";
    kind = "postgres";
    provider = "data";
    operation = "connect";
    requiredPostgres = {
      database = "reporting";
      role = "report_reader";
    };
  };
}
```

Each grant checks the client's SQL role and listener access separately. The
helper keeps `identity` and `policy` and derives `postgres` from
`allocation.clientForService`. To select a listener explicitly on an unbound
allocation, call that function directly and supply the grant's `postgres` field.

The optional `requiredPostgres` must match both the granted database and role.
It can't set the host or port. Omit it to accept the pair in the grant. Inspect
`config.deploymentBindings."production/proxy".reports.postgres` for the host,
port, database and role. No other client fields are accepted. The inspection
graph adds `production/store` to the proxy's prerequisites without changing SSH
or configuring PostgreSQL.

### Derive Incus instances and fleet hosts together

Use `ab.runtime.incus.helpers.projectFleet` with named targets and the existing
Incus machine options. A manager can control a remote daemon. Its inventory
name, the Incus instance key and the actual instance name may differ.

```nix
let
  fleet = ab.runtime.incus.helpers.projectFleet {
    targets.east = {
      manager = "parent";
      controller = "compute-a";
      fabric = contract.fabrics.east; # project = "prod";
    };
    instances.web = {
      key = "site";
      member = "frontend";
      machine.name = "site01";
      host.groups = ["prod"];
    };
  };
in {
  services.incus-manager = fleet.managers.parent;
  # In the inventory, consume fleet.hosts alongside the parent host.
}
```

Here the manager owns `prod.site`, Incus runs `site01` and the fleet selects
`web`. Only `east` carries the member `frontend`. Move the member to another
attached segment and the guest follows it. Use `reservation` instead of `member`
for a reserved address. If more than one target carries the same member or
reservation, specify `target = "east"` to choose one. Two guests cannot share an
IPv4 or IPv6 address on the same fabric. This includes equivalent IPv6 spellings
on different attachments. The machine and inventory keep the declared spelling.

Without a fabric, specify `target` and keep the machine's existing network. Omit
`host` for a machine that must stay out of fleet selection. The target inherits
the fabric project unless you set `project` explicitly. Fleet hosts default to
IPv4 unless the attached fabric member or reservation has only IPv6. Set
`family` to require a specific address family. `parent` defaults to the manager
and `proxyJump` to the parent.

To compare the projection with evaluated NixOS declarations, include all
managers in scope, keyed by inventory name:

```nix
ab.runtime.incus.helpers.compareAssignments {
  inherit (fleet) assignments;
  managers.parent = { controller = "compute-a"; config = parent.config; };
}
```

`missing` lists projected guests without a declaration; `extra` lists unmatched
declarations. For the same controller, project and actual instance name,
`changed` shows the `projected` and `declared` manager, logical name, desired
state and reconciliation policy. No controller is contacted.

To check declared memory offline, set `physicalHost` on each target and a hard
`machine.limits.memory.max` on each instance. For example, if the `inner`
controller runs inside the guest assigned to `web` on `metal`:

```nix
let
  plan = ab.stack.deployment.incusMemoryPlan {
    inherit (fleet) assignments;
    physicalHosts.metal = { capacity = "64GiB"; reserve = "8GiB"; };
    nestedControllers.inner = { guest = "web"; reserve = "512MiB"; };
  };
in plan.physicalHosts.metal.remainingBytes
```

Pass the complete assignment set. Evaluating the plan checks every budget,
including stopped and manual guests. Use absolute sizes such as `1536MiB` and an
explicit reserve (`0B` if none). Neither the manager nor the SSH jump determines
the physical host.

Each budget's `guestBytes` maps direct guests to their hard limits by assignment
name, not Incus instance name. `plan.physicalHosts.metal.guestBytes.web` counts
`web` once. Its children appear only in
`plan.nestedControllers.inner.guestBytes` and must fit inside that limit after
the inner reserve.

To trace that limit, inspect `plan.nestedControllers.inner`. Its `guest` is
`"web"`, `parentController` is the controller that owns `web`, and
`physicalHost` is `"metal"`. If the parent is also nested, follow its entry in
`plan.nestedControllers`. These are declared charges, not live usage or
placement decisions.

Service addresses are independent of the inventory family. `ab.stack.fabric.mk`
defaults to IPv4 when `addressBases.ipv4` is present and IPv6 otherwise. To
prefer IPv6 on a dual-stack network, set `preferredServiceFamily = "ipv6"` under
`defaults.fabric` in `ab.stack.config.family` or directly on
`ab.stack.fabric.mk`. The selected family must be enabled.

In a stack network, `segments.east = { subnetId = 3; roles = ["frontend"]; };`
moves the role to that concrete fabric in the declarations. Role selectors
follow the member, keeping its address ID. Omit `roles` to reserve a subnet
without moving any guests. Existing subnet grants and default DNS/TLS trust do
not extend to the new subnet. Use `segment = "east"` or an explicit list such as
`segments = ["app" "east"]` on a subnet selector for one endpoint group.

To project a router policy, select the attached fabrics by ID. For example,
`app` is on the default bridge and `east` is routed through it:

```nix
let
  incus = ab.stack.fabric.incus {inherit lib;};
  router = {
    inherit contract;
    defaultFabric = "app";
    routed.east = "app";
  };
  inputs = incus.projectManagedFabrics router;
in incus.mkManagedFabricPolicy inputs
```

Use `interfaces.<fabric> = "bridge-name"` for other local bridges. The
projection starts with quarantine policies and emits cross-fabric grants between
selected attachments for every enabled family.

For a review, use `plan = incus.planManagedFabrics router;`. `plan.inputs` is
the projection above. Each row in `plan.access` links an expanded `id` and its
`logicalEdge` to concrete `sourceFabric` and `destinationFabric` IDs. The
`status` is `projected` (see `forwardRules`), `same-fabric` (no crossing) or
`missing-attachment` (see `missingFabrics`).

To see which guests a grant covers, use
`incus.guestsForAccess { inherit contract; inherit (fleet) assignments; }` with
a fleet projected from that contract. Match rows to the router plan by `id`.
`sourceGuests` and `destinationGuests` list assignment names, including
reservations, even without an inventory entry. An empty list means no matching
projected guest, not that the grant blocks traffic.

To check which grants cover an admitted service call, use the registry built
from the same fabric contract:

```nix
ab.stack.fabric.access.forService {
  inherit contract serviceRegistry;
  client = "web";
  service = "search";
  portName = "http";
  protocol = "tcp";
}
```

A denied caller or mismatched placement fails evaluation. Otherwise, inspect
`source`, `destination` and the admitted `endpoint`. Each match in `grants`
names the `logicalEdge` and router plan `id`. An empty list means no declared
match for that direction, port and protocol. `missingGrant` is true only when
the caller crosses fabrics without a match.

To review the whole listener, use `ab.stack.fabric.access.forListener` with the
same arguments except `client`. Each admitted service has one trace under
`clients`, even when callers share an address. `missing` lists the names with
missing grants in sorted order.

To check that listener against one router, replace `contract` with `router`:

```nix
listener = {
  inherit router serviceRegistry;
  service = "search";
  portName = "http";
  protocol = "tcp";
};
callers = incus.planListenerAccess listener;
```

Read each caller's `status` and matching `grants`. For example, `web.status` can
be `missing-attachment` even with a grant: check `web.missingFabrics` for the
omitted fabric IDs. `missing-grant` takes precedence if both are missing.
`same-fabric` needs no router rule. `projected` means the router plan includes
the grant, not that traffic can pass.

To forward only that listener, **replace** the projected forwarding rules for
the same router rather than appending to them:

```nix
incus.mkManagedFabricPolicy (inputs // {
  forwardRules = incus.forwardRulesForListener listener;
})
```

Each rule connects the assigned caller and service addresses for one enabled
family, protocol and port, even if a grant covers a subnet. Identical rules
collapse; local calls need none. A missing grant or attachment for any admitted
crossing fails evaluation. Services sharing an address are indistinguishable to
the firewall.

To forward only the calls named in ingress, use the stack's normalized
declarations instead of selecting whole listeners:

```nix
ingressAccess = {
  inherit router;
  inherit (stack) serviceRegistry;
  calls = ab.stack.ingress.clientCalls stack.ingress.declarations;
};
coverage = incus.planCallAccess ingressAccess;
forwardRules = incus.forwardRulesForCalls ingressAccess;
```

Inspect `coverage` first. Each distinct `client`, `service`, `portName` and
`protocol` appears once in first-use order, with the private `port` and the same
status, grants and missing fabrics as the listener plan. You can see all missing
grants and attachments together. Rule generation still fails if any crossing is
incomplete.

HTTP proxies and routes use TCP. Stream proxies keep their declared protocol. An
`edgeAuthClient` adds its own TCP call to `oauth2-proxy.http`, including on
callback routes and static sites. No caller is inferred. Each call needs
registry admission; only the named crossings need grants and attachments.
Repeated aliases don't add duplicate rules.

To find which declarations need a call, pass `coverage` or the multi-router
`routes.plan` below to `ab.stack.ingress.explainCalls`:

```nix
review = ab.stack.ingress.explainCalls stack.ingress.declarations coverage;
```

Each row keeps its status and gains `ingressPaths`, a list of paths to matching
caller fields. For example, `["http" "routes" "inbox" "client"]` identifies an
application caller. `["http" "staticSites" "help" "routes" 0 "edgeAuthClient"]`
identifies sign-in on the first mount. Calls with no matching declaration get an
empty list.

To include PostgreSQL traffic, bind the allocation to a listener in the same
service registry and use this list for both planning and forwarding:

```nix
calls = ab.stack.ingress.clientCalls stack.ingress.declarations
  ++ allocation.clientCalls;
```

For several routers, pass one shared contract and name each router's attachments
separately:

```nix
routes = incus.routeCalls {
  inherit contract serviceRegistry calls;
  routers = {
    east = { defaultFabric = "app"; routed.east = "app"; };
    west = { defaultFabric = "app"; routed.west = "app"; };
  };
};
```

Each row in `routes.plan` lists the `routers` attaching both fabrics, even if
the call lacks a grant. A projected row names the selected `router`. By default,
no match gives `missing-attachment` and several give `ambiguous-router`.

If a second router also attaches `app` and `east`, set `via.app.east = "east";`
in `routeCalls` to choose the east router for calls from `app` to `east`. Use
concrete fabric IDs. The reverse direction is independent. If only other routers
attach both sides, the status is `unavailable-router`; AZ never substitutes
another router. A missing grant takes precedence. Same-fabric calls need no
router. AZ doesn't infer multi-hop paths.

Use `incus.mkManagedFabricPolicy routes.inputs.east` for the east router. Its
inputs keep the attachments and quarantine defaults but **replace** the full
grant list with forwarding rules for assigned calls only. Idle routers get no
forwarding rules. To inspect just the rules, read `routes.forwardRules.east`.

Use `routes.listenerInputs.<fabric>.<host>` on the destination host. For
example, on host `app` in fabric `east`:

```nix
networking.firewall.extraInputRules = routes.listenerInputs.east.app.extraInputRules;
```

The adjacent `services` list names the called services. Identical rules appear
once, even across services. Same-fabric calls contribute listener rules even
without a forwarding rule.

An unresolved crossing blocks router and listener rules for all hosts. You can
still inspect `routes.plan` and `routes.grantUsage`.

`routes.grantUsage` lists every expanded grant (`id`, `logicalEdge`) in contract
order. Each row shows matching `calls` with their private `port` and route
`status`, plus `unmatchedTcpPorts` and `unmatchedUdpPorts`. A call can match
several grants. Unmatched ports mean no supplied call requested them, not that
they see no live traffic.

Each custom `forwardRules` entry takes `from`, `to` and at least one nonempty
list of `tcpPorts` or `udpPorts`. Optional `source` and `destination` addresses
must belong to the same enabled family. Unknown fields invalidate the rule.
Inspect the policy assertions before use. The physical owner still supplies next
hops, activates the firewall and verifies reachability.

### Compare existing Terraform owners

On an existing Terraform target with a provider and explicit `state`, map
resource names from `resources` or `provides` to native addresses:

```nix
state = "cloudflare-platform";
stateAddresses.assets = [
  ''module.cloudflare_platform.cloudflare_r2_bucket.bucket["assets"]''
];
```

For the Cloudflare module layout, derive these lists from the existing
declarations instead of spelling out each resource address:

```nix
let
  state = ab.stack.deployment.cloudflareState {
    module = "cloudflare_apps";
    inherit workers;
  };
in {
  stateAddresses.worker = state.workers.site;
}
```

Call it separately for the storage root with its own module name and
`r2_buckets`. Custom domains, routes and bucket attachments keep their distinct
native keys. Neither binding values nor credentials are projected.

Inspect `config.deploymentStateOwners."platform/assets"` for the target,
provider, state and addresses. To look up a resource in the other direction, use
`config.deploymentStateResources.${state}.${address}` with the exact state label
and native address. For the bucket above this returns `"platform/assets"`. Look
up that key in `deploymentResourceConsumers` for the bucket's direct users, or
use `graph --impact --resource platform/assets` to inspect dependents of the
**whole target**.

A state label belongs to one target. Each native address may appear only once in
that state, but another state can reuse it. Conflicts name the targets for a
shared label or the resources for a repeated address.

These are declared addresses, not live lookups or partial-apply selectors.
Adding this metadata alone makes the graph inspection-only; it doesn't change
the root, workspace or inputs.

### Resolve a managed host address

A NixOS target names its own provider and requests one address from the machine
provider:

```nix
provider = "hosts";
bindings."connection.host" = {
  resource = "platform/worker";
  provider = "compute";
  kind = "host-address";
  operation = "resolve";
};
```

The Terraform owner must offer a string output, boolean readiness and a
`resolve` grant for that exact target. The fold keeps the NixOS configuration,
SSH user and port. It rejects a second address and extra runtime inputs. An
inspection-only bucket binding does not change the host connection. Selecting
the host only checks the cross-stack producer; it cannot apply it. See the
[machine fixture](lib/tests/deployment-bindings.nix).

### Bind a private service listener

A website and an indexer can share a private search listener. In the
`production` stack's deployment function, grant access to each NixOS target:

```nix
api.provider = "hosts";
api.provides.search = {
  kind = "service-endpoint";
  operations.connect = ab.stack.deployment.listenerGrants {
    inherit serviceRegistry;
    service = "search";
    portName = "http";
    grants."production/proxy" = {
      client = "web";
      identity = "website";
      policy = "query";
    };
    grants."production/jobs" = {
      client = "indexer";
      identity = "catalog";
      policy = "update";
    };
  };
};
proxy.provider = "hosts";
proxy.bindings.search = {
  resource = "search";
  kind = "service-endpoint";
  operation = "connect";
};
```

Each target binds separately, as shown for `proxy`. The registry checks each
`client` against `search.http` and replaces it with that caller's `endpoint`. It
doesn't infer the caller from the target, identity or policy. To supply an
endpoint directly, write the grant without `listenerGrants`.

For fabric-backed services, add
`requireFabricAccess = { inherit contract; protocol = "tcp"; };` inside
`listenerGrants` to require a directional fabric grant for each caller crossing
fabrics. Use `"udp"` for a UDP listener. Callers on the same fabric still need
registry admission. This checks declarations, not live routing; omit the option
for registry admission alone.

To also plan network access, pass the same grant map as `grants` to
`listenerAccess` instead. Set `protocol` to `"tcp"` or `"udp"` and optionally
pass `contract` to check fabric grants:

```nix
let
  search = ab.stack.deployment.listenerAccess {
    inherit serviceRegistry grants contract;
    service = "search";
    portName = "http";
    protocol = "tcp";
  };
in {
  connect = search.grants;
  sources = serviceRegistry.clientSourcesForCalls search.clientCalls;
  coverage = incus.planCallAccess {
    inherit serviceRegistry router;
    calls = search.clientCalls;
  };
}
```

Use `search.grants` for `operations.connect`. The calls cover **offered**
grants, not necessarily bound targets or live traffic. Each distinct client
appears once, without target IDs, identities or policies. Reading only the calls
still checks every client's admission.

Inspect `config.deploymentBindings."production/proxy".search.endpoint` for
`host` and `port`. An IPv6 host is a bare address, for example
`{ host = "fd42::20"; port = 8443; }`, not a URL or subnet. The inspection-only
graph adds `production/api` to the proxy's prerequisites, not its runtime inputs
or SSH connection. This neither opens a port nor grants a public route.

To use that endpoint for a website, pass the whole resolved binding and the
publisher's HTTP record to
[`websites.backendForBinding`](lib/services/websites/README.md#routing-and-access).
This keeps the publisher's access policy without another registry lookup.

The nginx composer can use the same binding for an HTTP proxy or route
(including HTTPS and edge-protected variants), or for a TCP or UDP proxy:

```nix
(ab.services.nginx.ingressComposerFor serviceRegistry).mkServiceProxy {
  serviceName = "search";
  hostGroup = "search";
  binding = config.deploymentBindings."production/proxy".search;
}
```

The binding sets the upstream host and port, not the listening port, public
name, TLS settings or edge authentication. Omit `client`, `upstreamPortName` and
explicit upstreams, including overrides in `extra` or `timeout`. A public
`route` grant cannot substitute for `connect`.

For a registry lookup instead, pass `{ client, service, portName }` to
`serviceRegistry.upstreamForClient args` for `host:port` or
`serviceRegistry.urlPrivateForClient "http" args` for a URL. Both check the
named listener, use `host.containers.internal` for a co-located Podman caller
and bracket IPv6 addresses. The clientless `urlPrivateFor` doesn't check caller
access.

Use `serviceRegistry.clientSourceCidrForService args` for that caller's source
on the listener: the caller's host address (`/32` or `/128`) or its co-located
Podman subnet. Sharing a source with an admitted caller doesn't grant access.

`serviceRegistry.allowedClientCidrsFor "search" "http"` groups all admitted
sources into deduplicated `ipv4` and `ipv6` lists in policy order.
`allowedClientIpv4CidrsFor` rejects any IPv6 source rather than silently
dropping it.

For listener firewall inputs limited to named calls, reuse the router's call
list with the same registry:

```nix
sources = stack.serviceRegistry.clientSourcesForCalls calls;
search = sources.search.http.tcp;
```

Each `service.portName.protocol` entry contains the private `port` and unique
`ipv4` and `ipv6` source CIDRs in first-use order. Only requested listeners and
protocols appear. Every caller must be admitted, even when two callers share a
source. These lookups don't install rules or verify reachability.

To render nftables rules for just one service on its listening host:

```nix
networking.firewall.extraInputRules = incus.listenerInputRulesForCalls {
  inherit (stack) serviceRegistry;
  inherit calls;
  service = "mail";
};
```

This returns one `accept` line per distinct source CIDR, protocol and private
port, or an empty string for a known service with no calls. These rules are
additive: they don't restrict other allows or check router grants. They match
any local address on that port and can't distinguish callers sharing a source,
including a Podman subnet.

In `ingress.declarations`, set `client = "proxy";` on a service-backed HTTP
proxy, route or TCP/UDP proxy to check admission to its named `port`. HTTP
defaults to `"http"`. Don't combine `client` with an `edge-auth` target or an
`upstream.role` override.

Compose the normalized declarations once, then render the protocols separately:

```nix
let
  nginx = ab.services.nginx;
  ingress = nginx.ingressFromDeclarations stack.serviceRegistry
    stack.ingress.declarations;
in {
  http = nginx.renderer.http {inherit ingress;};
  stream = nginx.renderer.stream ingress;
  composeOverride = nginx.staticSiteComposeOverride ingress.http.staticSites;
}
```

Use the same model with `nginx.renderer.tls` or split it first with
`ab.stack.ingress.splitByServerNames`. Streams stay in `rest`. HTTP proxies and
routes share a namespace; stream proxies have their own. Use names that stay
distinct ignoring case and treating `-` as `_`.

The combined helper accepts the basic HTTP profiles below, fixed protected
aliases, redirects, static sites and TCP/UDP listeners. It rejects explicit
callback routes and unsupported overrides. Use the individual adapters below
when supplying custom HTTP routes yourself.

For a browser redirect, name a source domain group and a service with a public
domain:

```nix
ingress.declarations.http.redirects.legacy = {
  domain = "legacy";
  status = 308;
  to = { service = "mail"; path = "/inbox/"; };
};
```

Pass the normalized redirects to the package-bound nginx library:

```nix
let
  nginx = ab.services.nginx;
  redirectVhosts = nginx.redirectVhostsFromDeclarations stack.serviceRegistry
    stack.ingress.declarations.http.redirects;
in nginx.renderServers {inherit redirectVhosts;}
```

Every source hostname redirects to the service's public HTTPS name. The literal
path replaces the request path; nginx keeps the incoming query. Don't include
variables, a query or a fragment in `to.path`. Redirects don't open a private
connection or add a caller to `ingress.clientCalls`.

Give a static site exactly one source: a package output (`root`), one inline
`file` or a list of `files`. Inline paths are relative to the site root.
**Contents enter the Nix store even when sign-in is required. Never include
secrets.**

```nix
ingress.declarations.http.staticSites.help = {
  hostNames = ["help.example.test"];
  file = { path = "index.html"; content = "Mail help"; };
  routes = [{ domain = "mail"; path = "/help"; }];
};
```

For an existing bundle, replace `file` with `root = pkgs.mySite;`. nginx mounts
the selected output directly, without copying it. Supply a self-contained public
directory, not a host path or a tree that links to other store paths.

Use `domain` to serve the site on a registry domain group, `hostNames` for
literal names, or both. The route also serves these files under `/help/` on
every hostname in the `mail` group. To serve **only** those paths, omit `domain`
and `hostNames` on the site and keep `routes`. The files won't take over `/` on
the mail host.

By default nginx serves `index.html` and returns 404 for missing documents. For
a single-page app, set `singlePageApp = true;` on the site. If the bundle uses a
different entry file, set `index = "start.html";` and include that file at its
root. A visit to `/help/inbox` then falls back to `/help/start.html`. Missing
assets still return 404. Root fallback skips reserved paths such as `/api` and
`/oauth2`.

The site adds no access policy by default. To require sign-in on the root and
every mount, set `edgeAuthClient = "edge";` on `help`. To protect only `/help/`
on the mail hosts, put it on that route **instead**:

```nix
routes = [{ domain = "mail"; path = "/help"; edgeAuthClient = "edge"; }];
```

**A protected URL doesn't protect files served through public aliases.** In this
example the same files remain public at `help.example.test`. Use site-wide
sign-in to cover every URL. Don't combine site and route callers or repeat a
host and path when using route sign-in.

The registry must admit `edge` to `oauth2-proxy.http`. Each host keeps its own
HTTPS callback. The site adds only the authentication call to
`ingress.clientCalls`, not a backend service.

For static sites alone, pass
`nginx.staticSitesFromDeclarations stack.serviceRegistry stack.ingress.declarations.http.staticSites`
to both `nginx.renderStaticServers {}` and `nginx.staticSiteComposeOverride`.

To render mail separately, select the mail hosts with
`ab.stack.ingress.splitByServerNames` or `nginx.splitByServerNames` before
rendering. Only the `/help/` mount goes to `matched`. The help root stays in
`rest`. Both use the same directory. Each mount keeps its sign-in policy. A
site's root hostnames always move together.

For TCP and UDP, pass the normalized declarations to the package-bound nginx
library:

```nix
let
  nginx = ab.services.nginx;
  proxies = nginx.streamProxiesFromDeclarations stack.serviceRegistry
    stack.ingress.declarations.stream.proxies;
in nginx.renderStreamProxies proxies
```

You can also use `proxies` as the ingress model's `stream.proxies`. TCP normally
uses the domain group's names for SNI routing. UDP routes by port alone: use a
distinct port for each UDP upstream.

For a server-first protocol such as SMTP, dedicate a TCP port and set
`portOnly = true;` **instead of** a domain. This skips TLS preread:

```nix
ingress.declarations.stream.proxies.submission = {
  service = "mail";
  client = "proxy";
  port = "smtp";
  listenPort = 587;
  portOnly = true;
};
```

`listenPort` (1–65535) defaults to the named service port. Here nginx listens
and maps TCP port 587 even if the upstream uses 10026. Registry admission and
Incus forwarding still use the private port.

On a shared TCP port, one port-only entry can take unmatched or absent SNI. The
listener still waits for client data, so don't use it for server-first
protocols. Without that entry the first named proxy remains the fallback.
Multiple port-only entries on one listener are an error.

For TCP, set `timeout = "submission";` on the proxy to select a registry profile
such as:

```nix
limits.tcpTimeouts.submission = { connect = "5s"; server = "2m"; };
```

`connect` limits connection setup; `server` limits idle time between reads or
writes. All proxies on the same TCP port, including the fallback, must resolve
to the same two values. Omit `timeout` to use `tcpTimeouts.default` if defined,
otherwise nginx's defaults. UDP doesn't accept TCP profiles.

For HTTP proxies and routes with `policy.auth = "edge";`, set `edgeAuthClient`
to check a separate caller against `oauth2-proxy.http`. Use the same field on
the callback route (`target = "edge-auth";`). The renderer passes this name to
`composer.withEdgeAuthClient`, not to the application's `client`. Omit it to
keep the local OAuth2 proxy.

To serve a declared HTTP service, use a proxy for the host group, a route for
one path, or both. For example, with a mail proxy and an inbox at `/inbox`:

```nix
let
  nginx = ab.services.nginx;
  composer = nginx.ingressComposerFor stack.serviceRegistry;
  inherit (stack.ingress.declarations.http) proxies routes;
in nginx.renderServers {
  proxyVhosts.mail = composer.mkDeclaredServiceProxy proxies.mail;
  nginxRoutes.inbox = composer.mkDeclaredServiceRoute routes.inbox;
}
```

The proxy serves every host in its domain group. Set `accessLog` or `errorLog`
to `false` on the proxy to disable that log. To redirect only `/` to a path on
the same host, set `rootRedirect = { path = "/inbox/"; status = 308; };`. To
name the destination host, use `to` instead of `path`:

```nix
rootRedirect = {
  status = 308;
  to = { scheme = "https"; domain = "legacy"; path = "/"; };
};
```

The destination group must name one host. A redirect to `/` must leave all hosts
served by the proxy. Both forms keep the query string and leave other paths
alone.

Use a domain group with one host and a literal non-root path. By default,
`/inbox` also serves `/inbox/…` without stripping the prefix. To serve only
`/status`, set `path = "/status";` and
`match = { kind = "exact"; pattern = "/status"; };`. The pattern must equal the
path, including any trailing slash. Requests for `/status/` and its descendants
still go to the host proxy unless another route handles them.

For a prefix route, set `upstreamPath = "/v2";` to send `/inbox/42?q=a` to
`/v2/42?q=a`, or `upstreamPath = "/";` to send it to `/42?q=a`. In either case
nginx redirects bare `/inbox` to `/inbox/` with a 307 and keeps the query. Use a
literal absolute path without variables, empty segments, `.` or `..`. A trailing
slash is optional. Omit the field to preserve the public path.

**Routes don't inherit the proxy's sign-in requirement.** Each declaration uses
its own listener and policy, including rate limits. Set `policy.csp` or
`policy.referrer` to `"upstream"` to let the application supply that header.
With edge auth, `policy.authCache = "no-cache";` requests revalidation. nginx
already serves `/oauth2/`; don't add a callback route. Use the lower-level
composer for regex matches, other upstream overrides or logout chains.

Proxies and routes use HTTP to the service by default. For verified HTTPS, use a
domain group with one DNS hostname and set this on the proxy or route:

```nix
upstream = { protocol = "https"; host = "domain"; tlsName = "domain"; };
```

nginx connects to the selected private listener, sends the hostname as Host and
SNI, and verifies the certificate for that name against the system CA bundle.
Select the TLS listener with `port`; the protocol doesn't change the port or the
OAuth2 connection.

To rewrite redirects **returned by the service**, set `upstreamRedirects` on the
proxy or route. For example, move links from a legacy origin to the mail host
without losing the path or query:

```nix
upstreamRedirects = [{
  source = { kind = "url"; scheme = "http"; domain = "legacy"; };
  to = { scheme = "https"; domain = "mail"; path = "/"; };
  preservePath = true;
}];
```

The first matching rule wins. Each domain group must name one host. Use
`source = { kind = "path"; };` for root-relative redirects like `/login`. Omit
`preservePath` to replace the entire destination with the literal URL in `to`.
Preserving the path requires `to.path = "/";`. Raw `from` patterns aren't
supported here.

To stream uploads on a proxy or route, set `requestBody.buffering = "stream";`.
Set `response.buffering = "stream";` independently for streamed responses. Omit
either to keep nginx's default in that direction. Set
`responseHeaderBufferSize = "8k";` for larger upstream headers, even when
streaming the response body.

Set `timeout = "inbox";` to use a registry profile such as
`limits.timeouts.inbox = { read = "90s"; send = "10s"; };`. A single duration
such as `"30s"` sets both timeouts. These limit the gap between successive reads
or writes, not the total request time.

Set `requestBody.maxSize = "upload";` to use a named limit, for example
`limits.httpReqBodyLimits.upload = "16m";` in the registry. nginx checks the
upload size on the OAuth2 subrequest even though it sends no body. That check
defaults to the same limit. If paths sharing a callback allow different upload
sizes, set `policy.authBodyLimit` to the same profile on each, large enough for
the largest upload. Each path still enforces its own limit.

For edge-authenticated aliases on one placement, use relative labels:

```nix
ingress.protectedServices.live.search = {
  hostNames = ["search" "find"];
  client = "proxy";
  edgeAuthClient = "edge";
  port = "web";
  upstreamProtocol = "https";
};
```

Both aliases use the `web` listener and edge authentication. The declaration
uses each alias's domain for the upstream Host header and, with HTTPS, the TLS
name. `upstreamProtocol` selects `http` (default) or `https`; it doesn't change
the port or configure TLS trust. The listener defaults to `"http"`
independently.

The list form `["search" "find"]` uses both defaults without named clients.
Neither form accepts policy, address or hostname overrides.

To render these aliases with the package-bound nginx library:

```nix
let
  nginx = ab.services.nginx;
  composer = nginx.ingressComposerFor stack.serviceRegistry;
  aliases = stack.ingress.declarations.http.proxies;
in nginx.renderProxyServers {
  search = composer.mkProtectedAliasProxy {alias = aliases.search;};
  find = composer.mkProtectedAliasProxy {alias = aliases.find;};
}
```

Use this helper only for the fixed `protectedServices` policy. Each vhost keeps
its own HTTPS sign-in origin and the application's CSP. The composer resolves
the OAuth2 caller independently of the application. For HTTPS upstreams it
verifies the alias name against the system CA bundle. Pass
`upstreamCaCertificate` alongside `alias` for an absolute private CA bundle
path.

To use an inference service from a particular client, resolve its private
listeners through the same registry:

```nix
ab.services.ai.projection.mkServiceApis {
  registry = serviceRegistry;
  client = "search";
  services.ollama = "inference";
  services.gpu = {
    service = "inference";
    portName = "gpu";
    scheme = "https";
    instance = "chat-gpu";
    device = "rocm";
    modelIds = ["chat"];
  };
}
```

`ollama` uses the `http` listener over HTTP. The `gpu` alias uses a separate
listener over HTTPS. Each alias resolves its own `port`, `baseUrl` and
`openAiBaseUrl` (with `/v1`). The optional `scheme` is `http` (default) or
`https`. It sets the URL, not the listener's TLS configuration or client trust.
Access to `http` doesn't grant access to `gpu`.

If the caller already binds the private listener, use the resolved `connect`
binding instead of naming a client, service and port:

```nix
ab.services.ai.projection.mkServiceApis {
  services.gpu = {
    binding = config.deploymentBindings."production/search".inference;
    scheme = "https";
    modelIds = ["chat"];
  };
}
```

Only registry-backed aliases need `registry`. A public route grant doesn't
qualify. The binding supplies the host and port, not model access or TLS trust.

With `mkProjection`, use
`projection.mkApiForClient { registry = serviceRegistry; client = "search"; }`
for its configured `apiServices`. A denied client fails instead of falling back
to the service address. Omit `client` or keep `projection.mkApi serviceRegistry`
for the original address lookup. Both forms bracket IPv6 in URLs. Pass bare
addresses to the registry: `upstreamFor` and `upstreamForService` add brackets
when joining an IPv6 address to a port.

Pass the result directly to `ab.services.ai.projection.mkConsumers`, for example
`mkConsumers { ollamaEndpoints = [apis.ollama apis.gpu]; }`. An explicit `url`
takes precedence over the service's `baseUrl`. Consumers keep the native URL
unchanged: `https://host/prefix/` yields `https://host/prefix/v1` for OpenAI.
Only host/port entries without a URL use `defaultHost` when the host is omitted.

An alias can declare a `device` class and `modelIds` (unique, nonempty client
model IDs) independently. Here `consumers.ollama.byDevice.rocm` and
`consumers.ollama.byModel.chat` each list only the GPU URL. `openaiByDevice` and
`openaiByModel` give the corresponding `/v1` URLs. Groups preserve endpoint
order. Unlabelled listeners stay in the full list. These labels don't select
hardware, deploy models or grant access.

For catalog-based role selection, pass only listeners with an explicit
`instance` to `resolveInference`. For example, set
`localEndpoints.ollama = (mkConsumers { ollamaEndpoints = [apis.gpu]; }).ollama.endpoints;`
and refer to that listener with `endpoint = "chat-gpu";` on the provider.
Instance names must be unique across backends. The catalog's Ollama tag must
match a declared model ID exactly (here `chat`). The alias and device class
don't supply an instance name.

### Route a host-backed website

In the owning stack, use the
[website resolver](lib/services/websites/README.md#routing-and-access) and one
public domain. These fields extend a NixOS proxy and Terraform edge and DNS
targets in `production`. The edge exports a string `hostname` and a boolean
readiness output.

```nix
let
  inherit (ab.stack.deployment) websiteOrigin httpsGateway publicCname;
  domain = publicDomains.docs;
  gateway = httpsGateway {
    inherit domain;
    origin = "manual";
    provider = "hosts";
    output = "hostname";
    requiredGrant = { identity = "edge"; policy = "tls"; };
    grants."production/dns" = { identity = "dns"; policy = "public"; };
  };
in {
  proxy.provider = "hosts";
  proxy.provides.manual = websiteOrigin {
    inherit domain;
    origin = websites.publishedSites.manual;
    grants."production/edge" = { identity = "edge"; policy = "tls"; };
  };
  edge.provider = "gateway";
  edge.bindings.manual = gateway.route;
  edge.provides.docs = gateway.hostname;
  dns.bindings.docs = publicCname {
    inherit domain;
    edge = "docs";
    provider = "gateway";
    requiredGrant = { identity = "dns"; policy = "public"; };
  };
}
```

On `httpsGateway` or `httpsRoute`, `requiredGrant` checks the proxy's `route`
grant to the edge. On `publicCname`, it checks the edge's `publish` grant to
DNS. Omit either requirement independently.

The proxy grants only `route`, not application access. To require a protected
site, set `requiredPolicy = "staff";` on `httpsGateway` or `httpsRoute`. The
fold compares the name with `websites.publishedSites.manual.policy`. Neither a
protected mount on a public site nor the grant's `policy = "tls"` satisfies it.

For a public root, set `requirePublicRoot = true;` instead. The owner must
publish a site with `policy = null;`. A bare URL or an omitted policy doesn't
qualify. Individual mounts can still require authentication.

To check a specific mount with or without a whole-site requirement, set
`requiredRoutes."/search" = { match = "exact"; policy = "staff"; };` on the same
gateway or route. The published mount must have that exact key, match mode
(`exact` or `prefix`) and effective policy, including inheritance. A parent
prefix doesn't count. To require a public health check, use
`requiredRoutes."/health" = { match = "exact"; policy = null; };`. Omitting
`policy` is invalid. A URL string still works as `websiteOrigin.origin` when no
site or mount policy is required.

Inspect `config.deploymentBindings."production/edge".manual` for the whole-site
`sitePolicy` (a name for protected, null for public, absent if undeclared) and
the route grant's separate `policy`. If the origin publishes mounts,
`siteRoutes` lists every path with its `match` and effective `policy`, not just
those in `requiredRoutes`. A null mount policy means public. On a protected site
every published mount must match the whole-site policy, even when the gateway
doesn't name it. Public sites can still protect individual mounts. A URL alone
supplies no mount information. These declarations don't verify live
authentication.

The edge separately grants `publish` for that hostname in the declared zone. The
fold rejects a missing or remapped claim. For independent aliases, use
`httpsRoute` and a separate `public-hostname` offer instead.

For a **NixOS edge** in front of the NixOS proxy, omit `output` from
`httpsGateway`. Keep the same bindings and grants. The edge requires the proxy
and DNS requires the edge. Neither dependency adds a runtime input or changes
the host connection. A Terraform edge still needs its string output and
readiness check.

To inspect the proxy's private listener, set this optional field on the
`websiteOrigin` grant inside `deployment = {serviceRegistry, ...}: ...`:

```nix
grants."production/edge".endpoint = serviceRegistry.clientEndpointForService {
  client = "edge";
  service = "manual";
  portName = "https";
};
```

For multiple NixOS edges, use `listenerGrants` above as the value of `grants`.
To reject a route without a listener, set `requireEndpoint = true;` on the NixOS
edge's `httpsGateway` or `httpsRoute`. Only an endpoint on this edge's route
grant counts. Inspect
`config.deploymentBindings."production/edge".manual.endpoint` for the private
host and port. Keep the public hostname for HTTPS.

To build the NixOS gateway proxy with the package-bound library:

```nix
composer = ab.services.nginx.ingressComposerFor serviceRegistry;
gatewayArgs = {
  route = config.deploymentBindings."production/edge".manual;
  client = "edge";
  serviceName = "manual";
};
proxy = composer.mkHttpsGatewayProxy gatewayArgs;
```

The route's whole-host claim sets the only server name, HTTP Host and TLS SNI.
The registry must independently admit `edge` to `manual.https` and return the
route's private host and port. Set `portName` to select another named HTTPS
listener. The proxy uses `/etc/ssl/certs/ca-certificates.crt` for upstream
verification; set `upstreamCaCertificate` to an absolute CA bundle path for
private trust. The origin still owns user authentication.

With `client`, HTTP proxies and routes (including HTTPS and edge-protected
variants), `mkTcpServiceProxy` and `mkUdpServiceProxy` check `allowedServices`
on `upstreamPortName` (default: `portName`). A co-located Podman client uses
`host.containers.internal`. Listener ports, SNI and public names don't change.

Choose the OAuth2 proxy independently of the application upstream:

- `composer.withEdgeAuthClient "edge"` checks the registry caller against
  `oauth2-proxy.http`.
- `composer.withEdgeAuthBinding config.deploymentBindings."production/proxy".auth`
  uses the resolved private `connect` binding for the OAuth2 listener instead.
- With neither, edge auth uses `host.containers.internal`.

For edge authentication, replace the plain proxy above with:

```nix
edge = composer.withEdgeAuthBinding config.deploymentBindings."production/edge".auth;
gateway = edge.mkEdgeProtectedHttpsGateway gatewayArgs;
```

Use `gateway.proxy` as the vhost and `gateway.callback` as the OAuth2 redirect
URI (`https://<claimed-host>/oauth2/callback`). The vhost already forwards
`/oauth2/` to the auth listener. Don't add a second route for it. The gateway
still verifies the origin's certificate. User authorization stays with the
application.

If a separate host needs `mkOauth2ProxyRoute`, use the same composer as for
`mkEdgeProtectedProxy` or `mkEdgeProtectedRoute`. Don't override `authRequest`
or the callback's `upstreams`.

For logout, set `client` or `binding` on `mkLogoutChainRoute` or on individual
hops in `mkLogoutChainRoutes`. Each hop uses its own service listener. The
browser still follows the next hop's public URL or the final redirect.

Don't combine `client` with a stream `upstream` or an `upstreams` list, even in
`extra` or `timeout`. Omit both `client` and `binding` to keep the original
service address or an explicit upstream.

A public CNAME must be below its zone. Two zones cannot claim the same alias,
even if one is a child of the other. These checks are inspection-only; they do
not verify live delegation or record ownership.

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
- For Bash re-execution, the consumer’s `pkgs/tools/nixbot/nixbot.sh` must
  dispatch the selected worktree's own locked `#nixbot` app. Preserve the
  directory, arguments, overlay selection and exit status. Never pick an ambient
  launcher.
- The creator waits and removes only its own checkout. A child borrows that
  worktree and allocates its own runtime and diagnostics. Never pass a user
  checkout or user state through internal handoff variables. Failed Git removal
  preserves the checkout; explicit `clean` is a separate operation.

</details>

<details>
<summary>Build and test on x86-64 Linux</summary>

### Develop on x86_64-linux

Run both the native workspace and flake checks. The
[CLI](pkgs/az-cli/default.nix) and [agent](pkgs/az-agent/default.nix) reserve
tests of trusted ancestors, ownership, ACLs and devices for a normal Linux host.
Agent relocation tests need trusted `/` and `/tmp` ownership to reach the lock
and rename checks. In a sandbox that remaps root, the packaged worker must
refuse the native adapter.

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
Bash launcher, AZ source and support paths. Keep an
[offline recovery bundle](#retain-a-runtime-for-recovery) separately if needed.

<details>
<summary>Download the CLI or signed Nix cache</summary>

Use a reviewed [downloader](lib/distribution.py) and Python 3.11+. Public
downloads require neither `gh` nor a token. Get the **full revision** and
**index SHA-256** from independent trusted policy, not the download itself.
Releases are tagged `az-<full Git revision>`. Use a fresh private directory
under a trusted parent for each download.

```bash
python3 lib/distribution.py fetch standalone "$rev" --index-sha256 "$digest" --output "$fresh"
# Or, for a Nix bootstrap (omit --reuse on the first download):
python3 lib/distribution.py fetch nix "$rev" --index-sha256 "$digest" \
  --output "$fresh" --reuse "$previous"
```

Run without credentials. Decompress the standalone `az-x86_64-linux-gnu.gz` to a
fresh executable named `az`. For Nix, expose `$fresh/cache` read-only as a
`file://` substituter alongside the approved public cache. Require signatures
and provision the approved AZ key separately. `--reuse` rechecks compressed
objects by digest across releases. Never share private caches with untrusted
jobs.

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
`Nix-Public-Key: <verifier>`. The publisher requires the same tag object in the
**private** consumer repository and uploads only the two verified copies. It
never creates or moves tags. Qualify a fresh read-only download independently
before relying on it. Keep current, previous and any still-supported recovery
routes.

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
change against the first store with no public cache. It must reuse unchanged AZ
cache objects. Neither export proves a clean Git release.

### Prepare and qualify a release

Keep signing keys and publication credentials **outside Actions**. The
[manual workflow](.github/workflows/qualify-release.yml) runs only on public
`abird-ai/az` from `main`. Its read-only token checks release metadata;
downloads and execution run without it. Signing, tag approval, publication and
consumer trust are separate decisions.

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

3. Only after approval, use a signed annotated tag `az-$rev` on public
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
   This doesn't qualify any consumer's lock or grant deployment authority.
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

We'd love your ideas, architectural challenges, research, and focused
improvements to az. See [CONTRIBUTING.md](CONTRIBUTING.md) for the best ways to
take part.

## AI disclosure

**Human-centric design. AI-centric implementation.** az is built with extensive
AI assistance for research, code, tests, and documentation. We believe the best
software comes from human-led design and AI-assisted implementation: humans own
the architecture, priorities, and acceptance criteria, while AI helps implement,
test, and iterate. We don't hand direction to autonomous models or claim every
generated line is manually reviewed — correctness rests on explicit designs,
reproducible tests, and continuous validation.

## License

[MIT](LICENSE) © 2026 Prasanna Loganathar and az contributors. Third-party
libraries and assets retain their respective licenses. See
[source attribution](NOTICE.md).
