{
  config,
  lib,
  pkgs,
  specialArgs,
  ...
}: let
  cfg = config.services.abird.az-agent;
  publishMirror = cfg.legacyHandoff != null && cfg.legacyHandoff.publish;
  legacyState = "/var/lib/abird-host-agent";
  canonicalState = "/var/lib/az/agent";
  paths = (import ../../core).validationPaths {inherit lib;};
  inactiveDefault =
    if cfg.stateDirectory == legacyState
    then canonicalState
    else if cfg.stateDirectory == canonicalState
    then legacyState
    else null;
  phaseProjection = import ./phase-projection.nix {lib = lib;};
  holdGate = import ./hold-gate.nix;
  runuserProgram = lib.getExe' pkgs.util-linux "runuser";
  systemctlProgram = pkgs.writeShellApplication {
    name = "az-agent-systemctl";
    runtimeInputs = [pkgs.coreutils pkgs.systemd pkgs.util-linux];
    text = builtins.readFile ./systemctl.sh;
  };
  normalizeManagedResource = resource:
    builtins.removeAttrs resource ["units" "bindingAliases"]
    // {
      services = resource.units;
    };
  serviceResources =
    lib.mapAttrs' (
      name: resource:
        lib.nameValuePair "service:${name}" (normalizeManagedResource resource)
    )
    cfg.services;
  instanceResources =
    lib.mapAttrs' (
      name: resource:
        lib.nameValuePair "instance:${name}" (normalizeManagedResource resource)
    )
    cfg.instances;
  typedResources = serviceResources // instanceResources;
  typedResourceNames = builtins.attrNames cfg.services ++ builtins.attrNames cfg.instances;
  resourceIdCollisions = lib.intersectLists (builtins.attrNames cfg.extraResources) (builtins.attrNames typedResources);
  declaredResourcesById = cfg.extraResources // typedResources;
  declaredResources = builtins.attrValues declaredResourcesById;
  effectivePhaseProjections = (specialArgs.phaseProjections or []) ++ cfg.phaseProjections;
  projectionAdmission = specialArgs.projectionAdmission or {};
  serviceMoveAdmission = projectionAdmission.serviceMoves or {};
  servicePlacementAdmission = serviceMoveAdmission.document or null;
  admissionTools = import ./admission-tools.nix {
    pkgs = pkgs;
    host = config.networking.hostName;
    agent = configuredPackage;
    inherit (cfg) stateDirectory backupRoot legacyHandoff;
    systemStateDirectories = [legacyState canonicalState];
    runtimeDirectories = ["/run/az/agent" proofDir "/run/abird-host-agent"];
    configurationDirectories = ["/etc/az/agent" "/etc/abird-host-agent"];
    hasDeclaredState = effectiveDesiredResourceStates != {};
  };
  statefulServicePlacementPreflight = admissionTools.statefulServicePlacement;
  admissionAdapters = import ./projection-admission-adapters.nix {
    statefulServicePlacementProgram = "${statefulServicePlacementPreflight}/bin/az-agent-stateful-service-placement-preflight";
  };
  explicitlyDisabledAdmission = admission:
    builtins.isAttrs admission
    && (admission.enabled or null) == false;
  registeredAdmissions = lib.filterAttrs (_: admission: !explicitlyDisabledAdmission admission) projectionAdmission;
  validAdmissionAuthorityPath = ((import ../../core).validationPaths {inherit lib;}).isRepositoryPath;
  validAdmission = admission:
    builtins.isAttrs admission
    && ((admission.enabled or (admission ? adapter)) == true)
    && (admission.schema_version or null) == 1
    && builtins.isString (admission.adapter or null)
    && admission.adapter != ""
    && builtins.isList (admission.authority_paths or null)
    && lib.all validAdmissionAuthorityPath admission.authority_paths
    && builtins.length admission.authority_paths == builtins.length (lib.unique admission.authority_paths)
    && builtins.isAttrs (admission.document or null);
  invalidAdmissionDomains = builtins.attrNames (lib.filterAttrs (_: admission: !validAdmission admission) registeredAdmissions);
  validAdmissions = lib.filterAttrs (_: validAdmission) registeredAdmissions;
  mismatchedAdmissionDomains = builtins.attrNames (lib.filterAttrs (domain: admission:
    builtins.hasAttr admission.adapter admissionAdapters
    && !builtins.elem domain admissionAdapters.${admission.adapter}.domains)
  validAdmissions);
  unsupportedAdmissionAdapters = lib.filter (adapter: !builtins.hasAttr adapter admissionAdapters) (
    map (admission: admission.adapter) (builtins.attrValues validAdmissions)
  );
  invalidAdmissionDocumentDomains = builtins.attrNames (lib.filterAttrs (_domain: admission:
    builtins.hasAttr admission.adapter admissionAdapters
    && !admissionAdapters.${admission.adapter}.validateDocument admission.document)
  validAdmissions);
  generationAdmissionRegistry = {
    schema_version = 1;
    domains =
      lib.mapAttrsToList (name: admission: {
        inherit name;
        inherit (admission) adapter authority_paths schema_version;
        program = lib.attrByPath [admission.adapter "program"] null admissionAdapters;
      })
      validAdmissions;
  };
  projectedResourceStateSets = map (projection:
    phaseProjection.localDesiredResourceStates {
      hostResource = "host:${config.networking.hostName}";
      projection = projection;
    })
  effectivePhaseProjections;
  phaseProjectionIds = map (projection: projection.projection_id) effectivePhaseProjections;
  projectedResourceStateNames = lib.concatMap builtins.attrNames projectedResourceStateSets;
  projectedResourceStates = lib.foldl' (states: projected: states // projected) {} projectedResourceStateSets;
  effectiveDesiredResourceStates = projectedResourceStates // cfg.desiredResourceStates;
  desiredResourceStateNames = builtins.attrNames effectiveDesiredResourceStates;
  declaredGatedUsers = lib.unique (lib.concatMap (resource:
    builtins.attrNames resource.gatedUserUnits
    ++ map (service: service.user) (builtins.filter (service: service.scope == "user" && service.user != null) resource.services))
  declaredResources);
  gatedUserIds = lib.genAttrs declaredGatedUsers (
    user: lib.attrByPath [user "uid"] null config.users.users
  );
  gatedUserManagerUnits =
    lib.concatMap (
      user: let
        uid = gatedUserIds.${user};
      in
        lib.optional (builtins.isInt uid) "user@${toString uid}.service"
    )
    declaredGatedUsers;
  proofDir = "/run/az/agent-ready";
  # A fresh inode, even on A -> B -> A. Only the reconciler can link that
  # instance to ready. No cleanup on unit stop: service lifetime isn't policy.
  startCheck = pkgs.writeShellScript "az-agent-check-start" ''
    set -eu
    cd ${proofDir} || exit 255
    [[ "$0" -ef /etc/az/agent/check-start ]] || exit 255
    [[ ! -e pending && current -ef ready ]] || exit 1
    # Pin this instance across the live hold checks. Losing the publication
    # race is a missed start, not a failed service.
    exec 8<ready || exit 1
    read -r producer <&8 || exit 255
    [[ $producer -ef /etc/az/agent/reconcile-holds ]] || exit 1
    state=${lib.escapeShellArg cfg.stateDirectory}
    [[ -x $state/holds && -x $state/activation-authorizations ]] || exit 255
    for key; do
      if [[ -e $state/holds/$key || -L $state/holds/$key ]]; then
        [[ $key != ${holdGate.holdFileName hostResourceId} ]] || exit 1
        grant=$state/activation-authorizations/$key
        [[ -f $grant && ! -L $grant ]] || exit 1
      fi
    done
    [[ ! -e pending && current -ef /proc/self/fd/8 && ready -ef /proc/self/fd/8 ]] || exit 1
  '';
  checkFor = resource: "${startCheck} ${holdGate.holdFileName resource}";
  compactPaths = paths: let
    uniquePaths = lib.unique paths;
  in
    builtins.filter
    (path: !lib.any (parent: parent != path && lib.hasPrefix "${parent}/" path) uniquePaths)
    uniquePaths;
  hostResourceId = "host:${config.networking.hostName}";
  hostResource = {
    services = lib.unique (lib.concatMap (resource: resource.services) declaredResources);
    dataPaths = compactPaths (cfg.hostDataPaths ++ lib.concatMap (resource: resource.dataPaths) declaredResources);
    dataRoots = lib.listToAttrs (lib.concatLists (lib.mapAttrsToList (resourceId: resource:
      lib.mapAttrsToList (name: root:
        lib.nameValuePair "${builtins.hashString "sha256" resourceId}-${name}" root)
      resource.dataRoots)
    declaredResourcesById));
    backupConsistency = "quiesced";
    operations = {};
    readiness = [];
    transfers = {};
    fileStates = {};
    instances = {};
    deployments = {};
    gatedSystemUnits = lib.unique (lib.concatMap (resource: resource.gatedSystemUnits) declaredResources);
    gatedUserUnits = lib.genAttrs declaredGatedUsers (user: lib.unique (lib.concatMap (resource: resource.gatedUserUnits.${user} or []) declaredResources));
  };
  effectiveResources =
    declaredResourcesById
    // lib.optionalAttrs (cfg.manageHostResource && !builtins.hasAttr hostResourceId declaredResourcesById && (hostResource.services != [] || hostResource.dataPaths != [] || hostResource.dataRoots != {})) {
      ${hostResourceId} = hostResource;
    };
  nixbotDeployEnabled = cfg.nixbotDeploy.enable;
  nixbotRepository = config.services.nixbot.repos.${cfg.nixbotDeploy.repository};
  nixbotIdentityFiles = config.services.nixbot.sshClient.identityFiles;
  opensshEd25519HostKeys = builtins.filter (key: key.type == "ed25519") config.services.openssh.hostKeys;
  sshHostEd25519PublicKey =
    if cfg.sshHostEd25519PublicKey != null
    then cfg.sshHostEd25519PublicKey
    else if opensshEd25519HostKeys != []
    then "${(builtins.head opensshEd25519HostKeys).path}.pub"
    else "/etc/ssh/ssh_host_ed25519_key.pub";
  effectiveBrokerTransfer =
    if cfg.brokerTransfer != null
    then cfg.brokerTransfer
    else if nixbotDeployEnabled
    then {
      identityFile = builtins.head nixbotIdentityFiles;
      sshProgram = "${pkgs.openssh}/bin/ssh";
      sshAgentProgram = "${pkgs.openssh}/bin/ssh-agent";
      sshAddProgram = "${pkgs.openssh}/bin/ssh-add";
      sshArgs = [
        "-F"
        config.services.nixbot.sshClient.configPath
      ];
    }
    else null;
  validServiceTarget = service:
    if service.scope == "user"
    then service.user != null && service.user != ""
    else service.user == null;
  validDataRoot = name: root:
    builtins.match "[A-Za-z0-9._-]+" name
    != null
    && lib.hasPrefix "/" root.path
    && root.path != "/"
    && lib.all (exclude:
      exclude
      != ""
      && !lib.hasPrefix "/" exclude
      && lib.all (component: component != "" && component != "." && component != "..") (lib.splitString "/" exclude))
    root.excludes;
  desiredStateDocument = resource: desired: {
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
  };
  configuredPackage = pkgs.symlinkJoin {
    name = "az-agent-configured";
    paths = [cfg.package];
    nativeBuildInputs = [pkgs.makeWrapper];
    postBuild = ''
      ln -sfn ${lib.escapeShellArg cfg.rsyncProgram} "$out/bin/rsync"
      ln -sfn ${lib.escapeShellArg cfg.tarProgram} "$out/bin/tar"
      wrapProgram "$out/bin/az-agent" \
        --set AZ_AGENT_STATE_DIR ${lib.escapeShellArg cfg.stateDirectory} \
        --set AZ_AGENT_RESOURCE_MANIFEST ${lib.escapeShellArg cfg.manifestPath} \
        --set AZ_AGENT_SYSTEMCTL ${lib.escapeShellArg (lib.getExe systemctlProgram)} \
        --set AZ_AGENT_JOURNALCTL ${lib.escapeShellArg "${pkgs.systemd}/bin/journalctl"} \
        --set AZ_AGENT_RUNUSER ${lib.escapeShellArg runuserProgram} \
        --set AZ_AGENT_PODMAN ${lib.escapeShellArg "${pkgs.podman}/bin/podman"} \
        --set AZ_AGENT_NIX_COLLECT_GARBAGE ${lib.escapeShellArg cfg.nixCollectGarbageProgram} \
        --set AZ_AGENT_SSH_HOST_ED25519_PUBLIC_KEY ${lib.escapeShellArg sshHostEd25519PublicKey}
    '';
  };
  # Predecessor Nixbot silently omits both probes when the old name is absent.
  legacyHealth = pkgs.writeShellScriptBin "abird-host-agent" ''
    if [[ $# == 2 && $1 == --json && $2 == status ]] ||
        [[ $# == 3 && $1 == --json && $2 == hold && $3 == list ]]; then
      exec ${configuredPackage}/bin/az-agent "$@"
    fi
    echo "Legacy handoff supports read-only health probes only" >&2
    exit 2
  '';
  generationPreflight = admissionTools.generation;
  unitHandoff = import ./unit-handoff.nix {
    inherit pkgs;
    systemd = config.systemd.package;
  };
  servicePlacementAdmissionManifest =
    if servicePlacementAdmission == null
    then null
    else pkgs.writeText "az-agent-service-placement-contract.json" (builtins.toJSON servicePlacementAdmission);
  generationAdmissionRegistryManifest = pkgs.writeText "az-agent-generation-admission-registry.json" (builtins.toJSON generationAdmissionRegistry);
  resourceManifest = pkgs.writeText "az-agent-resources.json" (builtins.toJSON {
    schema_version = 1;
    configuration_revision =
      if config.system.configurationRevision == null
      then "UNCOMMITTED-CONTROLLER-GENERATION"
      else config.system.configurationRevision;
    backup_root = cfg.backupRoot;
    rsync_program = cfg.rsyncProgram;
    tar_program = cfg.tarProgram;
    broker_transfer =
      if effectiveBrokerTransfer == null
      then null
      else {
        identity_file = effectiveBrokerTransfer.identityFile;
        ssh_program = effectiveBrokerTransfer.sshProgram;
        ssh_agent_program = effectiveBrokerTransfer.sshAgentProgram;
        ssh_add_program = effectiveBrokerTransfer.sshAddProgram;
        ssh_args = effectiveBrokerTransfer.sshArgs;
      };
    nixbot_deploy =
      if !nixbotDeployEnabled
      then null
      else {
        program = "${config.services.nixbot.package}/bin/nixbot";
        runuser_program = runuserProgram;
        env_program = "${pkgs.coreutils}/bin/env";
        user = config.services.nixbot.user.name;
        home = config.services.nixbot.stateDir;
        repository_url = nixbotRepository.url;
        repository_path = nixbotRepository.path;
        repository_ssh_key_paths = nixbotRepository.sshIdentityFiles;
        revision =
          if config.system.configurationRevision == null
          then "UNCOMMITTED-CONTROLLER-GENERATION"
          else config.system.configurationRevision;
      };
    resources =
      lib.mapAttrsToList (id: resource: {
        id = id;
        services = resource.services;
        data_paths = compactPaths resource.dataPaths;
        data_roots =
          lib.mapAttrsToList (name: root: {
            inherit name;
            inherit (root) path excludes;
          })
          resource.dataRoots;
        backup_consistency = resource.backupConsistency;
        operations = lib.mapAttrs (_: argv: {argv = argv;}) resource.operations;
        readiness =
          map
          (check:
            if check.type == "path"
            then {
              type = "path";
              inherit (check) path requirement;
            }
            else if check.type == "tcp"
            then {
              type = "tcp";
              inherit (check) address;
              timeout_ms = check.timeoutMs;
            }
            else {
              type = "http";
              inherit (check) address host;
              path = check.httpPath;
              expected_statuses = check.expectedStatuses;
              timeout_ms = check.timeoutMs;
            })
          resource.readiness;
        transfers =
          lib.mapAttrs (_: transfer: {
            inherit (transfer) source destination delete;
            rsync_program = transfer.rsyncProgram;
            tar_program = transfer.tarProgram;
            fallback_copy = transfer.fallbackCopy;
            remote_source =
              if transfer.remoteSource == null
              then null
              else {
                inherit (transfer.remoteSource) host user port;
                identity_file = transfer.remoteSource.identityFile;
                ssh_program = transfer.remoteSource.sshProgram;
                ssh_args = transfer.remoteSource.sshArgs;
                agent_program = transfer.remoteSource.agentProgram;
                agent_prefix = transfer.remoteSource.agentPrefix;
                rsync_program = transfer.remoteSource.rsyncProgram;
                rsync_prefix = transfer.remoteSource.rsyncPrefix;
                tar_program = transfer.remoteSource.tarProgram;
              };
          })
          resource.transfers;
        file_states =
          lib.mapAttrs (_: state: {
            inherit (state) path content mode;
            expected_previous_sha256 = state.expectedPreviousSha256;
            accepted_previous_sha256 = state.acceptedPreviousSha256;
            validation_argv = state.validationArgv;
            reload_services = state.reloadServices;
          })
          resource.fileStates;
        instances =
          lib.mapAttrs (_: instance: {
            inherit (instance) program name image project profiles config devices start;
          })
          resource.instances;
        deployments =
          lib.mapAttrs (_: deployment: {
            inherit (deployment) system mode;
          })
          resource.deployments;
        nixbot_deploy = false;
      })
      effectiveResources
      ++ lib.optional nixbotDeployEnabled {
        id = "controller:nixbot";
        services = [];
        data_paths = [];
        data_roots = [];
        backup_consistency = "live";
        operations = {};
        readiness = [];
        transfers = {};
        file_states = {};
        instances = {};
        deployments = {};
        nixbot_deploy = true;
      };
  });
  desiredResourceStateManifest = pkgs.writeText "az-agent-desired-resource-states.json" (builtins.toJSON {
    schema_version = 1;
    resources =
      lib.mapAttrsToList
      desiredStateDocument
      effectiveDesiredResourceStates;
  });
  # An unheld resource starts normally. A held resource starts only while the
  # host agent has installed its stable, exact-evidence capability. The agent
  # clears that capability whenever any new hold is acquired.
  conditionsFor = resource:
    holdGate.conditionsFor {
      stateDirectory = cfg.stateDirectory;
      resource = resource;
      isHostResource = resource == hostResourceId;
    };
  systemServicesFor = spec:
    lib.unique (
      map
      (service: service.unit)
      (builtins.filter (
          service: service.scope == "system" && lib.hasSuffix ".service" service.unit
        )
        spec.services)
      ++ builtins.filter (unit: lib.hasSuffix ".service" unit) spec.gatedSystemUnits
    );
  systemTargetsFor = spec:
    lib.unique (
      map
      (service: service.unit)
      (builtins.filter (
          service: service.scope == "system" && lib.hasSuffix ".target" service.unit
        )
        spec.services)
      ++ builtins.filter (unit: lib.hasSuffix ".target" unit) spec.gatedSystemUnits
    );
  userServicesFor = user: spec:
    lib.unique (
      map
      (service: service.unit)
      (builtins.filter (
          service:
            service.scope
            == "user"
            && service.user == user
            && lib.hasSuffix ".service" service.unit
        )
        spec.services)
      ++ builtins.filter (unit: lib.hasSuffix ".service" unit) (spec.gatedUserUnits.${user} or [])
    );
  userTargetsFor = user: spec:
    lib.unique (
      map
      (service: service.unit)
      (builtins.filter (
          service:
            service.scope
            == "user"
            && service.user == user
            && lib.hasSuffix ".target" service.unit
        )
        spec.services)
      ++ builtins.filter (unit: lib.hasSuffix ".target" unit) (spec.gatedUserUnits.${user} or [])
    );
  userNamesFor = spec:
    lib.unique (
      map
      (service: service.user)
      (builtins.filter (service: service.scope == "user" && service.user != null) spec.services)
      ++ builtins.attrNames spec.gatedUserUnits
    );
  mkSystemServiceGates = resource: spec:
    lib.listToAttrs (
      map
      (unit: {
        name = lib.removeSuffix ".service" unit;
        value = {
          after = ["az-agent-holds.service"];
          wants = ["az-agent-holds.service"];
          unitConfig.ConditionPathExists = conditionsFor resource;
          serviceConfig.ExecCondition = [(checkFor resource)];
        };
      })
      (systemServicesFor spec)
    );
  mkSystemTargetGates = resource: spec:
    lib.listToAttrs (
      map
      (unit: {
        name = lib.removeSuffix ".target" unit;
        value = {
          after = ["az-agent-holds.service"];
          wants = ["az-agent-holds.service"];
          unitConfig.ConditionPathExists = conditionsFor resource;
        };
      })
      (systemTargetsFor spec)
    );
  mkUserServiceGates = resource: spec:
    lib.mkMerge (
      map
      (user:
        lib.listToAttrs (
          map
          (unit: {
            name = lib.removeSuffix ".service" unit;
            value = {
              unitConfig.ConditionPathExists = conditionsFor resource;
              serviceConfig.ExecCondition = [(checkFor resource)];
            };
          })
          (userServicesFor user spec)
        ))
      (userNamesFor spec)
    );
  mkUserTargetGates = resource: spec:
    lib.mkMerge (
      map
      (user:
        lib.listToAttrs (
          map
          (unit: {
            name = lib.removeSuffix ".target" unit;
            value.unitConfig.ConditionPathExists = conditionsFor resource;
          })
          (userTargetsFor user spec)
        ))
      (userNamesFor spec)
    );
  agentEtc =
    {
      "az/agent/check-start".source = startCheck;
      "az/agent/reconcile-holds".source = reconcileHolds;
      "az/agent/resources.json".source = resourceManifest;
      "az/agent/desired-resource-states.json".source = desiredResourceStateManifest;
      "az/agent/generation-admission-registry.json".source = generationAdmissionRegistryManifest;
    }
    // lib.optionalAttrs (servicePlacementAdmissionManifest != null) {
      "az/agent/service-placement-contract.json".source = servicePlacementAdmissionManifest;
    }
    // lib.mapAttrs' (resource: desired:
      lib.nameValuePair "az/agent/desired-resource-states/${holdGate.holdFileName resource}" {
        text = "${builtins.toJSON (desiredStateDocument resource desired)}\n";
        mode = "0444";
      })
    effectiveDesiredResourceStates;
  # Boot and activation use exactly the same operation. Serialize producers,
  # never readers: an authorized start can already own the agent state lock.
  reconcileHolds = pkgs.writeShellScript "az-agent-reconcile-holds" ''
    set -eu
    cd ${proofDir}
    exec 9<.
    ${pkgs.util-linux}/bin/flock -w 30 9
    producer=$(${pkgs.coreutils}/bin/readlink -e "$0")
    [[ $producer -ef /etc/az/agent/reconcile-holds ]]
    # Two generations can share this executable. Only the activation hook
    # that runs after /etc installation may consume the pending transition.
    if [[ ''${1-} == --activation ]]; then
      read -r requested <pending
      [[ $producer -ef $requested ]]
    else
      [[ ! -e pending ]]
    fi
    ${pkgs.coreutils}/bin/rm -f ready
    instance=$(${pkgs.coreutils}/bin/mktemp .instance.XXXXXXXX)
    printf '%s\n' "$producer" >"$instance"
    ${pkgs.coreutils}/bin/chmod 0444 "$instance"
    ${pkgs.coreutils}/bin/mv -Tf "$instance" current
    ${configuredPackage}/bin/az-agent _reconcile desired-resource-holds --manifest ${lib.escapeShellArg desiredResourceStateManifest}
    ${configuredPackage}/bin/az-agent _reconcile hold apply
    [[ $producer -ef /etc/az/agent/reconcile-holds ]]
    ${pkgs.coreutils}/bin/rm -f pending
    ${pkgs.coreutils}/bin/ln current ready
  '';
  # Arm before automatic requests and retry only after their jobs settle.
  # Watch each publication, not a permanently active first-boot oneshot.
  automaticStarts = user: let
    requests = config._ab.az.userStartRequests.${user} or {};
    starts = lib.unique (lib.concatMap (userServicesFor user) declaredResources);
    automatic = unit: requests ? ${unit} || builtins.elem "default.target" config.systemd.user.services.${lib.removeSuffix ".service" unit}.wantedBy;
  in
    lib.genAttrs (builtins.filter automatic starts) (unit: requests.${unit} or unit);
  missedStarts = starts:
    pkgs.writeShellScript "az-agent-missed-starts" ''
      set -eu
      cd ${proofDir}
      [[ ! -e pending && current -ef ready ]] || exit 0
      ctl=${pkgs.systemd}/bin/systemctl
      ${lib.concatStringsSep "\n" (lib.mapAttrsToList (unit: request: ''
          if [[ $($ctl --user show -p Result --value ${lib.escapeShellArg unit}) == exec-condition ]]; then
            $ctl --user --no-block start ${lib.escapeShellArg request}
          fi
        '')
        starts)}
    '';
  forOwners = f:
    lib.listToAttrs (map (user:
      lib.nameValuePair "az-agent-missed-starts-${toString gatedUserIds.${user}}"
      ({unitConfig.ConditionUser = user;} // f (automaticStarts user)))
    declaredGatedUsers);
in {
  imports = [./options.nix ./build-executor ../support/az-authority.nix];

  config = lib.mkIf cfg.enable {
    assertions = [
      {
        assertion = config.networking.hostName != "";
        message = "services.abird.az-agent requires a non-empty networking.hostName for evidence identity.";
      }
      {
        assertion =
          cfg.legacyHandoff
          == null
          || (cfg.stateDirectory
            == legacyState
            && cfg.backupRoot == "${legacyState}/backups"
            && effectiveDesiredResourceStates == {}
            && builtins.attrNames registeredAdmissions == ["serviceMoves"]
            && (servicePlacementAdmission.schema_version or null) == 3);
        message = "Legacy handoff requires the retained state and backup roots, schema-3 placement and no desired operations.";
      }
      {
        assertion = invalidAdmissionDomains == [];
        message = "projection admission domains have invalid schema, adapter, or authority paths: ${lib.concatStringsSep ", " invalidAdmissionDomains}";
      }
      {
        assertion = mismatchedAdmissionDomains == [];
        message = "projection admission domains are bound to validators for a different domain: ${lib.concatStringsSep ", " mismatchedAdmissionDomains}";
      }
      {
        assertion = unsupportedAdmissionAdapters == [];
        message = "projection admission domains use unsupported adapters: ${lib.concatStringsSep ", " unsupportedAdmissionAdapters}";
      }
      {
        assertion = invalidAdmissionDocumentDomains == [];
        message = "projection admission domains have invalid adapter documents: ${lib.concatStringsSep ", " invalidAdmissionDocumentDomains}";
      }
      {
        assertion = lib.all (name: name != "") typedResourceNames;
        message = "services.abird.az-agent typed resource names must not be empty.";
      }
      {
        assertion = lib.all (id: id != "") (builtins.attrNames cfg.extraResources);
        message = "services.abird.az-agent.extraResources IDs must not be empty.";
      }
      {
        assertion = resourceIdCollisions == [];
        message = "services.abird.az-agent.extraResources must not shadow typed resource IDs: ${lib.concatStringsSep ", " resourceIdCollisions}";
      }
      {
        assertion = !nixbotDeployEnabled || !builtins.hasAttr "controller:nixbot" effectiveResources;
        message = "services.abird.az-agent.nixbotDeploy owns the controller:nixbot resource ID.";
      }
      {
        assertion = lib.all (user: builtins.isInt gatedUserIds.${user}) declaredGatedUsers;
        message = "services.abird.az-agent user-scoped resources require users.users entries with fixed integer UIDs.";
      }
      {
        assertion = lib.length projectedResourceStateNames == lib.length (lib.unique projectedResourceStateNames);
        message = "services.abird.az-agent.phaseProjections must not declare the same local resource more than once.";
      }
      {
        assertion = lib.length phaseProjectionIds == lib.length (lib.unique phaseProjectionIds);
        message = "services.abird.az-agent phase projections must have unique projection IDs.";
      }
      {
        assertion = lib.intersectLists projectedResourceStateNames (builtins.attrNames cfg.desiredResourceStates) == [];
        message = "services.abird.az-agent desiredResourceStates must not override phaseProjections.";
      }
      {
        assertion = lib.all (resource: builtins.hasAttr resource declaredResourcesById) desiredResourceStateNames;
        message = "services.abird.az-agent.desiredResourceStates keys must refer to declared resources.";
      }
      {
        assertion = lib.all (desired:
          desired.projectionId
          != ""
          && desired.phase != ""
          && builtins.match "[0-9a-f]{64}" desired.intentDigest != null
          && builtins.match "[0-9a-f]{64}" desired.projectionDigest != null
          && (desired.activationRequirementKind == null) == (desired.activationRequirementDigest == null)
          && (desired.activationRequirementKind == null || desired.activationRequirementKind != "")
          && (desired.activationRequirementDigest == null || builtins.match "[0-9a-f]{64}" desired.activationRequirementDigest != null)
          && (desired.holdEpoch != null || desired.activationRequirementDigest == null)
          && (desired.holdEpoch == null) == (desired.transactionId == null)
          && (desired.transactionId == null || desired.transactionId != "")
          && (desired.activationJobId == null || desired.activationJobId != "")
          && ((desired.state == "active" && desired.holdEpoch != null) == (desired.activationJobId != null)))
        (builtins.attrValues effectiveDesiredResourceStates);
        message = "services.abird.az-agent desired resource states require a projection ID and lowercase SHA-256 digests.";
      }
      {
        assertion = lib.all (desired:
          desired.holdEpoch == null || desired.holdEpoch != "")
        (builtins.attrValues effectiveDesiredResourceStates);
        message = "services.abird.az-agent holdEpoch must be null or non-empty and must carry its canonical transaction and activation job identities.";
      }
      {
        assertion = lib.all (desired:
          desired.state == "active" || desired.holdEpoch != null)
        (builtins.attrValues effectiveDesiredResourceStates);
        message = "services.abird.az-agent held and inactive desired resource states require a stable holdEpoch.";
      }
      {
        assertion = lib.all (resource: resource.services != [] || resource.dataPaths != [] || resource.dataRoots != {} || resource.operations != {} || resource.readiness != [] || resource.transfers != {} || resource.fileStates != {} || resource.instances != {} || resource.deployments != {}) declaredResources;
        message = "services.abird.az-agent resources must declare a service, data path, operation, readiness check, or transfer.";
      }
      {
        assertion = lib.all (resource: lib.all (path: lib.hasPrefix "/" path && path != "/") resource.dataPaths) declaredResources;
        message = "services.abird.az-agent resource data paths must be absolute and cannot be root.";
      }
      {
        assertion = lib.all (resource: lib.all (name: validDataRoot name resource.dataRoots.${name}) (builtins.attrNames resource.dataRoots)) declaredResources;
        message = "services.abird.az-agent data roots require safe stable names, absolute non-root paths, and normalized relative excludes.";
      }
      {
        assertion = lib.all (resource: let
          paths = resource.dataPaths ++ map (root: root.path) (builtins.attrValues resource.dataRoots);
        in
          lib.length paths == lib.length (lib.unique paths))
        declaredResources;
        message = "services.abird.az-agent resources cannot declare the same data-root path more than once.";
      }
      {
        assertion = lib.all (resource: lib.all validServiceTarget resource.services) declaredResources;
        message = "services.abird.az-agent resource units must name a non-empty user-manager owner exactly when scope is user.";
      }
      {
        assertion = lib.all (resource: lib.all (state: lib.all validServiceTarget state.reloadServices) (builtins.attrValues resource.fileStates)) declaredResources;
        message = "services.abird.az-agent file-state reload units must name a non-empty user-manager owner exactly when scope is user.";
      }
      {
        assertion = lib.all (path: lib.hasPrefix "/" path && path != "/") cfg.hostDataPaths;
        message = "services.abird.az-agent host data paths must be absolute and cannot be root.";
      }
      {
        assertion = lib.hasPrefix "/" cfg.backupRoot && cfg.backupRoot != "/" && lib.hasPrefix "/" cfg.rsyncProgram && lib.hasPrefix "/" cfg.tarProgram;
        message = "services.abird.az-agent backup and copy paths must be absolute and backupRoot cannot be root.";
      }
      {
        assertion =
          inactiveDefault
          == null
          || (lib.all (path: !(paths.pathsOverlap path inactiveDefault)) (
            [cfg.backupRoot]
            ++ cfg.hostDataPaths
            ++ lib.concatMap (resource:
              resource.dataPaths
              ++ map (root: root.path) (lib.attrValues resource.dataRoots)
              ++ map (state: state.path) (lib.attrValues resource.fileStates)
              ++ lib.concatMap (transfer:
                [transfer.destination] ++ lib.optional (transfer.remoteSource == null) transfer.source)
              (lib.attrValues resource.transfers))
            declaredResources
          ));
        message = "AZ agent backup, resource data, transfer and file-state paths must not overlap the inactive default state authority. Explicitly bind preserved external paths or qualified canonical paths.";
      }
      {
        assertion = lib.hasPrefix "/" cfg.nixCollectGarbageProgram;
        message = "services.abird.az-agent nixCollectGarbageProgram must be absolute.";
      }
      {
        assertion = lib.all (path: lib.hasPrefix "/" path && path != "/") [
          cfg.desiredResourceStateManifestPath
          cfg.desiredResourceStateDirectory
        ];
        message = "services.abird.az-agent desired resource state paths must be absolute and cannot be root.";
      }
      {
        assertion = lib.hasPrefix "/" sshHostEd25519PublicKey && sshHostEd25519PublicKey != "/";
        message = "services.abird.az-agent SSH host public key must be an absolute non-root path.";
      }
      {
        assertion = cfg.brokerTransfer == null || (lib.hasPrefix "/" cfg.brokerTransfer.identityFile && lib.hasPrefix "/" cfg.brokerTransfer.sshProgram && lib.hasPrefix "/" cfg.brokerTransfer.sshAgentProgram && lib.hasPrefix "/" cfg.brokerTransfer.sshAddProgram);
        message = "services.abird.az-agent broker transfer identity and programs must use absolute paths.";
      }
      {
        assertion = !nixbotDeployEnabled || config.services.nixbot.enable;
        message = "services.abird.az-agent.nixbotDeploy requires services.nixbot.enable.";
      }
      {
        assertion = !nixbotDeployEnabled || builtins.hasAttr cfg.nixbotDeploy.repository config.services.nixbot.repos;
        message = "services.abird.az-agent.nixbotDeploy.repository must name a configured Nixbot repository.";
      }
      {
        assertion = !nixbotDeployEnabled || (config.services.nixbot.sshClient.enable && nixbotIdentityFiles != []);
        message = "services.abird.az-agent.nixbotDeploy requires a Nixbot SSH client identity.";
      }
      {
        assertion = !nixbotDeployEnabled || (lib.hasPrefix "/" cfg.nixbotDeploy.hostLocalLockPath && cfg.nixbotDeploy.hostLocalLockPath != "/");
        message = "services.abird.az-agent.nixbotDeploy.hostLocalLockPath must be a concrete absolute path.";
      }
      {
        assertion = lib.all (resource: lib.all (argv: argv != [] && lib.hasPrefix "/" (builtins.head argv)) (builtins.attrValues resource.operations)) declaredResources;
        message = "services.abird.az-agent resource operations require a non-empty argv with an absolute executable.";
      }
      {
        assertion = lib.all (resource: lib.all (check: (check.type != "path" || (check.path != null && lib.hasPrefix "/" check.path)) && (check.type == "path" || check.address != null) && (check.type != "http" || check.host != null)) resource.readiness) declaredResources;
        message = "services.abird.az-agent readiness checks require the fields appropriate to their type.";
      }
      {
        assertion = lib.all (resource: lib.all (transfer: lib.hasPrefix "/" transfer.source && lib.hasPrefix "/" transfer.destination && lib.hasPrefix "/" transfer.rsyncProgram && lib.hasPrefix "/" transfer.tarProgram && (transfer.remoteSource == null || (lib.hasPrefix "/" transfer.remoteSource.sshProgram && lib.hasPrefix "/" transfer.remoteSource.agentProgram && lib.hasPrefix "/" transfer.remoteSource.rsyncProgram && lib.hasPrefix "/" transfer.remoteSource.tarProgram && (transfer.remoteSource.identityFile == null || lib.hasPrefix "/" transfer.remoteSource.identityFile)))) (builtins.attrValues resource.transfers)) declaredResources;
        message = "services.abird.az-agent transfers require absolute local and remote program paths.";
      }
      {
        assertion = lib.all (resource: lib.all (state: lib.hasPrefix "/" state.path) (builtins.attrValues resource.fileStates)) declaredResources;
        message = "services.abird.az-agent file states require absolute paths.";
      }
      {
        assertion = lib.all (resource:
          lib.all (state:
            (state.expectedPreviousSha256 == null || builtins.match "[0-9a-f]{64}" state.expectedPreviousSha256 != null)
            && lib.all (digest: builtins.match "[0-9a-f]{64}" digest != null) state.acceptedPreviousSha256
            && lib.length state.acceptedPreviousSha256 == lib.length (lib.unique state.acceptedPreviousSha256)
            && (state.expectedPreviousSha256 == null || state.acceptedPreviousSha256 == [])
            && (state.validationArgv == [] || lib.hasPrefix "/" (builtins.head state.validationArgv)))
          (builtins.attrValues resource.fileStates))
        declaredResources;
        message = "services.abird.az-agent file states require unique lowercase SHA-256 compare-and-swap digests, one guard form, and an absolute validator executable.";
      }
      {
        assertion = lib.all (resource: lib.all (instance: lib.hasPrefix "/" instance.program) (builtins.attrValues resource.instances)) declaredResources;
        message = "services.abird.az-agent instance programs must be absolute.";
      }
      {
        assertion = lib.all (resource: lib.all (deployment: lib.hasPrefix "/nix/store/" deployment.system) (builtins.attrValues resource.deployments)) declaredResources;
        message = "services.abird.az-agent deployments must reference concrete /nix/store closures.";
      }
    ];

    environment = {
      systemPackages = [configuredPackage generationPreflight] ++ lib.optional publishMirror legacyHealth;
      # One owner and one set of source files. No legacy writer or trigger.
      etc =
        agentEtc
        // lib.optionalAttrs publishMirror
        (lib.genAttrs (map (name: "abird-host-agent/${name}") admissionTools.documents)
          (path: agentEtc."az/agent/${baseNameOf path}"));
    };

    system = {
      activationScripts = {
        # Close the old instance before installing a new /etc. Do not invalidate
        # on a dry run, and do not let an old producer republish during the switch.
        etc.deps = ["az-agent-invalidate"];
        az-agent-invalidate = {
          deps = ["specialfs"];
          supportsDryActivation = false;
          text = ''
            case "''${NIXOS_ACTION-}" in
              switch|test)
                (
                  set -eu
                  ${pkgs.coreutils}/bin/mkdir -p ${proofDir}
                  cd ${proofDir}
                  exec 9<.
                  ${pkgs.util-linux}/bin/flock -w 30 9
                  printf '%s\n' ${reconcileHolds} >pending
                  ${pkgs.coreutils}/bin/rm -f ready
                )
                ;;
            esac
          '';
        };
        az-agent-holds = {
          deps = ["etc" "users"];
          supportsDryActivation = false;
          text = ''
            case "''${NIXOS_ACTION-}" in
              switch|test)
                (
                  set -e
                  ${pkgs.systemd}/bin/systemd-tmpfiles --create \
                    --prefix=${lib.escapeShellArg cfg.stateDirectory} \
                    --prefix=/run/az
                  ${reconcileHolds} --activation
                )
                ;;
            esac
          '';
        };
      };

      # Reject host-level safety violations before switch-to-configuration changes
      # /run/current-system or runs any activation script. A non-host resource
      # with an exact projected hold may instead be admitted as deferred-held;
      # activation then refreshes and enforces only that granular resource latch.
      # This remains the rollback safety boundary: an older NixOS snapshot may
      # never overwrite a newer durable host-agent hold epoch.
      preSwitchChecks = {
        az-agent-00-state-binding = import ../support/state-binding-check.nix {
          inherit lib pkgs;
          role = "agent";
          inherit (config) fileSystems;
          selected = cfg.stateDirectory;
          legacy = legacyState;
          canonical = canonicalState;
          user = "root";
        };
        az-agent-generation = ''
          ${generationPreflight}/bin/az-agent-generation-preflight --quiet "$1" "$2"
        '';
        az-agent-unit-handoff = ''
          # The preceding unit removes its marker on stop. Even an idle scan
          # cannot exclude a new login after that point.
          if [[ -e /etc/systemd/user/az-agent-holds-ready.service || -L /etc/systemd/user/az-agent-holds-ready.service ]]; then
            echo 'AZ: polling readiness predecessor; live switch requires a qualified bridge or offline maintenance' >&2
            exit 1
          fi
          ${lib.getExe unitHandoff}
        '';
      };
    };

    systemd = {
      tmpfiles.rules =
        [
          "d ${cfg.stateDirectory} 0711 root root -"
          "d ${cfg.stateDirectory}/holds 0711 root root -"
          "d ${cfg.stateDirectory}/declaration-releases 0700 root root -"
          # User managers evaluate activation ConditionPathExists entries. They
          # need search permission on this directory, while root-owned 0600
          # authorization receipts remain unreadable and unlistable.
          "d ${cfg.stateDirectory}/activation-authorizations 0711 root root -"
          "d ${cfg.stateDirectory}/desired-resource-state-receipts 0700 root root -"
          "d ${cfg.stateDirectory}/desired-resource-state-deferrals 0700 root root -"
          "d ${cfg.stateDirectory}/jobs 0700 root root -"
          "d ${cfg.backupRoot} 0700 root root -"
          "d /run/az 0755 root root -"
          "d ${proofDir} 0755 root root -"
          "d /run/az/agent 0700 root root -"
          "d /run/az/agent/broker 0700 root root -"
        ]
        ++ lib.optional nixbotDeployEnabled "d ${cfg.nixbotDeploy.hostLocalLockPath} 0755 ${config.services.nixbot.user.name} ${config.services.nixbot.user.group} -";

      services = lib.mkMerge (
        [
          {
            az-agent-holds = {
              description = "Persist and enforce AZ host resource holds";
              wantedBy = ["multi-user.target"];
              wants = gatedUserManagerUnits;
              after = ["local-fs.target" "systemd-tmpfiles-setup.service" "incus.service"] ++ gatedUserManagerUnits;
              before = ["multi-user.target"];
              restartTriggers = [desiredResourceStateManifest];
              serviceConfig = {
                Type = "oneshot";
                RemainAfterExit = true;
                TimeoutStartSec = "180s";
                ExecStart = reconcileHolds;
              };
            };

            az-agent-jobs = {
              description = "Resume durable AZ agent jobs";
              wantedBy = lib.optional (!nixbotDeployEnabled) "multi-user.target";
              wants = ["network-online.target"];
              after = ["az-agent-desired-resource-states.service" "az-agent-holds.service" "network-online.target"];
              unitConfig.ConditionPathExists = "${cfg.stateDirectory}/jobs-wakeup";
              serviceConfig = {
                Type = "oneshot";
                ExecCondition = lib.optional nixbotDeployEnabled "${lib.getExe' pkgs.util-linux "flock"} -n ${cfg.nixbotDeploy.hostLocalLockPath} ${lib.getExe' pkgs.coreutils "true"}";
                ExecStart = "${configuredPackage}/bin/az-agent _reconcile jobs";
                Restart = "on-failure";
                RestartSec = "5s";
                TimeoutStartSec = "infinity";
              };
            };

            az-agent-desired-resource-states = {
              description = "Converge AZ host desired resource states";
              wantedBy = ["multi-user.target"];
              requires = ["az-agent-holds.service"];
              after = ["az-agent-holds.service"];
              restartTriggers = [desiredResourceStateManifest];
              serviceConfig = {
                Type = "oneshot";
                ExecStart = "${configuredPackage}/bin/az-agent _reconcile desired-resource-states --manifest ${lib.escapeShellArg cfg.desiredResourceStateManifestPath} --convergence-mode defer-held";
                Restart = "on-failure";
                RestartSec = "5s";
                TimeoutStartSec = "infinity";
              };
            };
          }
        ]
        ++ lib.mapAttrsToList mkSystemServiceGates effectiveResources
      );

      targets = lib.mkMerge (lib.mapAttrsToList mkSystemTargetGates effectiveResources);

      paths.az-agent-jobs = {
        description = "Watch for accepted AZ agent jobs";
        wantedBy = ["multi-user.target"];
        pathConfig = {
          PathChanged = "${cfg.stateDirectory}/jobs-wakeup";
          Unit = "az-agent-jobs.service";
        };
      };

      paths.az-agent-desired-resource-states = {
        description = "Watch AZ host desired resource states";
        wantedBy = ["multi-user.target"];
        pathConfig = {
          PathChanged = cfg.desiredResourceStateManifestPath;
          Unit = "az-agent-desired-resource-states.service";
        };
      };

      timers.az-agent-jobs = lib.mkIf nixbotDeployEnabled {
        description = "Retry deferred AZ agent jobs";
        wantedBy = ["timers.target"];
        timerConfig = {
          OnBootSec = "15s";
          OnUnitInactiveSec = "15s";
          Unit = "az-agent-jobs.service";
        };
      };

      user = {
        paths = forOwners (starts: {
          wantedBy = ["paths.target"];
          before = builtins.attrNames starts;
          pathConfig.PathChanged = "${proofDir}/ready";
        });
        services = lib.mkMerge (
          [
            (forOwners (starts: {
              after = ["default.target"] ++ builtins.attrNames starts;
              # Removal and publication both notify. A burst must not disarm
              # the path unit. Workloads keep their own start limits.
              unitConfig.StartLimitIntervalSec = 0;
              restartIfChanged = false;
              serviceConfig = {
                Type = "oneshot";
                ExecStart = missedStarts starts;
              };
            }))
          ]
          ++ lib.mapAttrsToList mkUserServiceGates effectiveResources
        );
        targets = lib.mkMerge (lib.mapAttrsToList mkUserTargetGates effectiveResources);
      };
    };
  };
}
