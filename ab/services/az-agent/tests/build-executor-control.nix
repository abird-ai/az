{pkgs}: let
  lib = pkgs.lib;
  declaration = pkgs.writeText "owned-control-test-declaration.json" "{}";
  trustedInventory = {
    hosts = {
      caller = {
        target = "caller.example";
        user = "operator";
      };
      builder = {
        target = "builder.example";
        user = "operator";
      };
    };
    config = {
      controller = "caller";
      transferBroker = "caller";
      builders = ["builder"];
    };
  };
  evaluateWith = extraModules: settings:
    (import (pkgs.path + "/nixos/lib/eval-config.nix") {
      system = pkgs.stdenv.hostPlatform.system;
      pkgs = pkgs;
      specialArgs.repository.inventory = trustedInventory;
      modules =
        [
          ../.
          {
            boot.loader.grub.devices = ["nodev"];
            fileSystems."/" = {
              device = "none";
              fsType = "tmpfs";
            };
            system.stateVersion = "26.05";
            services.abird.az-agent.buildExecutor.control = settings;
          }
        ]
        ++ extraModules;
    }).config;
  evaluate = evaluateWith [];
  executorDisabled = evaluateWith [] {};
  executorExplicit = evaluateWith [
    {nix.package = pkgs.nixVersions.nix_2_34;}
  ] {};
  explicit = {
    enable = true;
    declarationFile = declaration;
    maxConnections = 4;
    connectionLifetimeSeconds = 15;
  };
  disabled = evaluate {};
  enabled = evaluate explicit;
  moved = evaluate (explicit // {xdgStateHome = "/srv/state";});
  relative = evaluate (explicit // {xdgStateHome = "relative";});
  missingConnections = evaluate (builtins.removeAttrs explicit ["maxConnections"]);
  missingLifetime = evaluate (builtins.removeAttrs explicit ["connectionLifetimeSeconds"]);
  profile = {
    networking.hostName = "caller";
    users.groups.operator.gid = 1100;
    users.users.operator = {
      isNormalUser = true;
      uid = 1100;
      group = "operator";
      home = "/home/operator";
    };
    services.abird.az.buildController = {
      enable = true;
      callers.operator.repositoryId = "repo";
    };
  };
  captureProfile = {
    services.abird.az.buildController = {
      callers.operator.sourceRoots = ["/home/operator/repo"];
      capture = {
        relayUser = "source-relay";
        relayKeyFile = "/run/keys/source-relay";
        memoryMax = 536870912;
        tasksMax = 128;
        cpuPercent = 100;
        maxSeconds = 600;
        sourceLimits = {
          entries = 32768;
          bytes = 67108864;
          depth = 64;
        };
      };
    };
  };
  generated = evaluateWith [profile] {};
  generatedCapture = evaluateWith [profile captureProfile] {};
  withoutAdapter = {
    services.abird.az.package = pkgs.az-cli // {buildNativeAdapter = null;};
  };
  missingConsumerAdapter = evaluateWith [profile withoutAdapter] {};
  missingCaptureAdapter = evaluateWith [profile captureProfile withoutAdapter] {};
  foreignConsumerNix = evaluateWith [
    profile
    {
      services.abird.az.package =
        pkgs.az-cli
        // {
          buildNativeNix = pkgs.nix.overrideAttrs (_: {pname = "foreign-consumer-nix";});
        };
    }
  ] {};
  wrongConsumerAbi = evaluateWith [
    profile
    {
      services.abird.az.package =
        pkgs.az-cli
        // {
          buildNativeAdapter = pkgs.az-cli.buildNativeAdapter // {version = "3";};
        };
    }
  ] {};
  wrongConsumerVersion = evaluateWith [
    profile
    {
      services.abird.az.package =
        pkgs.az-cli
        // {
          buildNativeNix = pkgs.nix // {version = "2.34.10";};
        };
    }
  ] {};
  disabledWithoutAdapter = evaluateWith [profile withoutAdapter {services.abird.az.buildController.enable = lib.mkForce false;}] {};
  routingWithoutAdapter = evaluateWith [profile withoutAdapter {services.abird.az.buildController.callers = lib.mkForce {};}] {};
  generatedDisabled = evaluateWith [profile {services.abird.az.buildController.enable = lib.mkForce false;}] {};
  generatedMoved = evaluateWith [profile {services.abird.az.buildController.callers.operator.stateHome = "/srv/operator-state";}] {};
  invalidInventory = evaluateWith [profile {services.abird.az.buildController.inventory = {};}] {};
  invalidRepository = evaluateWith [profile {services.abird.az.buildController.callers.operator.repositoryId = lib.mkForce "..";}] {};
  invalidSource = evaluateWith [profile captureProfile {services.abird.az.buildController.callers.operator.sourceRoots = lib.mkForce ["relative/source"];}] {};
  disabledCapture = evaluateWith [profile captureProfile {services.abird.az.buildController.capture.enable = false;}] {};
  replacedBootstrap = evaluateWith [profile {environment.etc."az/fleet/1100.json".source = lib.mkForce declaration;}] {};
  generatedOptions = evaluateWith [
    profile
    {
      services.abird.az.buildController.callers.operator.nix = {
        maxJobs = 2;
        cores = 3;
        substitute = false;
      };
    }
  ] {};
  declaredPrincipals = evaluateWith [
    profile
    {
      users.users.source-relay = {
        isNormalUser = true;
        uid = 1201;
      };
      services.abird.az-agent.buildExecutor = {
        principals.operator = {};
        inputPrincipals.source-relay.issuer = "operator";
      };
    }
  ] {};
  bootstrapValue = value: builtins.fromJSON value.environment.etc."az/fleet/1100.json".source.text;
  generatedValue = bootstrapValue generated;
  captureValue = builtins.fromJSON (builtins.unsafeDiscardStringContext generatedCapture.environment.etc."az/capture.json".source.text);
  captureManager = captureValue.manager;
  oldCaptureReader = evaluateWith [profile captureProfile {services.abird.az.package = pkgs.az-cli // {supportsAzOwnedRuntime = false;};}] {};
  valid = value: lib.all (entry: entry.assertion) value.assertions;
  customAgent = pkgs.az-agent.overrideAttrs (_: {pname = "executor-profile-agent";});
  inheritedPackage = evaluateWith [{services.abird.az-agent.package = customAgent;}] explicit;
  service = enabled.systemd.services."az-executor-control@";
  socket = enabled.systemd.sockets.az-executor-control.socketConfig;
in
  assert !(disabled.services ? az-executor-builder);
  assert !(disabled.services ? az-executor-control);
  assert !disabled.services.abird.az-agent.enable;
  assert !disabled.services.abird.az.enable;
  assert !disabled.services.abird.az.buildController.enable;
  assert !generated.services.abird.az.enable;
  assert !(generated.environment.etc ? "az/executor/role.json");
  assert lib.elem pkgs.az-cli generated.environment.systemPackages;
  assert valid generated && valid generatedCapture && valid generatedDisabled && valid generatedMoved && valid generatedOptions;
  assert !(valid missingConsumerAdapter) && !(valid missingCaptureAdapter);
  assert !(valid foreignConsumerNix) && !(valid wrongConsumerAbi) && !(valid wrongConsumerVersion);
  assert valid disabledWithoutAdapter && valid routingWithoutAdapter;
  assert !generated.services.abird.az-agent.buildExecutor.enable;
  assert generated.nix.package.drvPath == disabled.nix.package.drvPath;
  assert !(valid invalidInventory) && !(valid invalidRepository) && !(valid invalidSource);
  assert !(valid disabledCapture) && !(valid replacedBootstrap);
  assert generatedValue
  == {
    version = 3;
    uid = 1100;
    controller = {
      host_id = "caller";
      fabric_id = "fleet";
    };
    repository_id = "repo";
    inventory = trustedInventory;
    known_hosts_file = "/etc/ssh/ssh_known_hosts";
    credentials = {};
    nix.substitute = true;
    local_control = false;
    controller_service = false;
    state_home = "/home/operator/.local/state";
  };
  assert (bootstrapValue generatedMoved).state_home == "/srv/operator-state";
  assert (bootstrapValue generatedOptions).nix
  == {
    max_jobs = 2;
    cores = 3;
    substitute = false;
  };
  assert !generated.services.abird.az.buildController.capture.enable;
  assert !(generated.systemd.services ? az-executor-supervisor);
  assert !(generated.systemd.sockets ? az-executor-control);
  assert !(generatedDisabled.environment.etc ? "az/fleet/1100.json");
  assert !(generatedDisabled.systemd.sockets ? az-capture-control);
  # Moving the caller journal must not move its GC roots or expose private capture.
  assert lib.elem "d /nix/var/nix/gcroots/abird-owned-fleet/1100 0700 operator operator -" generatedMoved.systemd.tmpfiles.rules;
  assert lib.elem "d /var/lib/az/capture 0700 root root -" generatedCapture.systemd.tmpfiles.rules;
  assert generatedCapture.services.abird.az.buildController.capture.enable;
  assert captureValue.callers."1100".account.capture_roots == ["/home/operator/repo"];
  assert captureValue.callers."1100".account.state_home == generatedValue.state_home;
  assert captureValue.callers."1100".bootstrap == toString generatedCapture.environment.etc."az/fleet/1100.json".source;
  assert !(valid oldCaptureReader);
  assert captureManager == "${pkgs.az-cli}/libexec/az";
  assert generatedCapture.systemd.services."az-capture@".serviceConfig.ExecStart == "${captureManager} _owned-capture-worker %i";
  assert generatedCapture.systemd.sockets ? az-capture-control;
  assert !generatedCapture.services.abird.az-agent.buildExecutor.enable;
  assert declaredPrincipals.services.abird.az-agent.buildExecutor.principals.operator
  == {
    uid = 1100;
    issuer = "operator";
  };
  assert declaredPrincipals.services.abird.az-agent.buildExecutor.inputPrincipals.source-relay
  == {
    uid = 1201;
    issuer = "operator";
  };
  assert lib.hasPrefix "${customAgent}/bin/az-agent _owned-control "
  inheritedPackage.systemd.services."az-executor-control@".serviceConfig.ExecStart;
  assert !executorDisabled.services.abird.az-agent.buildExecutor.enable;
  assert !executorDisabled.services.abird.az-agent.buildExecutor.acceptSubmissions;
  assert !(executorDisabled.systemd.services ? az-executor-supervisor);
  assert !(executorDisabled.environment.etc ? "az/executor/daemon.json");
  assert !(executorDisabled.users.users ? az-executor-builder);
  assert executorDisabled.nix.package.drvPath == disabled.nix.package.drvPath;
  assert !(executorDisabled.services.abird.az-agent.buildExecutor ? nativePackage);
  assert executorExplicit.nix.package.drvPath == pkgs.nixVersions.nix_2_34.drvPath;
  assert !(executorExplicit.systemd.services ? az-executor-supervisor);
  assert !disabled.services.abird.az-agent.buildExecutor.control.enable;
  assert !(disabled.systemd.sockets ? az-executor-control);
  assert !(disabled.systemd.services ? "az-executor-control@");
  assert !(disabled.users.groups ? az-executor-control);
  assert !(lib.elem pkgs.az-agent disabled.environment.systemPackages);
  assert lib.elem pkgs.az-agent enabled.environment.systemPackages;
  assert lib.all (entry: entry.assertion) enabled.assertions;
  assert !(lib.all (entry: entry.assertion) relative.assertions);
  assert !(builtins.tryEval missingConnections.systemd.sockets.az-executor-control.socketConfig.MaxConnections).success;
  assert !(builtins.tryEval missingLifetime.systemd.services."az-executor-control@".serviceConfig.RuntimeMaxSec).success;
  assert socket.Accept && socket.MaxConnections == 4 && socket.Backlog == 4;
  assert socket.SocketMode == "0660" && socket.SocketGroup == "az-executor-control";
  assert socket.ListenStream == "/run/az/executor/control.sock";
  assert service.serviceConfig.User == "root" && service.serviceConfig.Slice == "system.slice";
  assert service.serviceConfig.StandardInput == "socket";
  assert service.serviceConfig.StandardOutput == "journal";
  assert service.serviceConfig.Restart == "no" && service.serviceConfig.RuntimeMaxSec == 15;
  assert service.serviceConfig.NoNewPrivileges && service.serviceConfig.ProtectSystem == "strict";
  assert service.serviceConfig.LimitCORE == 0;
  assert !(service.serviceConfig ? StateDirectory);
  assert lib.hasPrefix "${pkgs.az-agent}/bin/az-agent _owned-control --config " service.serviceConfig.ExecStart;
  assert service.environment.XDG_STATE_HOME == "/var/lib";
  assert service.serviceConfig.ReadWritePaths == ["-/var/lib/az/executor/state"];
  assert moved.systemd.services."az-executor-control@".serviceConfig.ReadWritePaths == ["-/srv/state/az/executor/state"];
    pkgs.runCommand "build-executor-control-module-test" {} ''
      for mode in capture source request prepare controller; do
        test ! -e ${pkgs.az-cli}/bin/abird-owned-$mode
      done
      # Same fixed failure through the frontend and the raw worker.
      test "$(od -An -N4 -tx1 ${pkgs.az-cli}/libexec/az | tr -d ' ')" = 7f454c46
      for entry in bin/az libexec/az; do
        manager=${pkgs.az-cli}/$entry
        if "$manager" \
          _owned-source invalid /private-marker >stdout 2>stderr; then
          exit 1
        fi
        test ! -s stdout
        printf 'owned source operation failed\n' >expected
        cmp expected stderr
        # Canonical controller name and compatibility alias are read-only help.
        "$manager" fleet build-controller help >controller-help
        "$manager" fleet owned help >alias-help
        cmp controller-help alias-help
        grep -F 'fleet build-controller submit' controller-help
      done
      touch "$out"
    ''
