{pkgs}: let
  lib = pkgs.lib;
  digest = builtins.concatStringsSep "" (lib.replicate 64 "a");
  fakeNixbot = pkgs.writeShellScriptBin "nixbot" "exit 0";
  checkControllerGit = pkgs.writeShellScript "check-controller-git" ''
    set -eu
    test -z "''${AZ_GIT:-}"
    test -z "''${AZ_CONFIG_OVERRIDE:-}"
    test -n "''${GIT_SSH_COMMAND:-}"
    [[ -n $AZ_PUBLISH_GIT_SSH_COMMAND ]]
    case "$GIT_SSH_COMMAND" in
      *'/var/lib/nixbot/.ssh/id_ed25519_z'*) ;;
      *) exit 1 ;;
    esac
    case "$AZ_PUBLISH_GIT_SSH_COMMAND" in
      *'/var/lib/nixbot/.ssh/id_ed25519_z'*) exit 1 ;;
    esac
    case "$AZ_PUBLISH_GIT_SSH_COMMAND" in
      *'UserKnownHostsFile=/var/lib/nixbot/.ssh/known_hosts-z-'*'StrictHostKeyChecking=yes'*'BatchMode=yes'*'IdentityFile=none'*'IdentityAgent=SSH_AUTH_SOCK'*'IdentitiesOnly=no'*) ;;
      *) exit 1 ;;
    esac
    if (( $# )); then
      [[ ! -v AZ_CONTROLLER_EXECUTION ]]
      [[ $NIXBOT_EXECUTOR_KIND == managed ]]
      [[ $1 == _controller && $# -ge 7 && $5 == dev ]]
      printf '%s\n' "$@"
    fi
  '';
  fakeManager = pkgs.runCommand "test-manager" {} ''
    mkdir -p "$out/bin"
    ln -s ${checkControllerGit} "$out/bin/az"
  '';
  evaluated = import (pkgs.path + "/nixos/lib/eval-config.nix") {
    system = pkgs.stdenv.hostPlatform.system;
    inherit pkgs;
    specialArgs = {
      phaseProjections = [
        {
          intent_kind = "move";
          projection_id = "move-zulip";
          projection_sha256 = digest;
        }
        {
          intent_kind = "resource_hold";
          projection_id = "hold-zulip";
          projection_sha256 = builtins.concatStringsSep "" (lib.replicate 64 "b");
        }
        {
          intent_kind = "move";
          projection_id = "move-local";
          projection_sha256 = builtins.concatStringsSep "" (lib.replicate 64 "c");
        }
      ];
      runtimeProjectionCloseouts = {
        controller_reconcile_exclusions = ["move-local"];
        closeouts = {
          move-closed = {
            affected_hosts = ["source" "target" "proxy"];
            decision = "complete";
            projection_sha256 = digest;
          };
          move-local = {
            affected_hosts = ["source" "target"];
            controller_reconcile = false;
            decision = "complete";
            projection_sha256 = builtins.concatStringsSep "" (lib.replicate 64 "d");
          };
        };
      };
      serviceMoveContract.moves.move-native = {
        affected_hosts = ["source" "target"];
        declaration = {
          authority = "controller";
          decision = "complete";
        };
        projection.projection_sha256 = builtins.concatStringsSep "" (lib.replicate 64 "e");
      };
    };
    modules = [
      ./nixbot.nix
      ../../az-agent
      ../.
      {
        options.age.identityPaths = lib.mkOption {
          type = lib.types.listOf lib.types.str;
          default = [];
        };
      }
      {
        system.stateVersion = "25.11";
        system.configurationRevision = "test-revision";
        services = {
          nixbot = {
            enable = true;
            package = fakeNixbot;
            manage.ageIdentity = false;
            repos.z = {
              url = "ssh://git@example.invalid/abird/z";
              path = "/var/lib/nixbot/nix";
              sshIdentityFiles = ["/var/lib/nixbot/.ssh/id_ed25519_z"];
              syncOnBoot = true;
            };
          };
          abird.az = {
            projectionBranch = "dev";
            enable = true;
            buildController.enable = true;
            package = fakeManager;
            failedJobSupersessionProjections = ["move-zulip"];
          };
        };
      }
    ];
  };
  services = builtins.attrValues evaluated.config.systemd.services;
  matching = builtins.filter (service: lib.hasPrefix "Reconcile exact AZ projection" (service.description or "")) services;
  service = builtins.head matching;
  evaluatedWithoutSupersession = evaluated.extendModules {
    modules = [
      {
        services.abird.az.failedJobSupersessionProjections = lib.mkForce [];
      }
    ];
  };
  servicesWithoutSupersession = builtins.attrValues evaluatedWithoutSupersession.config.systemd.services;
  matchingWithoutSupersession = builtins.filter (candidate: lib.hasPrefix "Reconcile exact AZ projection" (candidate.description or "")) servicesWithoutSupersession;
  serviceWithoutSupersession = builtins.head matchingWithoutSupersession;
  closeoutMatching = builtins.filter (candidate: lib.hasPrefix "Finalize deployed AZ closeout" (candidate.description or "")) services;
  closeoutService = builtins.head closeoutMatching;
  findRuntime = evaluation: lib.findFirst (package: lib.getName package == "az-runtime") null evaluation.config.environment.systemPackages;
  managerRuntime = findRuntime evaluated;
  endpoint = evaluation: evaluation.config.environment.etc."az/controller".source;
  custom = evaluated.extendModules {
    modules = [
      {
        services.nixbot.repos.z.path = lib.mkForce "/srv/other repo";
        services.abird.az = {
          repository = "/srv/other repo";
          configPath = "/srv/inventory.nix";
          # Synthetic root with a known symlink child; fake manager never opens a journal.
          stateDirectory = "/proc/self";
        };
      }
    ];
  };
  customRuntime = findRuntime custom;
  binding = evaluation: builtins.fromJSON evaluation.config.environment.etc."az/controller-repository.json".text;
  localCheck = name:
    pkgs.writeShellScript name (builtins.replaceStrings
      ["/run/current-system" "/var/lib"]
      ["$PWD/current" "$PWD/state"]
      evaluated.config.system.preSwitchChecks.${name});
  checkAuthority = localCheck "az-authority";
  checkState = localCheck "az-00-state-binding";
  cfg = evaluated.config.services.abird.az;
  suffix = id: builtins.substring 0 16 (builtins.hashString "sha256" id);
  fenced = unit: kind: id: let
    old = "abird-host-manager-${kind}-${suffix id}.service";
  in
    lib.elem old unit.conflicts && lib.elem old unit.after;
in
  assert builtins.length matching == 1;
  assert !(lib.hasInfix "hold-zulip" service.script);
  assert lib.hasInfix "transaction _reconcile move-zulip" service.script;
  assert lib.hasInfix "--expected-projection-sha256 ${digest}" service.script;
  assert lib.hasInfix "--supersede-failed-job" service.script;
  assert builtins.length matchingWithoutSupersession == 1;
  assert lib.hasInfix "transaction _reconcile move-zulip" serviceWithoutSupersession.script;
  assert !(lib.hasInfix "--supersede-failed-job" serviceWithoutSupersession.script);
  assert builtins.length closeoutMatching == 1;
  assert !(lib.any (candidate: lib.hasInfix "move-native" (candidate.script or "")) closeoutMatching);
  assert lib.hasInfix "transaction _close-reconcile" closeoutService.script;
  assert lib.hasInfix "--expected-projection-sha256 ${digest}" closeoutService.script;
  assert service.serviceConfig.User == "nixbot";
  assert cfg.enable && cfg.package == fakeManager && cfg.buildController.enable;
  assert cfg.stateDirectory == "/var/lib/az/workflow";
  assert lib.elem "d /var/lib/az/workflow 0700 nixbot nixbot -" evaluated.config.systemd.tmpfiles.rules;
  assert !(lib.any (lib.hasPrefix "d /var/lib/az/workflow ") custom.config.systemd.tmpfiles.rules);
  assert evaluated.options.services.abird ? az;
  assert !cfg.buildController.capture.enable;
  assert custom.config.services.abird.az.configPath == "/srv/inventory.nix";
  assert evaluated.config.systemd.services ? "az-reconcile-${suffix "move-zulip"}";
  assert evaluated.config.systemd.services ? "az-closeout-${suffix "move-closed"}";
  assert fenced service "reconcile" "move-zulip" && fenced closeoutService "closeout" "move-closed";
  assert lib.hasPrefix "exec ${endpoint evaluated} . " service.script && lib.hasPrefix "exec ${endpoint evaluated} . " closeoutService.script;
  assert binding evaluated
  == {
    root = cfg.repository;
    branch = "dev";
    url = evaluated.config.services.nixbot.repos.z.url;
    git_ssh_command = evaluated.config.services.nixbot.repos.z.gitSshCommand;
  };
  assert (binding custom).root == "/srv/other repo";
  assert service.requires == ["nixbot-repo-z-ready.service"];
  assert lib.elem "nixbot-repo-z-ready.service" service.after;
  assert lib.elem "systemd-tmpfiles-resetup.service" service.after;
  assert managerRuntime != null;
  assert !(lib.elem fakeManager evaluated.config.environment.systemPackages);
    pkgs.runCommand "lib-az-controller-test" {} ''
      # Independent of the caller, including a predecessor with no digest.
      mkdir -p current/etc/az
      ${checkAuthority}
      # First install: missing directories, no declared mount or controller user.
      ${checkState}
      test ! -e state
      mkdir -p state/nixbot
      ${checkState}
      test ! -e state/az
      ln -s missing state/az
      if ${checkState}; then exit 1; fi
      unlink state/az
      mkdir state/nixbot/abird-host-manager
      if ${checkState}; then exit 1; fi
      rmdir state/nixbot/abird-host-manager
      touch current/etc/az/controller
      if ${checkState}; then exit 1; fi
      if ${checkAuthority}; then exit 1; fi
      binding=current/etc/az/controller-authority
      cp ${custom.config.environment.etc."az/controller-authority".source} "$binding"
      if ${checkAuthority}; then exit 1; fi
      cp -f ${evaluated.config.environment.etc."az/controller-authority".source} "$binding"
      ${checkAuthority}
      chmod u+w "$binding"
      echo >> "$binding"
      if ${checkAuthority}; then exit 1; fi
      cp -f ${evaluated.config.environment.etc."az/controller-authority".source} "$binding"
      mkdir current/etc/az/agent
      if ${checkAuthority}; then exit 1; fi
      ${lib.getExe' managerRuntime "az"}
      for runtime in ${managerRuntime} ${customRuntime}; do
        test "$(printf '%s\n' "$runtime"/bin/*)" = "$runtime/bin/az"
      done
      call=${endpoint custom}
      customState=/proc/self
      export AZ_STATE_DIR=/foreign AZ_CONFIG=/foreign AZ_GIT=/foreign GIT_SSH_COMMAND=foreign
      export AZ_CONTROLLER_EXECUTION=1 NIXBOT_EXECUTOR_KIND=developer
      for child in . one/two; do
        expected=$customState
        if [[ $child != . ]]; then expected+=/$child; fi
        test "$("$call" "$child" transaction list)" = "$(printf '%s\n' _controller '/srv/other repo' /srv/inventory.nix "$expected" dev transaction list)"
      done
      for child in /absolute ../escape a/../b a/. a//b cwd/escape ""; do
        if "$call" "$child" transaction list; then exit 1; fi
      done
      touch "$out"
    ''
