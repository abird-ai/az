args @ {
  config,
  lib,
  pkgs,
  ...
}: let
  cfg = config.services.abird.az;
  canonicalState = "/var/lib/az/workflow";
  phaseProjections = args.phaseProjections or [];
  serviceMoveContract = args.serviceMoveContract or {moves = {};};
  runtimeProjectionCloseouts =
    args.runtimeProjectionCloseouts or {
      closeouts = {};
      controller_reconcile_exclusions = [];
    };
  # Projection kinds register exactly one controller adapter. Host-local kinds
  # remain in the registry with no controller command, so adding a projection
  # cannot accidentally route it through a move transaction reconciler.
  projectionAdapters = {
    move.reconcile = projection:
      lib.escapeShellArgs (
        [
          "transaction"
          "_reconcile"
          projection.projection_id
          "--expected-projection-sha256"
          projection.projection_sha256
        ]
        ++ lib.optional
        (builtins.elem projection.projection_id cfg.failedJobSupersessionProjections)
        "--supersede-failed-job"
      );
    resource_hold.reconcile = null;
  };
  projectionAdapter = projection:
    if
      projection ? intent_kind
      && builtins.isString projection.intent_kind
      && builtins.hasAttr projection.intent_kind projectionAdapters
    then builtins.getAttr projection.intent_kind projectionAdapters
    else null;
  controllerProjections = builtins.filter (projection: let
    adapter = projectionAdapter projection;
  in
    adapter
    != null
    && adapter.reconcile != null
    && !(builtins.elem projection.projection_id (
      runtimeProjectionCloseouts.controller_reconcile_exclusions
      ++ (serviceMoveContract.controller_reconcile_exclusions or [])
    )))
  cfg.phaseProjections;
  projectionIds = map (projection: projection.projection_id) cfg.phaseProjections;
  bindings = import ../support/az-bindings.nix {inherit config lib;};
  inherit (bindings) matchingRepositoryNames matchingRepositoryName matchingRepository;
  repoReadyUnit =
    if matchingRepository != null && matchingRepository.syncOnBoot
    then "nixbot-repo-${matchingRepositoryName}-ready.service"
    else null;
  publishGitSshCommand =
    if matchingRepository == null
    then null
    else
      lib.escapeShellArgs [
        "${pkgs.openssh}/bin/ssh"
        "-F"
        "/dev/null"
        "-o"
        "GlobalKnownHostsFile=/dev/null"
        "-o"
        "UserKnownHostsFile=${matchingRepository.knownHostsFile}"
        "-o"
        "StrictHostKeyChecking=yes"
        "-o"
        "BatchMode=yes"
        "-o"
        "IdentityFile=none"
        "-o"
        "IdentityAgent=SSH_AUTH_SOCK"
        "-o"
        "IdentitiesOnly=no"
      ];
  runtime = import ./runtime.nix {inherit cfg lib pkgs matchingRepository publishGitSshCommand;};
  handoff = import ../az-agent/unit-handoff.nix {
    inherit pkgs;
    systemd = config.systemd.package;
  };
  retiredWriters = suffix:
    map (kind: "abird-host-manager-${kind}-${suffix}.service") ["reconcile" "closeout"];
  writer = kind: id: value: description: arguments: let
    suffix = builtins.substring 0 16 (builtins.hashString "sha256" id);
    name = "az-${kind}-${suffix}";
    oldUnits = retiredWriters suffix;
    manifest = pkgs.writeText "${name}.json" (builtins.toJSON value);
  in
    lib.nameValuePair name {
      description = description;
      conflicts = oldUnits;
      wantedBy = ["multi-user.target"];
      wants = ["network-online.target"];
      requires = lib.optional (repoReadyUnit != null) repoReadyUnit;
      after = oldUnits ++ ["network-online.target" "nixbot.service" "systemd-tmpfiles-resetup.service"] ++ lib.optional (repoReadyUnit != null) repoReadyUnit;
      restartTriggers = [manifest];
      path = [pkgs.gitMinimal pkgs.nix];
      environment.HOME = "/var/lib/${cfg.user}";
      script = "exec ${runtime.controller} . ${arguments}";
      serviceConfig = {
        Type = "oneshot";
        User = cfg.user;
        Group = cfg.group;
        WorkingDirectory = cfg.repository;
        RemainAfterExit = true;
      };
    };
  reconcileService = projection:
    writer "reconcile" projection.projection_id projection "Reconcile exact AZ projection ${projection.projection_id}"
    ((projectionAdapter projection).reconcile projection);
  closeoutReconcileService = transactionId: closeout:
    writer "closeout" transactionId closeout "Finalize deployed AZ closeout ${transactionId}"
    (lib.escapeShellArgs ["transaction" "_close-reconcile" transactionId "--expected-projection-sha256" closeout.projection_sha256]);
  nixNativeCloseouts = lib.mapAttrs (_: move: {
    inherit (move) affected_hosts;
    # Adoption intentionally retains the inactive-side lease. Cleanup moves
    # the closeout record into stable placement state; only that clean
    # generation may run the digest-bound controller finalizer.
    controller_reconcile = false;
    decision = move.declaration.decision;
    projection_sha256 = move.projection.projection_sha256;
  }) (lib.filterAttrs (_: move: move.declaration.decision != null) serviceMoveContract.moves);
  allCloseouts = runtimeProjectionCloseouts.closeouts // nixNativeCloseouts;
  controllerCloseouts = lib.filterAttrs (_: closeout: closeout.controller_reconcile or true) allCloseouts;
  declarations = {
    enable = lib.mkEnableOption "controller-authoritative AZ reconciliation";

    package = lib.mkPackageOption pkgs "az-cli" {};

    phaseProjections = lib.mkOption {
      type = lib.types.listOf lib.types.attrs;
      default = phaseProjections;
      description = ''
        Validated phase projections injected into this controller generation.
        The reconciler consumes their exact IDs and digests; it never selects or
        infers a desired phase.
      '';
    };

    failedJobSupersessionProjections = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [];
      description = ''
        Projection IDs explicitly authorized by this controller generation to
        preserve a terminal failed host-agent job and retry the same logical
        step under the projection's current immutable policy.
      '';
    };

    repository = lib.mkOption {
      type = lib.types.str;
      default = "/var/lib/nixbot/nix";
      description = "Authoritative controller repository checkout.";
    };

    configPath = lib.mkOption {
      type = lib.types.str;
      default = "${cfg.repository}/hosts/nixbot.nix";
      description = "Repository-derived AZ inventory.";
    };

    projectionBranch = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = args.repository.inventory.config.projectionBranch or null;
      description = "Explicit authoritative repository branch for AZ projection publication.";
    };

    stateDirectory = lib.mkOption {
      type = lib.types.str;
      default = canonicalState;
      description = "Controller-owned durable workflow journal directory.";
    };

    user = lib.mkOption {
      type = lib.types.str;
      default = "nixbot";
      description = "Controller account owning repository and workflow state.";
    };

    group = lib.mkOption {
      type = lib.types.str;
      default = "nixbot";
      description = "Controller group owning workflow state.";
    };
  };
