{
  config,
  lib,
  pkgs,
  specialArgs,
  ...
}: let
  manager = config.services.abird.az;
  cfg = manager.buildController;
  executor = config.services.abird.az-agent.buildExecutor;
  local = executor.enable;
  absolute = value:
    builtins.match "/[a-zA-Z0-9_./-]+" value
    != null
    && !(lib.elem ".." (lib.splitString "/" value));
  identifier = value:
    builtins.match "[a-zA-Z0-9_.-]+" value
    != null
    && builtins.stringLength value <= 128
    && !(lib.elem value ["." ".."]);
  accounts = lib.attrNames cfg.callers;
  account = name: config.users.users.${name};
  remoteCallers = lib.filterAttrs (_: caller: !local && caller.sourceRoots != []) cfg.callers;
  bootstraps = lib.mapAttrs (name: caller:
    pkgs.writeText "az-fleet-${name}.json" (builtins.toJSON {
      version = 3;
      uid = (account name).uid;
      controller = {
        host_id = cfg.hostId;
        fabric_id = cfg.fabricId;
      };
      repository_id = caller.repositoryId;
      inventory = cfg.inventory;
      known_hosts_file = caller.knownHostsFile;
      credentials = caller.credentials;
      nix =
        {substitute = caller.nix.substitute;}
        // lib.optionalAttrs (caller.nix.maxJobs != null) {max_jobs = caller.nix.maxJobs;}
        // lib.optionalAttrs (caller.nix.cores != null) {cores = caller.nix.cores;};
      local_control = local;
      controller_service = false;
      state_home = caller.stateHome;
    }))
  cfg.callers;
  declarations = {
    enable = lib.mkEnableOption "the owned fleet caller profile (no executor or deployment enablement)";
    inventory = lib.mkOption {
      type = lib.types.attrsOf lib.types.anything;
      default = specialArgs.repository.inventory or {};
      defaultText = lib.literalExpression "repository.inventory or {}";
      description = "Trusted deployment inventory for bootstrap routing only; source selection/evaluation remains admitted. Reuses the repository inventory supplied to NixOS.";
    };
    hostId = lib.mkOption {
      type = lib.types.str;
      default = config.networking.hostName;
      defaultText = lib.literalExpression "config.networking.hostName";
      description = "Stable caller host identity; must name the local inventory host for a colocated executor.";
    };
    fabricId = lib.mkOption {
      type = lib.types.str;
      default = "fleet";
      description = "Caller/build request namespace; not an authentication or routing grant.";
    };
    callers = lib.mkOption {
      default = {};
      description = "Typed profiles for existing accounts. Generate immutable bootstraps and matching local-controller or remote-capture bindings; never grant builder admission.";
      type = lib.types.attrsOf (lib.types.submodule ({name, ...}: {
        options = {
          repositoryId = lib.mkOption {
            type = lib.types.str;
            description = "Repository identity approved by the builder's installed policy.";
          };
          stateHome = lib.mkOption {
            type = lib.types.str;
            default = "${(account name).home}/.local/state";
            defaultText = "the declared account's home + /.local/state";
            description = "Original absolute XDG state base; must match the caller environment.";
          };
          sourceRoots = lib.mkOption {
            type = lib.types.listOf lib.types.str;
            default = [];
            description = "Explicit allowed local source roots. Empty supports configured-repository CI only, not arbitrary local checkout capture.";
          };
          knownHostsFile = lib.mkOption {
            type = lib.types.str;
            default = "/etc/ssh/ssh_known_hosts";
            description = "Existing root-controlled SSH trust file; no TOFU or generated trust.";
          };
          credentials = lib.mkOption {
            type = lib.types.attrsOf lib.types.str;
            default = {};
            description = "Inventory credential reference to existing absolute runtime path; never secret contents.";
          };
          nix = {
            maxJobs = lib.mkOption {
              type = lib.types.nullOr (lib.types.ints.between 1 65535);
              default = null;
              description = "Requested Nix job ceiling; null uses the authenticated builder policy at admission.";
            };
            cores = lib.mkOption {
              type = lib.types.nullOr (lib.types.ints.between 1 65535);
              default = null;
              description = "Requested per-job core ceiling; null uses the authenticated builder policy at admission.";
            };
            substitute = lib.mkOption {
              type = lib.types.bool;
              default = true;
              description = "Allow ordinary signature-checked Nix substitution.";
            };
          };
        };
      }));
    };
  };
