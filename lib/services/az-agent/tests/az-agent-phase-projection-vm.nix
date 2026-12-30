{pkgs}: let
  lib = pkgs.lib;
  intentDigest = builtins.concatStringsSep "" (lib.replicate 64 "a");
  requirementDigest = builtins.concatStringsSep "" (lib.replicate 64 "b");
  heldProjectionDigest = builtins.concatStringsSep "" (lib.replicate 64 "1");
  activeProjectionDigest = builtins.concatStringsSep "" (lib.replicate 64 "2");
  projectionId = "move-vm";
  resources = ["service:deploy-first" "service:controller-first" "service:deferred"];
  userHeldResource = "service:user-held";
  legacyState = "/var/lib/abird-host-agent";
  canonicalState = "/var/lib/az/agent";
  identityFor = resource: let
    name = lib.removePrefix "service:" resource;
    transactionId = "${projectionId}--${name}";
  in {
    inherit name transactionId;
    jobId = "${transactionId}-cutover-activate-target";
    holdEpoch = "${name}:target-pre-cutover";
  };
  desiredFor = state: generation: projectionDigest: resource: let
    identity = identityFor resource;
  in {
    inherit state generation;
    projectionId = projectionId;
    intentDigest = intentDigest;
    phase =
      if state == "active"
      then "cutover"
      else "prepared";
    projectionDigest = projectionDigest;
    holdEpoch = identity.holdEpoch;
    transactionId = identity.transactionId;
    activationJobId =
      if state == "active"
      then identity.jobId
      else null;
    activationRequirementKind = "prepared_receipt";
    activationRequirementDigest = requirementDigest;
  };
  activeManifest = pkgs.writeText "phase-projection-active.json" (builtins.toJSON {
    schema_version = 1;
    resources =
      map (resource: let
        desired = desiredFor "active" 2 activeProjectionDigest resource;
      in {
        id = resource;
        state = desired.state;
        projection_id = desired.projectionId;
        intent_digest = desired.intentDigest;
        phase = desired.phase;
        projection_digest = desired.projectionDigest;
        generation = desired.generation;
        hold_epoch = desired.holdEpoch;
        transaction_id = desired.transactionId;
        activation_job_id = desired.activationJobId;
        activation_requirement_kind = desired.activationRequirementKind;
        activation_requirement_digest = desired.activationRequirementDigest;
      })
      resources;
  });
  emptyManifest = pkgs.writeText "phase-projection-empty.json" (builtins.toJSON {
    schema_version = 1;
    resources = [];
  });
  projectionBinding = builtins.toJSON {
    intent_digest = intentDigest;
    projection_digest = activeProjectionDigest;
    generation = 2;
    activation_requirement_digest = requirementDigest;
  };
  # The previous oneshot can be started by any new manager after an idle scan.
  oldWaiter = pkgs.writeText "az-agent-holds-ready.service" ''
    [Service]
    Type=oneshot
    RemainAfterExit=yes
    ExecStart=${pkgs.writeShellScript "legacy-waiter" ''
      while [ ! -e /run/az/agent-ready/legacy ]; do
        ${pkgs.coreutils}/bin/sleep 0.1
      done
    ''}
  '';
  materialize = resource: let
    identity = identityFor resource;
    binding = builtins.toJSON ((builtins.fromJSON projectionBinding)
      // {
        hold_epoch = identity.holdEpoch;
      });
  in
    pkgs.writeShellScript "materialize-${identity.name}-activation" ''
      exec az-agent --json job _materialize \
        --job-id ${lib.escapeShellArg identity.jobId} \
        --transaction ${lib.escapeShellArg identity.transactionId} \
        --resource ${lib.escapeShellArg resource} \
        --projection ${lib.escapeShellArg binding} \
        --operation activate
    '';
