{
  config,
  lib,
  pkgs,
  ...
}: let
  cfg = config.services.abird.az-agent.buildExecutor.control;
  package = config.services.abird.az-agent.package;
  runtime = "/run/az/executor";
  authority = "${cfg.xdgStateHome}/az/executor/state";
  legacy = "${cfg.xdgStateHome}/abird/abird-host-agent/owned-build";
  handoff = import ../unit-handoff.nix {
    inherit pkgs;
    systemd = config.systemd.package;
  };
  declarations = {
    enable = lib.mkEnableOption "owned-build authenticated control (submission defaults closed)";
    declarationFile = lib.mkOption {
      type = lib.types.path;
      description = "Root-controlled generated JSON: identity, admission policy and UID/issuer mapping.";
    };
    xdgStateHome = lib.mkOption {
      type = lib.types.str;
      default = "/var/lib";
      description = "Absolute XDG state base; project namespace is fixed.";
    };
    users = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [];
      description = "Socket access only; kernel UID must also match a declared principal, never the worker UID.";
    };
    slice = lib.mkOption {
      type = lib.types.str;
      default = "system.slice";
      description = "Independent control accounting slice, never the owned workload slice.";
    };
    maxConnections = lib.mkOption {
      type = lib.types.ints.between 1 64;
      description = "Explicit control-reserve connection bound; no production budget default.";
    };
    connectionLifetimeSeconds = lib.mkOption {
      type = lib.types.ints.between 1 60;
      description = "Explicit per-connection service lifetime, including stalled journal I/O.";
    };
  };
in {
  options.services.abird.az-agent.buildExecutor.control = declarations;

  config = lib.mkIf cfg.enable {
    assertions = [
      {
        assertion = package.supportsAzOwnedRuntime or false;
        message = "AZ executor control requires the matching installed runtime reader.";
      }
      {
        assertion = lib.hasPrefix "/" cfg.xdgStateHome && !(lib.elem ".." (lib.splitString "/" cfg.xdgStateHome));
        message = "Agent-managed build control requires an absolute, nontraversing XDG state base.";
      }
    ];
    system.preSwitchChecks.az-executor-control-handoff =
      ''
        ${lib.getExe handoff} 'abird-owned-build-control@*.service' abird-owned-build-control.socket
      ''
      + lib.optionalString (!config.services.abird.az-agent.buildExecutor.enable) ''
        if [[ -e ${lib.escapeShellArg legacy} || -L ${lib.escapeShellArg legacy} ]]; then
          echo 'Retained executor control authority; keep its original generation pinned.' >&2
          exit 1
        fi
        # Full executor generations have their own exact policy admission gate.
        # A standalone control listener must not become the new writer for an
        # old provisioned authority merely by changing its socket namespace.
        if [[ ! -f /run/current-system/etc/systemd/system/az-executor-control.socket ]]; then
          if ! ${pkgs.coreutils}/bin/timeout --kill-after=2s 15s ${package}/bin/az-agent --json \
            _reconcile pristine-directory --path ${lib.escapeShellArg authority}; then
            echo 'Retained control authority requires an independent qualified transition; keep the old generation pinned.' >&2
            exit 1
          fi
        fi
      '';
    environment.systemPackages = [package];
    users.groups.az-executor-control.members = cfg.users;
    # No state directory creation, authority initialization or boot reconciliation.
    systemd = {
      tmpfiles.rules = ["d ${runtime} 0750 root az-executor-control -"];
      sockets.az-executor-control = {
        wantedBy = ["sockets.target"];
        socketConfig = {
          ListenStream = "${runtime}/control.sock";
          Accept = true;
          SocketUser = "root";
          SocketGroup = "az-executor-control";
          SocketMode = "0660";
          MaxConnections = cfg.maxConnections;
          Backlog = cfg.maxConnections;
          RemoveOnStop = true;
        };
      };
      services."az-executor-control@" = {
        # Independent process/connection, outside the workload and controller lock.
        environment = {
          XDG_STATE_HOME = cfg.xdgStateHome;
          HOME = "/var/empty";
        };
        serviceConfig = {
          ExecStart = "${package}/bin/az-agent _owned-control --config ${lib.escapeShellArg (toString cfg.declarationFile)}";
          User = "root";
          Group = "root";
          Slice = cfg.slice;
          StandardInput = "socket";
          StandardOutput = "journal";
          StandardError = "journal";
          Restart = "no";
          RuntimeMaxSec = cfg.connectionLifetimeSeconds;
          TimeoutStopSec = "1s";
          LimitCORE = 0;
          UMask = "0077";
          NoNewPrivileges = true;
          PrivateTmp = true;
          ProtectSystem = "strict";
          ProtectHome = true;
          ReadWritePaths = ["-${authority}"];
          RestrictAddressFamilies = ["AF_UNIX"];
        };
      };
    };
  };
}
