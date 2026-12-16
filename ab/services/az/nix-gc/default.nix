{
  config,
  lib,
  options,
  pkgs,
  specialArgs,
  ...
}: let
  cfg = config.services.abird.az.nix-gc;
  cache = cfg.fleetCache;
  directory = "/nix/var/nix/gcroots/az/fleet/${cache.repository}";
  policy = pkgs.writeText "az-fleet-cache.json" (builtins.toJSON {
    inherit (cache) hosts maxGenerations retentionDays;
    inherit (gc) lockPath;
    directory = directory;
    repoUrlHash = builtins.hashString "sha256" cache.repoUrl;
    nixStore = lib.getExe' config.nix.package "nix-store";
  });
  fleetCache = pkgs.writeShellScriptBin "az-fleet-cache" ''
    exec ${pkgs.python3}/bin/python3 -I ${./fleet-cache.py} ${policy} "$@"
  '';
  gc = specialArgs.ab.system.nix.guardedGc {
    inherit lib pkgs;
    nixCollectGarbageProgram = lib.getExe' config.nix.package "nix-collect-garbage";
    beforeGc = lib.optionalString cache.enable ''
      ${lib.getExe fleetCache} prune || echo 'AZ fleet cache pruning failed' >&2
    '';
  };
in {
  options.services.abird.az.nix-gc = {
    enable =
      lib.mkEnableOption "AZ Nix GC coordination with builder leases"
      // {
        default = cache.enable;
        defaultText = lib.literalExpression "config.services.abird.az.nix-gc.fleetCache.enable";
      };
    fleetCache = {
      enable = lib.mkEnableOption "the AZ fleet generation cache";
      maxGenerations = lib.mkOption {
        type = lib.types.ints.positive;
        default = 3;
        description = "Maximum distinct system outputs retained per inventory host.";
      };
      retentionDays = lib.mkOption {
        type = lib.types.ints.positive;
        default = 14;
        description = "Expire each output independently after this many idle days.";
      };
      repository = lib.mkOption {
        type = lib.types.strMatching "[A-Za-z0-9][A-Za-z0-9_-]*";
        default = config.services.abird.az-agent.nixbotDeploy.repository;
        defaultText = lib.literalExpression "config.services.abird.az-agent.nixbotDeploy.repository";
        description = "Builder-local repository key used as the cache directory name.";
      };
      repoUrl = lib.mkOption {
        type = lib.types.nonEmptyStr;
        default = config.services.nixbot.repos.${cache.repository}.url;
        defaultText = "URL of the selected Nixbot repository";
        description = "Configured repository URL to match against the fleet inventory.";
      };
      hosts = lib.mkOption {
        type = lib.types.listOf lib.types.str;
        default = builtins.attrNames specialArgs.repository.inventory.hosts;
        defaultText = lib.literalExpression "builtins.attrNames repository.inventory.hosts";
        description = "Exact inventory names admitted for new cache entries.";
      };
      user = lib.mkOption {
        type = lib.types.strMatching "[a-z_][a-z0-9_-]*";
        default = config.services.nixbot.user.name;
        defaultText = lib.literalExpression "config.services.nixbot.user.name";
        description = "Builder account owning only the fleet root directory.";
      };
    };
  };

  config = lib.mkMerge [
    {
      assertions = [
        {
          assertion = !cache.enable || cfg.enable;
          message = "The AZ fleet cache requires services.abird.az.nix-gc.enable.";
        }
      ];
    }
    (lib.mkIf cfg.enable {
      # Daemon free-space GC would bypass the shared builder lock.
      nix.settings.min-free = 0;
      environment.systemPackages = lib.optional cache.enable fleetCache;
      systemd = {
        tmpfiles.rules = lib.optional cache.enable "d ${directory} 0700 ${cache.user} - -";
        services.nix-gc.script = lib.mkIf config.nix.gc.automatic (lib.mkBefore gc.lockScript);
      };
      services.abird = lib.optionalAttrs (options.services.abird ? az-agent) {
        az-agent.nixCollectGarbageProgram = lib.mkIf config.services.abird.az-agent.enable (lib.getExe gc.guardedGc);
      };
    })
  ];
}