in
  pkgs.testers.runNixOSTest {
    name = "az-agent-phase-projection-mixed-issuers";

    nodes.machine = {
      config,
      pkgs,
      ...
    }: {
      imports = [../.];

      services.abird.az-agent = {
        enable = true;
        package = pkgs.az-agent;
        manageHostResource = false;
        desiredResourceStates =
          lib.genAttrs resources (
            desiredFor "held" 1 heldProjectionDigest
          )
          // {
            ${userHeldResource} = desiredFor "held" 1 heldProjectionDigest userHeldResource;
          };
        services = {
          ingress.units = [{unit = "ingress.service";}];
          automatic.units = [
            {
              scope = "user";
              user = "operator";
              unit = "automatic.service";
            }
          ];
          deploy-first.units = [{unit = "deploy-first.service";}];
          controller-first.units = [{unit = "controller-first.service";}];
          deferred.units = [{unit = "deferred.service";}];
          user-held.units = [
            {
              scope = "user";
              user = "operator";
              unit = "user-held.service";
            }
          ];
        };
      };

      systemd.services = {
        ingress = {
          wantedBy = ["multi-user.target"];
          serviceConfig.ExecStart = "${pkgs.coreutils}/bin/sleep infinity";
        };
        deploy-first.serviceConfig = {
          Type = "simple";
          ExecStart = "${pkgs.coreutils}/bin/sleep infinity";
        };
        controller-first.serviceConfig = {
          Type = "simple";
          ExecStart = "${pkgs.coreutils}/bin/sleep infinity";
        };
        deferred.serviceConfig = {
          Type = "simple";
          ExecStart = "${pkgs.coreutils}/bin/sleep infinity";
        };
      };
      systemd.user.services = {
        automatic = {
          wantedBy = ["default.target"];
          # The proof tests deliberately request six starts in quick succession.
          unitConfig = {
            ConditionUser = "operator";
            StartLimitBurst = 10;
          };
          serviceConfig.ExecStart = "${pkgs.coreutils}/bin/sleep infinity";
        };
        user-held = {
          wantedBy = ["default.target"];
          serviceConfig = {
            Type = "simple";
            ExecStart = "${pkgs.coreutils}/bin/sleep infinity";
          };
        };
        user-held-child = {
          unitConfig.PartOf = ["user-held.service"];
          serviceConfig = {
            Type = "simple";
            ExecStart = "${pkgs.coreutils}/bin/sleep infinity";
            Restart = "always";
          };
        };
      };

      users.users.operator = {
        isNormalUser = true;
        uid = 1000;
        linger = true;
      };

      users.users.late = {
        isNormalUser = true;
        uid = 1001;
      };

      specialisation.changed.configuration = {
        services.abird.az-agent.package = lib.mkForce (pkgs.symlinkJoin {
          name = "az-agent-successor";
          paths = [pkgs.az-agent];
        });
        # Force a new manager to request its default graph during the closed
        # interval, not just before or after switch-to-configuration.
        system.activationScripts = {
          etc.deps = ["login-during-switch"];
          login-during-switch = {
            deps = ["az-agent-invalidate"];
            text = ''
              (
                set -eu
                test -s /run/az/agent-ready/pending
                ctl=${pkgs.systemd}/bin/systemctl
                "$ctl" restart user@1000.service
                userctl() {
                  ${pkgs.util-linux}/bin/runuser -u operator -- ${pkgs.coreutils}/bin/env \
                    XDG_RUNTIME_DIR=/run/user/1000 "$ctl" --user "$@"
                }
                userctl start default.target
                userctl show -p Result --value automatic.service | ${pkgs.gnugrep}/bin/grep -Fx exec-condition
              )
            '';
          };
        };
      };

      environment.systemPackages = [
        pkgs.jq
        (pkgs.writeShellScriptBin "check-handoff" config.system.preSwitchChecks.az-agent-unit-handoff)
      ];
      system.stateVersion = "26.05";
    };

    nodes.relocation = {
      imports = [../.];
      services.abird.az-agent = {
        enable = true;
        package = pkgs.az-agent;
        stateDirectory = legacyState;
      };
      specialisation.canonical.configuration.services.abird.az-agent.stateDirectory = lib.mkForce canonicalState;
      specialisation.refused.configuration = {
        services.abird.az-agent.stateDirectory = lib.mkForce canonicalState;
        system.preSwitchChecks.reject = ''
          if [[ -d ${canonicalState} && ! -e ${legacyState} ]]; then
            echo 'refused after rename' >&2
            exit 1
          fi
        '';
      };
      nix.enable = true;
      nix.settings.substituters = lib.mkForce [];
      virtualisation = {
        writableStore = true;
        restrictNetwork = true;
        vlans = [];
      };
      # Direct-boot VM: observe the profile at loader refresh without installing GRUB.
      boot.loader.external = {
        enable = true;
        installHook = pkgs.writeShellScript "record-boot-profile" ''
          ${pkgs.coreutils}/bin/readlink -e /nix/var/nix/profiles/system > /run/boot-profile
        '';
      };
      environment.systemPackages = [pkgs.az-cli pkgs.jq];
      system.stateVersion = "26.05";
    };

    testScript = ''
      relocation.start()
      with subtest("idle agent relocation refuses an ordinary switch and a busy store"):
          relocation.wait_for_unit("multi-user.target")
          legacy, canonical = "${legacyState}", "${canonicalState}"
          base = relocation.succeed("readlink -e /run/current-system").strip()
          target = relocation.succeed("readlink -e /run/booted-system/specialisation/canonical").strip()
          profile = "/nix/var/nix/profiles/system"
          idle = "az-agent --json status | jq -e '.result | .holds == 0 and .jobs.total == 0'"
          relocation.succeed(f"nix-env -p {profile} --set {base}", "az-agent _reconcile jobs", idle)
          relocation.fail("command -v az-agent-relocate")

          def state_identity(root: str) -> str:
              return relocation.succeed(f"stat -c %d:%i {root} {root}/state.lock {root}/jobs/jobs.lock {root}/jobs/execution.lock")

          initial = state_identity(legacy)

          def expect_idle(system: str, state: str, absent: str) -> None:
              for worker in ["az-agent-jobs", "az-agent-desired-resource-states"]:
                  relocation.succeed(f"systemctl is-active {worker}.path")
                  relocation.wait_until_succeeds(f"systemctl show -p ActiveState --value {worker}.service | grep -Fx inactive", timeout=30)
              relocation.succeed(
                  f"test /run/current-system -ef {system} && test {profile} -ef {system}",
                  f"grep -Fx {state} /etc/az/agent/state-directory",
                  "systemctl is-active az-agent-holds.service",
                  idle,
                  f"test ! -e {absent} && test ! -L {absent}",
              )
              assert state_identity(state) == initial

          assert "AZ state binding conflicts" in relocation.fail(f"{target}/bin/switch-to-configuration switch 2>&1", timeout=90)
          expect_idle(base, legacy, canonical)
          blocked = relocation.fail(f"flock -n -o {legacy}/jobs/jobs.lock az agent relocate {target} 2>&1", timeout=30)
          assert "cannot exclude agent writer" in blocked
          expect_idle(base, legacy, canonical)

      with subtest("a failed switch returns the tree and watchers to the predecessor"):
          failure = relocation.fail("umask 077; az agent relocate /run/booted-system/specialisation/refused 2>&1", timeout=90)
          assert "refused after rename" in failure, failure
          relocation.succeed("stat -c %a /var/lib/az | grep -Fx 755")
          expect_idle(base, legacy, canonical)

      with subtest("relocate the same store and refresh the system profile in both directions"):
          for system, state, absent in [(target, canonical, legacy), (base, legacy, canonical)]:
              command = f"az agent relocate {system}"
              if system == target:
                  command += f" --json | jq -e '.state_directory == \"{state}\" and .agent.jobs.total == 0'"
              relocation.succeed(command, timeout=120)
              stale = base if system == target else target
              relocation.fail(f"{stale}/sw/bin/az-agent status")
              expect_idle(system, state, absent)
              relocation.succeed(f"grep -Fx {system} /run/boot-profile")
      relocation.shutdown()

      machine.start()
      machine.wait_for_unit("multi-user.target")
      machine.wait_for_unit("az-agent-holds.service")
      machine.succeed("systemctl is-active az-agent-holds.service")
      machine.succeed("systemctl show -p Result --value az-agent-desired-resource-states.service | grep -Fx success")
      machine.succeed("systemctl show -p ExecMainStartTimestampMonotonic --value az-agent-desired-resource-states.service | grep -E '^[1-9][0-9]*$'")
      machine.wait_for_unit("user@1000.service")
      ctl = "systemctl --user -M operator@"
      proof = "/run/az/agent-ready"
      with subtest("a late login can still start the old waiter; reject before mutation"):
          machine.succeed("check-handoff")
          old = "/etc/systemd/user/az-agent-holds-ready.service"
          machine.succeed("cp -a /etc/systemd/user/. /run/old-user && mount --bind /run/old-user /etc/systemd/user")
          machine.succeed(f"cp ${oldWaiter} {old}")
          assert "polling readiness predecessor" in machine.fail("check-handoff 2>&1")
          machine.succeed(f"{ctl} daemon-reload && systemctl start user@1001.service")
          for manager in [ctl, "systemctl --user -M late@"]:
              machine.wait_until_succeeds(f"{manager} --no-block start az-agent-holds-ready.service", timeout=10)
              machine.wait_until_succeeds(f"{manager} show -p MainPID --value az-agent-holds-ready.service | grep -E '^[1-9]'", timeout=10)
          before = machine.succeed("readlink -e /run/current-system")
          assert "polling readiness predecessor" in machine.fail("timeout 20 /run/booted-system/specialisation/changed/bin/switch-to-configuration test 2>&1")
          assert machine.succeed("readlink -e /run/current-system") == before
          for manager in [ctl, "systemctl --user -M late@"]:
              machine.succeed(f"{manager} show -p ActiveState --value az-agent-holds-ready.service | grep -Fx activating")
              machine.succeed(f"{manager} stop az-agent-holds-ready.service")
          # A stopped manager still listed by logind breaks the next user activation.
          machine.succeed(f"loginctl terminate-user late && umount /etc/systemd/user && {ctl} daemon-reload && check-handoff")
          machine.wait_until_succeeds("! loginctl show-user late", timeout=30)
      with subtest("manager-first startup, missing and stale proof, agent-only restart"):
          machine.wait_for_unit("automatic.service", "operator", timeout=30)
          machine.wait_for_unit("ingress.service")
          pid = machine.succeed("systemctl show --value -p MainPID ingress.service")
          machine.succeed(f"{ctl} stop automatic.service")
          machine.succeed("systemctl restart az-agent-holds.service")
          machine.fail(f"{ctl} is-active automatic.service")
          machine.succeed(f"mv {proof}/ready {proof}/previous")
          machine.succeed(f"timeout 5 {ctl} start automatic.service")
          machine.fail(f"{ctl} is-active automatic.service")
          machine.succeed("systemctl restart az-agent-holds.service")
          machine.wait_until_succeeds(f"{ctl} is-active automatic.service", timeout=10)
          machine.succeed(f"{ctl} stop automatic.service")
          machine.succeed(f"mv -Tf {proof}/previous {proof}/ready")
          machine.succeed(f"timeout 5 {ctl} start automatic.service")
          machine.fail(f"{ctl} is-active automatic.service")
          machine.succeed("systemctl restart az-agent-holds.service")
          assert machine.succeed("systemctl show --value -p MainPID ingress.service") == pid
          machine.succeed(f"{ctl} is-active az-agent-missed-starts-1000.path")
          machine.wait_until_succeeds(f"{ctl} is-active automatic.service", timeout=10)
          machine.succeed("systemctl restart user@1000.service")
          machine.wait_for_unit("automatic.service", "operator", timeout=30)
      with subtest("same executable cannot publish across a pending /etc transition"):
          producer = "/etc/az/agent/reconcile-holds"
          machine.succeed(f"{ctl} stop automatic.service && readlink -e {producer} >{proof}/pending")
          machine.succeed(f"timeout 5 {ctl} start automatic.service")
          machine.fail(f"{ctl} is-active automatic.service")
          machine.succeed(f"rm {proof}/ready")
          machine.fail(producer)
          machine.succeed(f"test -s {proof}/pending && test ! -e {proof}/ready")
          machine.succeed(f"{producer} --activation && test ! -e {proof}/pending")
          machine.fail(f"{producer} --activation")
          machine.wait_until_succeeds(f"{ctl} is-active automatic.service", timeout=10)
      with subtest("producer replacement, login during switch, and reversal"):
          original = machine.succeed(f"cat {proof}/ready")
          machine.succeed(f"ln {proof}/ready /run/original-ready")
          for generation in ["/run/booted-system/specialisation/changed", "/run/booted-system"]:
              machine.succeed(f"{generation}/bin/switch-to-configuration test", timeout=90)
              machine.succeed(f"test {proof}/current -ef {proof}/ready && ! test {proof}/ready -ef /run/original-ready")
              assert (machine.succeed(f"cat {proof}/ready") == original) == (generation == "/run/booted-system")
              machine.wait_until_succeeds(f"{ctl} is-active automatic.service", timeout=15)
              machine.fail(f"{ctl} is-active user-held.service")
              assert machine.succeed("systemctl show --value -p MainPID ingress.service") == pid
      machine.succeed("systemctl --user -M operator@ start user-held.service")
      machine.fail("systemctl --user -M operator@ is-active user-held.service")

      # A generated runtime child that starts outside the public wrapper is
      # still part of its systemd ownership closure. Hold enforcement must name
      # the child in the explicit stop transaction so Restart=always cannot
      # bring it back.
      machine.succeed("systemctl --user -M operator@ start user-held-child.service")
      machine.succeed("systemctl --user -M operator@ is-active user-held-child.service")
      machine.succeed("az-agent --json _reconcile hold apply --resource service:user-held | jq -e '.result.count == 1'")
      machine.fail("systemctl --user -M operator@ is-active user-held-child.service")
      machine.sleep(2)
      machine.fail("systemctl --user -M operator@ is-active user-held-child.service")

      for unit in ["deploy-first.service", "controller-first.service", "deferred.service"]:
          machine.succeed(f"systemctl start {unit}")
          machine.fail(f"systemctl is-active {unit}")

      # Controller-first: submit and execute the canonical job before deploy
      # desired-state reconciliation sees the active generation.
      machine.succeed("${materialize "service:controller-first"} | jq -e '.result.spec' > /tmp/controller-first.json")
      machine.succeed("az-agent --json job submit --spec /tmp/controller-first.json | jq -e '.result.job.status == \"succeeded\"'")
      machine.wait_for_unit("controller-first.service")

      # A prior failed activation with the same canonical ID but an obsolete
      # immutable readiness contract blocks only this exact service resource.
      # It must never block the host generation or activate from the stale job.
      machine.succeed("${materialize "service:deferred"} | jq -e '.result.spec | .readiness = [{\"type\":\"path\",\"path\":\"/run/never-ready\"}]' > /tmp/deferred-obsolete.json")
      machine.succeed("az-agent --json job submit --spec /tmp/deferred-obsolete.json | jq -e '.result.job.status == \"failed\"'")
      machine.fail("systemctl is-active deferred.service")

      # The deploy reconciler adopts the controller-first job, creates the
      # deploy-first job, and safely defers only the conflicted service.
      machine.succeed("az-agent --json _reconcile desired-resource-states --manifest ${activeManifest} --convergence-mode defer-held | jq -e '.result.count == 3 and ([.result.resources[] | select(.outcome == \"deferred_held\") | .resource] == [\"service:deferred\"])'")
      machine.wait_for_unit("deploy-first.service")

      # Controller-after-deploy submits the identical deploy-first spec and
      # attaches to its already-succeeded record.
      machine.succeed("${materialize "service:deploy-first"} | jq -e '.result.spec' > /tmp/deploy-first.json")
      machine.succeed("az-agent --json job submit --spec /tmp/deploy-first.json | jq -e '.result.changed == false and .result.job.status == \"succeeded\"'")

      for job in [
          "move-vm--deploy-first-cutover-activate-target",
          "move-vm--controller-first-cutover-activate-target",
      ]:
          machine.succeed(f"az-agent --json job show --job-id {job} | jq -e '.result.status == \"succeeded\" and .result.attempts == 1'")

      machine.succeed("systemctl is-active deploy-first.service controller-first.service")
      machine.fail("systemctl is-active deferred.service")
      machine.succeed("az-agent --json status | jq -e '.result.deferred_resources.count == 1 and .result.deferred_resources.resources[0].resource == \"service:deferred\" and .result.deferred_resources.resources[0].isolated == true'")
      machine.succeed("az-agent --json job show --job-id move-vm--deferred-cutover-activate-target | jq -e '.result.status == \"failed\" and .result.attempts == 1'")

      # An automatic rollback may not interpret omitted authority as closeout:
      # the current durable hold and deferral must remain unchanged.
      machine.fail("az-agent _reconcile desired-resource-states --manifest ${emptyManifest} --preflight-only --require-complete-authority --convergence-mode defer-held")
      machine.fail("systemctl is-active deferred.service")
      machine.succeed("az-agent --json status | jq -e '.result.holds >= 1 and .result.deferred_resources.count == 1 and .result.deferred_resources.resources[0].resource == \"service:deferred\"'")

      # When closeout removes a resource from desired-state authority, its
      # former deferral is no longer actionable isolation evidence.
      machine.succeed("az-agent --json _reconcile desired-resource-states --manifest ${emptyManifest} --convergence-mode defer-held | jq -e '.result.count == 0 and .result.cleared_deferrals.count == 1 and .result.cleared_deferrals.resources == [\"service:deferred\"]'")
      machine.succeed("az-agent --json status | jq -e '.result.deferred_resources.count == 0'")
    '';
  }
