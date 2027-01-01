{
  ab,
  inputs,
  pkgs,
}: let
  sources = import ./isolated-sources.nix;
  system = pkgs.stdenv.hostPlatform.system;
  coreSource = sources.component "core";
  repoSource = sources.component "repo";
  fixtureSource = sources.fixture "external-repo";

  fixture = import fixtureSource {
    abCoreSource = coreSource;
    abRepoSource = repoSource;
    nixpkgsPath = pkgs.path;
    inherit system;
  };

  # A package-only consumer supplies no host inputs, task scripts or fleet.
  repository = import (sources.fixture "repository");
  selected = (ab.withRepository repository).withExtensions [
    {
      services.localProbe = {
        pkgs,
        lib,
        support,
      }: {
        module.options.probe = lib.mkOption {
          type = lib.types.str;
          default = pkgs.stdenv.hostPlatform.system;
        };
        host = support.parseUpstreamHost "127.0.0.1:80";
      };
    }
  ];
  consumerArgs = {
    inputs = {inherit (inputs) nixpkgs flake-utils;};
    systems = [system];
    repository = {inherit (repository) root manifest;};
    checks = {
      host,
      lib,
      pkgs,
      ...
    }: let
      probe = host.ab.services.localProbe;
      evaluated = lib.evalModules {modules = [probe.module];};
    in {
      local = assert evaluated.config.probe == system;
      assert probe.host == "127.0.0.1";
        pkgs.hello;
    };
  };
  consumer = selected.mkFlake consumerArgs;
  published = consumer.packages.${system};

  # A placement and a canonical stack share one deployment owner.
  deployment = {
    roots = ["api"];
    targets.api = {
      type = "terraform";
      directory = "infra/api";
    };
  };
  repositoryConfig = deployment:
    import (sources.fixture "repository" + "/fleet.nix") {
      ab = selected;
      deployment = deployment;
    };
  config = repositoryConfig deployment;
  withFleet = attrs:
    selected.mkFlake (consumerArgs
      // {
        fleet =
          {
            config = config;
            inventory = throw "graph evaluated host inventory";
            hosts = throw "graph evaluated NixOS systems";
          }
          // attrs;
      });
  projected = withFleet {inherit (config) deployment;};
  releases = selected.mkFlake (consumerArgs
    // {
      inputs =
        consumerArgs.inputs
        // {
          home-manager = "stable";
          home-manager-next = "candidate";
        };
      overlays = {inputs, ...}: [(_final: _prev: {release = inputs.home-manager;})];
      fleet = {
        inherit config;
        inputSets.next.homeManager = "home-manager-next";
        hosts = {inputSets, ...}: inputSets;
        images = {inputSets, ...}: {inherit (inputSets.next) homeManager;};
      };
    });
  release = set: (pkgs.lib.composeManyExtensions set.overlays {} {}).release;
  # The consumer still opts in. Reassembling only schemaVersion and stacks
  # must not accidentally turn its annotated graph into an executable one.
  annotated = repositoryConfig (pkgs.lib.recursiveUpdate deployment {
    targets.api = {
      provider = "fixture";
      state = "api";
      resources = ["service"];
      stateAddresses.service = ["module.api.example_service.main"];
    };
  });
  rich = withFleet {
    config = annotated;
    inherit (annotated) deployment;
  };
  stripped = withFleet {
    config = annotated;
    deployment = builtins.removeAttrs annotated.deployment ["inspectionOnly"];
  };

  packageSet = fixture.packages.packages;
  base = packageSet.base;
  alias = packageSet.base-alias;
  dependent = packageSet.dependent;
  packageOpsManifest = fixture.tasks.packageOps.manifest.packages;
  repoCheck = fixture.checks.external-repository;

  # No consumer query or per-service owner declarations.
  machine = holds: {
    _module.specialArgs = {
      stack.name = "fleet";
      inputs.self.outPath = "/consumer";
      inputs.az = {
        outPath = "/framework";
        rev = "abc";
      };
    };
    options.services.podman-compose.definitionsWithLocations = [
      {
        file = "/consumer/host.nix";
        value.apps.instances.local = {};
      }
    ];
    config.networking.hostName = "edge";
    config.services.podman-compose.apps.instances = {
      direct.source = /framework/web/compose.yaml;
      rendered = {
        source = "template";
        renderedSource.services.web.image = "example/web:1";
        imageUpdateManifest = /framework/proxy/compose.yaml;
        imageUpdateHolds = holds;
      };
      local.source.services.web.image = "example/web:1";
    };
  };
  inventory = import fixture.tasks.update.imageQuery {
    primary = machine {web = "review";};
    replica = machine {};
  };
  apps = inventory.primary.podmanSources.apps;
