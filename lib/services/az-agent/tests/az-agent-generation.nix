{pkgs}: let
  lib = pkgs.lib;
  root = "/tmp/agent-generation-boundary-test";
  agent = pkgs.writeShellScriptBin "az-agent" ''
    export AZ_AGENT_STATE_DIR=${root}/state
    exec ${pkgs.az-agent}/bin/az-agent "$@"
  '';
  toolArgs = {
    inherit pkgs agent;
    hasDeclaredState = false;
    host = "fixture";
    stateDirectory = "${root}/state";
    systemStateDirectories = ["${root}/default-state" "${root}/canonical-state"];
    backupRoot = "${root}/backups";
    runtimeDirectories = ["${root}/runtime"];
    configurationDirectories = ["${root}/live-config" "${root}/retired-config"];
  };
  tools = import ../admission-tools.nix toolArgs;
  checkState = fileSystems:
    pkgs.writeShellScript "check-agent-state" (builtins.replaceStrings
      ["/run/current-system"]
      ["$PWD/$1"]
      (import ../../support/state-binding-check.nix {
        inherit lib pkgs fileSystems;
        role = "agent";
        selected = "${root}/az/agent";
        canonical = "${root}/az/agent";
        legacy = "${root}/default-state";
        user = "root";
      }));
  inaccessibleTools = import ../admission-tools.nix (toolArgs // {stateDirectory = "${root}/inaccessible/state";});
  declaredTools = import ../admission-tools.nix (toolArgs // {hasDeclaredState = true;});
  registry = pkgs.writeText "generation-boundary-registry.json" (builtins.toJSON {
    schema_version = 1;
    deferred_boot_version = 1;
    domains = [
      {
        name = "serviceMoves";
        schema_version = 1;
        adapter = "stateful-service-placement";
        program = lib.getExe tools.statefulServicePlacement;
        authority_paths = ["service-placement-contract.json" "desired-resource-states.json" "resources.json"];
      }
    ];
  });
  placement = pkgs.writeText "generation-boundary-placement.json" (builtins.toJSON {
    schema_version = 3;
    predecessors = {
      "1".scope_aliases = {};
      "2".scope_aliases = {};
    };
    placements.fixture.database = {
      migration_kind = "stateful";
      role = "data";
    };
    moves = {};
  });
  resources = pkgs.writeText "generation-boundary-resources.json" (builtins.toJSON {
    schema_version = 1;
    backup_root = toolArgs.backupRoot;
    configuration_revision = "before";
    rsync_program = "${pkgs.rsync}/bin/rsync";
    tar_program = "${pkgs.gnutar}/bin/tar";
    resources = [];
  });
  desired = pkgs.writeText "generation-boundary-desired.json" (builtins.toJSON {
    schema_version = 1;
    resources = [];
  });
in
  assert lib.all (stateDirectory:
    !(builtins.tryEval (import ../admission-tools.nix (toolArgs // {stateDirectory = stateDirectory;}))).success)
  ["/" "relative" "/state/../outside" "/state//bad" "/state/.git" "/state\n"];
    pkgs.runCommand "az-agent-generation-test" {
      nativeBuildInputs = [pkgs.jq pkgs.coreutils pkgs.findutils];
      PREFLIGHT = lib.getExe tools.generation;
    } ''
      mkdir ${root}
      cd ${root}
      mkdir -p legacy/etc legacy/sw/bin modern/etc/az/agent
      printf 'pre-agent OS\n' >legacy/etc/nixos-version
      ln -s ${pkgs.runtimeShell} legacy/sw/bin/sh
      printf '%s' ${root}/state >modern/etc/az/agent/state-directory
      cp ${registry} modern/etc/az/agent/generation-admission-registry.json
      cp ${placement} modern/etc/az/agent/service-placement-contract.json
      cp ${resources} modern/etc/az/agent/resources.json
      cp ${desired} modern/etc/az/agent/desired-resource-states.json
      chmod u+w modern/etc/az/agent/*.json

      admit() {
        AZ_AGENT_CURRENT_SYSTEM="$PWD/$1" "$PREFLIGHT" --json "$PWD/$2" "$3" "$4"
      }
      reject() {
        local expected="$1" status
        shift
        if admit "$@" >rejected.out 2>rejected.err; then
          echo "unexpected admission: $*" >&2
          exit 1
        else
          status=$?
        fi
        test "$status" -lt 124
        grep -F -- "$expected" rejected.err
      }

      # First install can create an absent root; losing an installed root cannot.
      ${checkState {}} legacy
      test ! -e az
      if ${checkState {}} modern; then exit 1; fi
      # An existing directory is not a mounted filesystem.
      if ${checkState {data.mountPoint = root;}} legacy; then exit 1; fi

      # Real dispatcher, adapter and agent. A nonempty predecessor is not a new OS.
      for action in switch test dry-activate; do
        admit legacy modern "$action" normal | jq -e '
          .result.mode == "normal" and .result.deferred_resources.count == 0
          and all(.result.domains[0].authority[];
            .current_sha256 == null and (.incoming_sha256 | test("^[0-9a-f]{64}$")))'
        admit modern legacy "$action" rollback | jq -e '
          .result.mode == "rollback" and .result.domains[0].transition == "removed"
          and all(.result.domains[0].authority[];
            .incoming_sha256 == null and (.current_sha256 | test("^[0-9a-f]{64}$")))'
      done
      test ! -e state
      test ! -e default-state
      test ! -e canonical-state
      test ! -e runtime
      test ! -e live-config
      reject 'missing the projection admission registry' modern legacy switch normal
      reject 'boot activation cannot guarantee projection admission' legacy modern boot normal
      reject 'boot activation cannot guarantee agent-free admission' modern legacy boot rollback

      # Physical promotion is followed by a bootloader-only refresh.
      saved_preflight="$PREFLIGHT"
      substitute "$PREFLIGHT" ./refresh \
        --replace-fail /run/current-system "$PWD/running" \
        --replace-fail /nix/var/nix/profiles/system "$PWD/profile"
      chmod +x ./refresh
      PREFLIGHT="$PWD/refresh"
      ln -s modern running
      ln -s legacy profile
      reject 'boot activation cannot guarantee projection admission' modern modern boot normal
      ln -sfn modern profile
      admit modern modern boot normal | jq -e '.result.checks | length == 2'

      # Deferred OS upgrade, both sides of profile promotion. The registered
      # projection is idle even when the revision and copy tools change.
      cp -a modern upgrade
      candidate=upgrade/etc/az/agent
      mkdir -p state/jobs
      touch state/jobs/execution.lock
      jq '.configuration_revision = "after" | .tar_program = "${pkgs.busybox}/bin/tar"' ${resources} >"$candidate/resources.json"
      admit modern upgrade boot normal | jq -e '.result.domains[0].deferred_boot_safe == true'

      # Before boot proofs the running dispatcher forwarded the environment
      # and returned the incoming adapter's full result. No candidate launcher.
      (
        current_system=$PWD/running
        system_path=$PWD/upgrade
        goal=boot
        admission_mode=normal
        mkdir -p modern/sw/bin
        ln -s ${lib.getExe pkgs.jq} modern/sw/bin/jq
        current_generation_preflight=$PWD/modern/sw/bin/az-agent-generation-preflight
        substitute "$PREFLIGHT" "$current_generation_preflight" \
          --replace-fail 'unset AZ_AGENT_DEFERRED_BOOT' ':'
        chmod +x "$current_generation_preflight"
        for dir in modern upgrade; do printf '%064d' 1 >"$dir/etc/az/agent/authority"; done
        registry=modern/etc/az/agent/generation-admission-registry.json
        jq 'del(.deferred_boot_version)' ${registry} >"$registry"
        substitute ${../../../../pkgs/az-cli/src/fleet/generation-admission.bash} ./fleet-admit \
          --replace-fail /nix/var/nix/profiles/system "$PWD/profile"
        source ./fleet-admit
        # A successful dispatcher without proof is insufficient.
        printf '#!${pkgs.runtimeShell}\necho {}\n' >"$current_generation_preflight"
        if (source ./fleet-admit); then exit 1; fi
        rm -r modern/sw
        cp ${registry} "$registry"
      )
      ln -sfn upgrade profile
      admit modern upgrade boot normal >/dev/null
      ln -sfn modern profile
      reject 'boot activation cannot guarantee projection admission' modern upgrade boot rollback
      touch state/jobs/pending.json
      reject 'retained host-agent state' modern upgrade boot normal
      rm state/jobs/pending.json state/jobs/execution.lock
      jq '.backup_root += "-moved"' ${resources} >"$candidate/resources.json"
      reject 'deferred boot requires unchanged' modern upgrade boot normal
      cp ${resources} "$candidate/resources.json"
      jq '.placements.fixture.database.role = "other"' ${placement} >"$candidate/service-placement-contract.json"
      reject 'stateful service placement admission failed' modern upgrade boot normal
      jq '.moves.active = {}' ${placement} >"$candidate/service-placement-contract.json"
      reject 'deferred boot requires unchanged' modern upgrade boot normal
      cp ${placement} "$candidate/service-placement-contract.json"
      jq '.resources += [{id: "service:db"}]' ${desired} >"$candidate/desired-resource-states.json"
      reject 'deferred boot requires unchanged' modern upgrade boot normal
      cp ${desired} "$candidate/desired-resource-states.json"
      reject 'boot activation cannot guarantee projection admission' legacy modern boot normal
      ln -sfn legacy running
      reject 'boot activation cannot guarantee projection admission' modern modern boot normal
      reject 'boot activation cannot guarantee projection admission' legacy modern boot normal
      PREFLIGHT="$saved_preflight"

      # Even byte-identical or dangling retired views veto both directions.
      cp -a modern dual
      retired=dual/etc/abird-host-agent
      cp -a dual/etc/az/agent "$retired"
      reject 'retired agent configuration' dual modern switch normal
      reject 'retired agent configuration' modern dual switch rollback
      mv "$retired" saved-view
      ln -s /missing-view "$retired"
      reject 'retired agent configuration' dual modern switch normal
      reject 'retired agent configuration' modern dual switch rollback

      cp -a modern bootstrap
      retired=bootstrap/etc/az/agent/declared-holds
      mkdir "$retired"
      touch "$retired/hold"
      reject 'retired agent configuration' bootstrap modern switch normal
      reject 'retired agent configuration' modern bootstrap switch rollback
      mv "$retired" saved-declarations
      ln -s /missing-declarations "$retired"
      reject 'retired agent configuration' modern bootstrap switch normal

      # Empty hold reconciliation and job listing leave both store mutexes.
      ${agent}/bin/az-agent --resource-manifest modern/etc/az/agent/resources.json \
        _reconcile hold apply
      test -f state/state.lock
      test ! -s state/state.lock
      ${agent}/bin/az-agent --resource-manifest modern/etc/az/agent/resources.json job list
      test -f state/jobs/jobs.lock
      test ! -s state/jobs/jobs.lock
      admit legacy modern switch normal >/dev/null
      admit modern legacy switch rollback >/dev/null

      # Directory, helper and unit evidence forbids pretending an agent was absent.
      for evidence in etc/az/agent sw/bin/az-agent etc/systemd/system/az-agent-holds.service \
        etc/abird-host-agent.json \
        sw/bin/abird-host-agent sw/bin/.abird-host-agent-wrapped \
        sw/bin/abird-host-agent-generation-preflight \
        sw/bin/abird-host-agent-projection-preflight \
        etc/systemd/system/abird-host-agent-holds.service; do
        for shape in file directory dangling; do
          cp -a legacy broken
          mkdir -p "broken/$(dirname "$evidence")"
          case "$shape" in
            file) touch "broken/$evidence" ;;
            directory) mkdir "broken/$evidence" ;;
            dangling) ln -s /missing-agent-evidence "broken/$evidence" ;;
          esac
          reject 'missing current authority' broken modern switch normal
          reject 'missing incoming authority' modern broken switch rollback
          rm -r broken
        done
      done

      # Partial documents and registered empty/corrupt authority retain the old rules.
      for document in resources.json desired-resource-states.json service-placement-contract.json; do
        cp -a legacy partial
        mkdir -p partial/etc/az/agent
        cp "modern/etc/az/agent/$document" "partial/etc/az/agent/$document"
        reject 'missing current authority' partial modern switch normal
        reject 'missing incoming authority' modern partial switch rollback
        rm -r partial
      done
      cp -a modern broken
      rm broken/etc/az/agent/service-placement-contract.json
      reject 'missing current authority' broken modern switch normal
      rm -r broken
      for shape in directory dangling fifo; do
        cp -a modern broken
        rm broken/etc/az/agent/generation-admission-registry.json
        case "$shape" in
          directory) mkdir broken/etc/az/agent/generation-admission-registry.json ;;
          dangling) ln -s /missing-registry broken/etc/az/agent/generation-admission-registry.json ;;
          fifo) mkfifo broken/etc/az/agent/generation-admission-registry.json ;;
        esac
        reject 'invalid projection admission registry file' broken modern switch normal
        reject 'invalid projection admission registry file' modern broken switch rollback
        rm -r broken
      done
      ln -s /missing-current broken
      reject 'current generation is unavailable' broken modern switch normal
      rm broken
      touch broken
      reject 'current generation is unavailable' broken modern switch normal
      rm broken
      reject 'missing incoming authority' modern nonexistent switch rollback

      # Every retained artifact, including unknown future state, blocks both edges.
      for evidence in state/holds/hold.json state/desired-resource-state-receipts/receipt.json \
        state/desired-resource-state-deferrals/deferral.json state/activation-authorizations/token \
        state/declaration-releases/release.json state/jobs/job.json state/jobs/execution.lock state/.future-state \
        default-state/holds/hold.json canonical-state/holds/hold.json \
        canonical-state/backups/archive backups/snapshot runtime/broker/token; do
        mkdir -p "$(dirname "$evidence")"
        printf 'retained; deliberately not parsed\n' >"$evidence"
        reject 'retained host-agent state' legacy modern switch normal
        reject 'retained host-agent state' modern legacy switch rollback
        rm "$evidence"
      done
      for shape in file dangling fifo; do
        case "$shape" in
          file) touch state/unknown ;;
          dangling) ln -s /missing-state state/unknown ;;
          fifo) mkfifo state/unknown ;;
        esac
        reject 'retained host-agent state' legacy modern switch normal
        reject 'retained host-agent state' modern legacy switch rollback
        rm state/unknown
      done
      printf 'not a mutex\n' >state/state.lock
      reject 'retained host-agent state' legacy modern switch normal
      reject 'retained host-agent state' modern legacy switch rollback
      : >state/state.lock
      ln state/state.lock aliased-lock
      reject 'retained host-agent state' legacy modern switch normal
      rm aliased-lock
      mv state real-state
      ln -s real-state state
      reject 'retained host-agent state' legacy modern switch normal
      reject 'retained host-agent state' modern legacy switch rollback
      rm state
      mv real-state state

      # An inaccessible ancestor is not an absent state directory (sandbox uid).
      test "$(id -u)" != 0
      mkdir inaccessible
      chmod 000 inaccessible
      saved_preflight="$PREFLIGHT"
      PREFLIGHT=${lib.getExe inaccessibleTools.generation}
      reject 'inspect host-agent directory' legacy modern switch normal
      reject 'inspect host-agent directory' modern legacy switch rollback
      chmod 700 inaccessible
      rmdir inaccessible
      ln -s /missing-state-parent inaccessible
      reject 'inspect host-agent directory' legacy modern switch normal
      reject 'inspect host-agent directory' modern legacy switch rollback
      rm inaccessible
      PREFLIGHT="$saved_preflight"

      for config in live-config retired-config; do
        mkdir "$config"
        ln -s /missing-live-manifest "$config/resources.json"
        reject 'retained host-agent state' legacy modern switch normal
        rm "$config/resources.json"
      done

      # The reverse proof runs BEFORE first installation, not just during rollback.
      for kind in desired moves; do
        cp -a modern active
        case "$kind" in
          desired)
            jq '.resources = [{id: "service:database"}]' ${desired} \
              >active/etc/az/agent/desired-resource-states.json
            reason='empty desired resource authority'
            ;;
          moves)
            jq '.moves.example = {}' ${placement} >active/etc/az/agent/service-placement-contract.json
            reason='pre-agent rollback refuses service moves'
            ;;
        esac
        reject "$reason" legacy active switch normal
        grep -F 'rejected rollback to its unregistered predecessor' rejected.err
        reject "$reason" active legacy switch rollback
        rm -r active
      done

      cp -a modern invalid-resources
      jq '.schema_version = 999' ${resources} >invalid-resources/etc/az/agent/resources.json
      reject 'unsupported resource manifest schema version' legacy invalid-resources switch normal
      grep -F 'rejected rollback to its unregistered predecessor' rejected.err
      reject 'unsupported resource manifest schema version' invalid-resources legacy switch rollback

      # Nix declaration facts protect enrollment even without any domain adapters.
      cp -a modern no-domains
      jq '.domains = []' ${registry} >no-domains/etc/az/agent/generation-admission-registry.json
      saved_preflight="$PREFLIGHT"
      PREFLIGHT=${lib.getExe declaredTools.generation}
      reject 'agent-free transition refuses desired resource states' legacy no-domains switch normal
      reject 'agent-free transition refuses desired resource states' no-domains legacy switch rollback
      PREFLIGHT="$saved_preflight"
      reject 'boot activation cannot guarantee agent-free admission' legacy no-domains boot normal
      reject 'boot activation cannot guarantee agent-free admission' no-domains legacy boot rollback
      admit legacy no-domains switch normal >/dev/null
      admit no-domains legacy switch rollback >/dev/null

      # Registered domains still cannot disappear via a normal empty-registry target.
      cp -a modern removed
      jq '.domains = []' ${registry} >removed/etc/az/agent/generation-admission-registry.json
      reject 'durable lifecycle tombstones' modern removed switch normal
      admit modern modern switch normal >/dev/null
      admit legacy modern switch normal >/dev/null
      admit modern legacy switch rollback >/dev/null

      mkdir "$out"
      printf '%s\n' 'Pre-agent install/rollback and retained-authority regressions passed.' >"$out/result"
    ''