in {
  imports = [(import ./capture.nix {inherit bootstraps remoteCallers;})];
  options.services.abird.az.buildController = declarations;
  config = lib.mkIf cfg.enable {
    services.abird.az.buildController.capture.enable = lib.mkDefault (remoteCallers != {});
    assertions = [
      {
        # Bootstrap accounts receive consumer roots, including caller-only hosts.
        # Empty routing profiles and ordinary CI forwarding need no adapter.
        assertion =
          accounts
          == []
          || (
            (manager.package.supportsAzOwnedRuntime or false)
            && (manager.package.buildNativeAdapter or null)
            != null
            && (manager.package.buildNativeAdapter.version or null) == "4"
            && (manager.package.buildNativeNix.version or null) == "2.34.9"
            && toString (manager.package.buildNativeNix or "") == toString config.nix.package
          );
        message = "Agent-managed fleet consumers require the manager ABI4 adapter built against this exact config.nix.package (Nix 2.34.9).";
      }
      {
        assertion = lib.all (name:
          builtins.hasAttr name config.users.users
          && builtins.isInt (account name).uid
          && (account name).uid > 0)
        accounts;
        message = "Agent-managed fleet caller metadata requires existing nonroot account UIDs.";
      }
      {
        assertion = cfg.callers == {} || (identifier cfg.hostId && identifier cfg.fabricId && builtins.isAttrs (cfg.inventory.hosts or null) && cfg.inventory.hosts != {} && (!local || builtins.hasAttr cfg.hostId cfg.inventory.hosts));
        message = "Generated fleet callers require valid host/fabric identities and trusted inventory; local control must name its inventory host.";
      }
      {
        assertion = lib.all (name: let
          caller = cfg.callers.${name};
        in
          identifier caller.repositoryId
          && config.environment.etc."az/fleet/${toString (account name).uid}.json".source == bootstraps.${name}
          && absolute caller.stateHome
          && absolute caller.knownHostsFile
          && lib.all absolute (lib.attrValues caller.credentials)
          && builtins.length caller.sourceRoots <= 16
          && lib.all absolute caller.sourceRoots
          && (!local || (builtins.hasAttr name executor.principals && builtins.hasAttr caller.repositoryId executor.repositories)))
        accounts;
        message = "Generated fleet callers require bounded absolute source/state/trust paths and, when colocated, an existing principal and approved repository.";
      }
      {
        assertion = remoteCallers == {} || cfg.capture.enable;
        message = "Caller-only source roots require admitted capture.";
      }
      {
        assertion =
          builtins.length (lib.unique (map (name: (account name).uid) accounts))
          == builtins.length accounts;
        message = "Agent-managed fleet caller accounts must not alias kernel UIDs.";
      }
    ];
    # Reconciliation installs both frontends with controller Git policy.
    environment.systemPackages = lib.optional (!manager.enable) manager.package;
    environment.etc = lib.mapAttrs' (name: source:
      lib.nameValuePair "az/fleet/${toString (account name).uid}.json" {source = source;})
    bootstraps;
    # Direct consumer roots: one private leaf per declared nonroot account.
    systemd.tmpfiles.rules = lib.optionals (accounts != []) (
      ["d /nix/var/nix/gcroots/abird-owned-fleet 0755 root root -"]
      ++ map (name: "d /nix/var/nix/gcroots/abird-owned-fleet/${toString (account name).uid} 0700 ${name} ${(account name).group} -")
      accounts
    );
  };
}
