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
  config = selected.repo.config {
    shared = {};
    families.test = selected.stack.config.family {
      accountData = {
        rawUserdata = {};
        rawGroupData = {};
      };
      defaults = {
        org = "test";
        identitySuffix = "example.test";
        fabric.addressBases.ipv4 = "10.10";
        secrets.directory = "/fixture/secrets";
        secrets.labelRoot = "fixture/secrets";
      };
      stackDefinitions.demo = {
        env = "test";
        domain = "example.test";
        internalDomain = "example.internal";
        activeEndpointGroup = "live";
        enableExternalConnectors = false;
        network = {
          subnetId = 1;
          priority = 1;
        };
        instances.proxy = {};
        endpointGroups.live.weight = 1;
        tunnels = {};
        deployment = deployment;
      };
      placementScopes.demo-live = {
        stack = "demo";
        placement = "live";
      };
      registryFor = _: {
        roles.proxy = {
          host = "web";
          octet = 20;
        };
        services = {};
        domains = {};
        limits = {};
        tunnelDomains = [];
      };
    };
    families.other = selected.stack.config.prebuiltFamily {stacks.other.name = "other";};
  };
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

  packageSet = fixture.packages.packages;
  base = packageSet.base;
  alias = packageSet.base-alias;
  dependent = packageSet.dependent;
  packageOpsManifest = fixture.tasks.packageOps.manifest.packages;
  repoCheck = fixture.checks.external-repository;
in
  assert !(consumer ? nixosConfigurations || consumer ? formatter || consumer ? nixbot || consumer ? az);
  assert !((withFleet {}).az ? fleet);
  assert projected.az ? serviceBindingsFor && projected.nixbot ? plans;
  assert !(config.scopeStacks.demo-live ? deployment);
  assert projected.az.fleet
  == {
    schemaVersion = 1;
    stacks.demo = deployment;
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
  assert builtins.attrNames fixture.tasks.apps == ["fmt" "lint"];
  assert builtins.attrNames fixture.tasks.packages == ["fmt" "lint"];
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

      bash ${./audit-component-source.sh} ${repoSource}

      bash ${./audit-fixture-source.sh} 'ab/(runtime|services|stack)|hosts/|config/|lib/flake|overlays/|pkgs/' ${fixtureSource}

      touch "$out"
    ''