in {
  imports = [./build-controller.nix ./nix-gc ../support/az-authority.nix];
  options.services.abird.az = declarations;
  config = lib.mkIf cfg.enable {
    assertions =
      [
        {
          assertion = lib.all (p: lib.hasPrefix "/" p && !(lib.elem ".." (lib.splitString "/" p))) [cfg.repository cfg.configPath cfg.stateDirectory];
          message = "Installed az controller paths must be absolute and nontraversing";
        }
        {
          assertion = cfg.projectionBranch != null && cfg.projectionBranch != "";
          message = "services.abird.az requires an explicit projectionBranch";
        }
        {
          assertion = lib.intersectLists (map (p: p.projection_id) controllerProjections) (lib.attrNames controllerCloseouts) == [];
          message = "A projection cannot have both an active controller reconcile and closeout writer";
        }
        {
          assertion = builtins.length matchingRepositoryNames <= 1;
          message = "services.abird.az.repository matches more than one services.nixbot.repos path";
        }
        {
          assertion = lib.intersectLists (builtins.attrNames runtimeProjectionCloseouts.closeouts) (builtins.attrNames nixNativeCloseouts) == [];
          message = "runtime-only and Nix-native AZ closeouts must not share a transaction ID";
        }
        {
          assertion = builtins.length cfg.failedJobSupersessionProjections == builtins.length (lib.unique cfg.failedJobSupersessionProjections);
          message = "services.abird.az.failedJobSupersessionProjections must be unique";
        }
        {
          assertion = lib.all (projectionId: builtins.elem projectionId projectionIds) cfg.failedJobSupersessionProjections;
          message = "services.abird.az.failedJobSupersessionProjections must name active phase projections";
        }
      ]
      ++ lib.concatMap (projection: [
        {
          assertion = projection ? intent_kind && builtins.isString projection.intent_kind && projection.intent_kind != "";
          message = "services.abird.az phase projection has no non-empty intent_kind";
        }
        {
          assertion = projection ? intent_kind && builtins.isString projection.intent_kind && builtins.hasAttr projection.intent_kind projectionAdapters;
          message = "services.abird.az phase projection has no registered controller adapter";
        }
        {
          assertion = projection ? projection_id && builtins.isString projection.projection_id && projection.projection_id != "";
          message = "services.abird.az phase projection has no non-empty projection_id";
        }
        {
          assertion = projection ? projection_sha256 && builtins.isString projection.projection_sha256 && builtins.match "[0-9a-f]{64}" projection.projection_sha256 != null;
          message = "services.abird.az phase projection has no canonical projection_sha256";
        }
      ])
      cfg.phaseProjections;

    environment = {
      systemPackages = [runtime.package];
      etc = {
        "az/controller".source = runtime.controller;
        # One generation binding for boot, forced SSH, retained agent jobs and direct sync.
        "az/controller-repository.json" = lib.mkIf (matchingRepository != null) {
          text = builtins.toJSON {
            root = cfg.repository;
            branch = cfg.projectionBranch;
            url = matchingRepository.url;
            git_ssh_command = matchingRepository.gitSshCommand;
          };
        };
      };
    };
    # Do not kill or adopt old work as part of a generation switch. Operators
    # first settle and stop both old unit families (including active/exited).
    system.preSwitchChecks.az-00-state-binding = import ../support/state-binding-check.nix {
      inherit lib pkgs;
      role = "controller";
      inherit (config) fileSystems;
      selected = cfg.stateDirectory;
      legacy = "/var/lib/nixbot/abird-host-manager";
      canonical = canonicalState;
      user = cfg.user;
    };
    system.preSwitchChecks.az-controller-handoff = ''
      ${lib.getExe handoff} ${lib.escapeShellArgs (retiredWriters "*")}
    '';

    # The controller user cannot create its own directory under /var/lib/az.
    systemd.tmpfiles.rules = lib.optionals (cfg.stateDirectory == canonicalState) [
      "d /var/lib/az 0755 root root -"
      "d ${canonicalState} 0700 ${cfg.user} ${cfg.group} -"
    ];

    systemd.services = builtins.listToAttrs (
      (map reconcileService controllerProjections)
      ++ (lib.mapAttrsToList closeoutReconcileService controllerCloseouts)
    );
  };
}