in
  assert !(consumer ? nixosConfigurations || consumer ? formatter || consumer ? nixbot || consumer ? az);
  assert !((withFleet {}).az ? fleet);
  assert projected.az ? serviceBindingsFor && projected.nixbot ? plans;
  assert release releases.nixosConfigurations.default == "stable";
  assert release releases.nixosConfigurations.next == "candidate";
  assert releases.nixosConfigurations.next.nixpkgs.outPath == inputs.nixpkgs.outPath;
  assert releases.nixosImages.homeManager == "candidate";
  assert !(config.scopeStacks.production-live ? deployment);
  assert !((withFleet {config = annotated;}).az ? fleet);
  assert rich.az.fleet.inspectionOnly && rich.az.fleet == annotated.deployment;
  assert !(builtins.tryEval stripped.az.fleet).success;
  assert projected.az.fleet
  == {
    schemaVersion = 1;
    stacks.production = deployment;
  };
  assert (selected.forPkgs {pkgs = pkgs;}).repo.root == repository.root;
  assert consumer.checks.${system}.local.drvPath == pkgs.hello.drvPath;
  assert published.fixture-dependent.fixture.drvPath == published.fixture-alias.drvPath;
  assert !published.fixture.repoVisible;
  assert fixture.core.name == "ab-core";
  assert fixture.repoComponent.name == "ab-repo";
  assert fixture.repoComponent.dependencies
  == {
    required = ["core"];
    optional = [];
  };
  assert builtins.attrNames fixture.repoComponent.projections == ["fold" "services" "specifications"];
  assert builtins.attrNames (fixture.repoComponent.projections.services {
    serviceStack = {
      isServiceRegistry = registry:
        builtins.isAttrs registry
        && builtins.isAttrs (registry.roles or null)
        && builtins.isAttrs (registry.services or null);
      isServiceStack = stack:
        builtins.isAttrs stack
        && builtins.isAttrs (stack.serviceRegistry or null);
      applyServiceRoleOverrides = stack: roleOverrides:
        if roleOverrides == {}
        then stack
        else stack // stack.withServiceRoles roleOverrides;
    };
  })
  == ["adapters" "admission" "layout" "moves" "placements"];
  assert builtins.functionArgs fixture.repoComponent.config
  == {
    defaultScope = true;
    families = false;
    modules = true;
    nix = true;
    projectionDomainExtensions = true;
    projectionRuntimeAdapters = true;
    shared = false;
  };
  assert fixture.ab ? repo;
  assert !(fixture.ab ? runtime);
  assert !(fixture.ab ? services);
  assert !(fixture.pkgs ? az-agent) && !(fixture.pkgs ? az-cli);
  assert builtins.attrNames fixture.packages.canonicalPackages == ["base" "dependent"];
  assert builtins.attrNames fixture.packages.packageAliases == ["base-alias"];
  assert builtins.attrNames packageSet == ["base" "base-alias" "dependent"];
  assert base.drvPath == alias.drvPath;
  assert base.repoVisible == false;
  assert dependent.base.drvPath == base.drvPath;
  assert fixture.packages.rootApps.base.drvPath == base.drvPath;
  assert builtins.map (entry: entry.name) packageOpsManifest == ["base" "base-alias"];
  assert builtins.all (entry: entry.path == "base") packageOpsManifest;
  assert builtins.length fixture.tasks.packageOps.runtimeInputs == 1;
  assert (builtins.head fixture.tasks.packageOps.runtimeInputs).drvPath == fixture.pkgs.hello.drvPath;
  assert !((selected.forPkgs {pkgs = pkgs;}).repo.tasks ? update);
  assert builtins.attrNames fixture.tasks.apps == ["fmt" "lint" "update"];
  assert builtins.attrNames fixture.tasks.packages == ["fmt" "lint" "update"];
  assert inventory.primary.hostName == "primary" && inventory.replica.hostName == "replica";
  assert inventory.primary.stackName == "fleet" && inventory.primary.repoSource == "/consumer";
  assert inventory.primary.imageInputs.az
  == {
    root = "/framework";
    rev = "abc";
  };
  assert apps.direct.sourcePath == "/framework/web/compose.yaml";
  assert apps.rendered.sourcePath == "/framework/proxy/compose.yaml";
  assert apps.rendered.source.services.web.image == apps.local.source.services.web.image;
  assert apps.rendered.imageUpdateHolds.web == "review";
  assert inventory.replica.podmanSources.apps.rendered.imageUpdateHolds == {};
  assert apps.local.sourcePath == null;
  assert inventory.primary.definitions
  == [
    {
      file = "/consumer/host.nix";
      instances.apps = ["local"];
    }
  ];
  assert repoCheck.name == "ab-external-repository-check";
    pkgs.runCommand "abird-external-repo-fixture" {
      nativeBuildInputs = [pkgs.ripgrep];
    } ''
      set -euo pipefail

      test -x ${base}/bin/external-repo-base
      test "$(${base}/bin/external-repo-base)" = "external-repo-base"
      test "$(cat ${dependent}/name)" = "external-repo-dependent"
      test -e ${repoCheck}

      test "$(${fixture.tasks.apps.fmt.program})" = "external-repo-fmt"
      test "$(${fixture.tasks.apps.lint.program})" = "external-repo-lint"
      test -x ${fixture.tasks.apps.update.program}

      bash ${./audit-component-source.sh} ${repoSource}

      bash ${./audit-fixture-source.sh} 'lib/(runtime|services|stack|flake)|hosts/|config/|overlays/|pkgs/' ${fixtureSource}

      touch "$out"
    ''
