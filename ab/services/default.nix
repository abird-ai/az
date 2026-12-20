{core}:
assert core.name == "ab-core"; let
  ai = import ./ai;
  modules = {
    azAgent = ./az-agent;
    azAgentNixosAdapter = import ./az-agent/ab-nixos-adapter.nix {
      inherit (core) registryModule bindingAliasesOption;
    };
    azAgentPodmanAdapter = ./az-agent/podman.nix;
    ai = ./ai/module.nix;
    az = ./az;
    rolloutHealth = ./support/rollout-health.nix;
  };

  mk = {pkgs}:
    assert builtins.isAttrs pkgs; let
      inherit (pkgs) lib;
      support = import ./support {
        inherit lib;
        paths = core.validationPaths {inherit lib;};
      };
      nginx = import ./nginx {inherit lib;};
      websites = import ./websites {inherit lib nginx support;};
    in {
      activesync = import ./activesync;
      inherit ai support websites;
      analytics = import ./analytics {inherit lib pkgs support websites;};
      az.module = modules.az;
      az-agent = {
        module = modules.azAgent;
        nixosAdapter = modules.azAgentNixosAdapter;
        podmanAdapter = modules.azAgentPodmanAdapter;
      };
      fail2banHelper = {
        module = ./fail2ban-helper/default.nix;
      };
      excalidash = import ./excalidash {inherit pkgs;};
      forgejo = import ./forgejo {inherit pkgs;};
      hostNetworkQos = {
        module = ./host-network-qos/default.nix;
      };
      kache.module = ./kache;
      kanidm = import ./kanidm {
        lib = pkgs.lib;
        inherit pkgs;
      };
      llamaRouter = import ./llama-router {
        lib = pkgs.lib;
        inherit pkgs;
      };
      machineId = {
        module = ./machine-id/default.nix;
      };
      mailDirectory = import ./mail-directory {lib = pkgs.lib;};
      modelReconciler = import ./model-reconciler {
        lib = pkgs.lib;
        inherit pkgs;
      };
      nginx =
        nginx
        // {
          helper = import ./nginx/helper.nix {inherit pkgs;};
          module = ./nginx/module.nix;
          logsModule = import ./nginx/logs.nix;
          websitesModule = import ./nginx/websites.nix;
        };
      observability = import ./observability {inherit lib support;};
      ollama = import ./ollama {
        lib = pkgs.lib;
        inherit pkgs;
      };
      piWeb = import ./pi-web;
      postgres = import ./postgres {inherit pkgs;};
      postgresExtensions =
        (import ./postgres-extensions {inherit pkgs;})
        // {
          release = import ./postgres-extensions/release.nix {inherit pkgs;};
        };
      stalwart = import ./stalwart {inherit pkgs;};
      tailscale = import ./tailscale {lib = pkgs.lib;};
      uauth = {
        module = import ./uauth/module.nix {inherit support;};
        check = assert import ./uauth/tests/module.nix {inherit pkgs support;};
          pkgs.runCommand "abird-uauth-service-test" {} ''touch "$out"'';
      };
      zerobyte = import ./zerobyte {inherit pkgs;};
    };

  extension = {pkgs, ...}: {
    services = mk {pkgs = pkgs;};
  };
in {
  name = "ab-services";
  dependencies = {
    required = ["core"];
    optional = [];
  };

  nginx.phaseRoutes = import ./nginx/phase-routes.nix;
  analytics.umami = {
    compose = ./analytics/adapters/umami/compose.yaml;
    launcher = ./analytics/adapters/umami/start.sh;
  };
  stalwart.scripts.helper = ./stalwart/helper.sh;
  inherit ai extension mk modules;

  # Probes for downstream integration checks, not part of the bound API.
  testing = {
    postgresPolicy = import ./postgres/tests/fixture.nix;
    projectionAdmission = import ./az-agent/projection-admission-adapters.nix;
    authorityProof = ./kanidm/tests/authority_proof.py;
  };
}
