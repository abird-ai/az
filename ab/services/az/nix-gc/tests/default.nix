{
  ab,
  pkgs,
}: let
  lib = pkgs.lib;
  base = import (pkgs.path + "/nixos/lib/eval-config.nix") {
    system = pkgs.stdenv.hostPlatform.system;
    pkgs = pkgs;
    specialArgs = {
      ab = ab;
      repository.inventory.hosts = {
        app = {};
        peer = {};
      };
    };
    modules = [
      ab.services.az.module
      {
        system.stateVersion = "25.11";
        networking.hostName = "builder-test";
        nix.gc = {
          automatic = true;
          options = "--delete-older-than 14d";
        };
      }
    ];
  };
  evaluate = modules: (base.extendModules {modules = modules;}).config;
  guard = evaluate [
    {
      services.abird.az.nix-gc.enable = true;
      nix.settings = {
        max-jobs = 3;
        cores = 2;
        http-connections = 5;
      };
    }
  ];
  builder = evaluate [
    ../../tests/nixbot.nix
    ab.services.az-agent.module
    {
      services = {
        nixbot = {
          enable = true;
          user.name = "builder";
          sshClient.identityFiles = ["/fixture/identity"];
          repos.sample = {
            url = "ssh://git@repo.invalid/team/project";
            path = "/srv/checkout";
          };
        };
        abird.az-agent = {
          enable = true;
          package = pkgs.writeShellScriptBin "az-agent" "exit 0";
          nixbotDeploy = {
            enable = true;
            repository = "sample";
          };
        };
        abird.az.nix-gc.fleetCache.enable = true;
      };
    }
  ];
  invalid = evaluate [
    {
      services.abird.az.nix-gc = {
        enable = false;
        fleetCache.enable = true;
      };
    }
  ];
  cache = builder.services.abird.az.nix-gc.fleetCache;
  guardedGc = builder.services.abird.az-agent.nixCollectGarbageProgram;
  configuredAgent = builtins.head (lib.splitString " " builder.systemd.services.az-agent-jobs.serviceConfig.ExecStart);
in
  assert !base.config.services.abird.az.nix-gc.enable;
  assert !(lib.hasInfix "flock --exclusive" base.config.systemd.services.nix-gc.script);
  assert !guard.services.abird.az.enable && !guard.services.abird.az.nix-gc.fleetCache.enable;
  assert guard.nix.settings.min-free == 0;
  assert guard.nix.settings.max-jobs == 3;
  assert guard.nix.settings.cores == 2;
  assert guard.nix.settings.http-connections == 5;
  assert !(lib.any (package: lib.hasInfix "abird-nix-build-lease" package.name) guard.environment.systemPackages);
  assert !(builtins.any (lib.hasInfix "abird-nix-store-gc.lock") guard.systemd.tmpfiles.rules);
  assert lib.hasInfix "flock --exclusive 9" guard.systemd.services.nix-gc.script;
  assert lib.hasInfix "nix-collect-garbage --delete-older-than 14d" guard.systemd.services.nix-gc.script;
  assert !(lib.hasInfix "az-fleet-cache" guard.systemd.services.nix-gc.script);
  assert lib.any (a: !a.assertion && lib.hasInfix "services.abird.az.nix-gc.enable" a.message) invalid.assertions;
  assert builder.services.abird.az.nix-gc.enable && !builder.services.abird.az.enable;
  assert cache.maxGenerations == 3 && cache.retentionDays == 14;
  assert cache.repository == "sample" && cache.repoUrl == builder.services.nixbot.repos.sample.url;
  assert cache.hosts == ["app" "peer"];
  assert lib.hasInfix "az-fleet-cache/bin/az-fleet-cache prune" builder.systemd.services.nix-gc.script;
  assert builtins.elem "d /nix/var/nix/gcroots/az/fleet/sample 0700 builder - -" builder.systemd.tmpfiles.rules;
    pkgs.runCommand "az-nix-gc-test" {
      nativeBuildInputs = [pkgs.python3 pkgs.nix];
    } ''
      export HOME="$TMPDIR"
      python3 -I ${./fleet-cache.py} ${../fleet-cache.py}
      grep -F -- AZ_AGENT_NIX_COLLECT_GARBAGE ${configuredAgent}
      grep -F -- ${lib.escapeShellArg guardedGc} ${configuredAgent}
      grep -F -- 'az-fleet-cache/bin/az-fleet-cache prune' ${guardedGc}
      touch "$out"
    ''
