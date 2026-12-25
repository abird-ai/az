{
  lib,
  config ? null,
}: let
  projectLogicalName = projectName: instanceName:
    if projectName == "default"
    then instanceName
    else "${projectName}.${instanceName}";
  projectInstanceEntries = cfg:
    lib.concatLists (
      lib.mapAttrsToList (
        projectName: projectCfg:
          lib.mapAttrsToList (
            instanceName: machine: {
              inherit projectName projectCfg instanceName;
              logicalName = projectLogicalName projectName instanceName;
              machine = machine // {project = projectName;};
            }
          )
          projectCfg.instances
      )
      (builtins.removeAttrs cfg ["global"])
    );

  validId = value: builtins.isString value && !builtins.hasContext value && builtins.match "[^[:space:]]+" value != null;
  controllerIdentity = assignment: [assignment.controller assignment.project assignment.instance];
  uniqueAssignments = identity: assignments: let
    conflicts = lib.filterAttrs (_: owners: builtins.length owners > 1) (builtins.groupBy (a: builtins.toJSON (identity a)) assignments);
    describe = key: owners: "${key} claimed by ${lib.concatMapStringsSep ", " (a: "${a.manager}/${a.logicalName}") owners}";
  in
    lib.assertMsg (conflicts == {}) "Duplicate Incus assignments: ${lib.concatStringsSep "; " (lib.mapAttrsToList describe conflicts)}";

  # Compare evaluated manager declarations without conflating the management
  # host with the Incus controller or changing controller-local unit names.
  instanceAssignments = managers: let
    assignments = lib.concatLists (lib.mapAttrsToList (manager: {
      controller,
      config,
    }:
      assert lib.assertMsg (validId controller) "Incus manager ${manager} needs a controller identity";
        map (entry: {
          inherit manager controller;
          inherit (entry) logicalName;
          inherit (entry.machine) project state reconcilePolicy;
          instance = entry.machine.name;
        }) (projectInstanceEntries config.services.incus-manager))
    managers);
  in
    assert uniqueAssignments controllerIdentity assignments; assignments;

  # A different controller, project or instance is a missing/extra pair,
  # not evidence of a move. Compare only the declarations shared by both sides.
  compareAssignments = {
    assignments,
    managers,
  }: let
    rows = builtins.attrValues assignments;
    index = entries: builtins.listToAttrs (map (row: lib.nameValuePair (builtins.toJSON (controllerIdentity row)) row) entries);
    fleet = index rows;
    evaluated = index (instanceAssignments managers);
    only = left: right: builtins.attrValues (builtins.removeAttrs left (builtins.attrNames right));
    guest = row: {inherit (row) name controller project instance;};
    settings = row: {inherit (row) manager logicalName state reconcilePolicy;};
    compare = key: let
      projected = settings fleet.${key};
      declared = settings evaluated.${key};
    in
      lib.optional (projected != declared) (guest fleet.${key} // {inherit projected declared;});
  in
    assert uniqueAssignments controllerIdentity rows; {
      missing = map (row: guest row // settings row) (only fleet evaluated);
      extra = only evaluated fleet;
      changed = lib.concatMap compare (builtins.attrNames (builtins.intersectAttrs fleet evaluated));
    };

  # The inventory name is stable across moves; the manager-local key and the
  # provider instance name need not be the same. Only explicit hosts are exported.
  projectFleet = {
    targets,
    instances,
  }: let
    # Only a declared attachment can select a target. Never guess from the
    # inventory name or pick the first mirror of a fabric.
    targetFor = name: member: reservation: let
      collection =
        if member != null
        then "members"
        else "reservations";
      id =
        if member != null
        then member
        else reservation;
      matches = lib.attrNames (lib.filterAttrs (_: location:
        builtins.hasAttr id (location.fabric.${collection} or {}))
      targets);
    in
      assert lib.assertMsg ((member == null) != (reservation == null)) "Incus placement ${name} needs a target or a single fabric member or reservation";
      assert lib.assertMsg (builtins.length matches == 1) "Incus placement ${name} needs one target for ${collection}.${id}; found ${builtins.toJSON matches}";
        builtins.head matches;
    place = name: {
      target ? targetFor name member reservation,
      machine,
      key ? name,
      host ? null,
      member ? null,
      reservation ? null,
    }: let
      location = targets.${target} or (throw "Unknown Incus target ${target} for ${name}");
      inherit (location) manager controller;
      project = location.project or (location.fabric.project or "default");
      logicalName = projectLogicalName project key;
      fabric = location.fabric or null;
      endpoint =
        if fabric == null
        then null
        else if member != null
        then fabric.members.${member} or (throw "Unknown member ${member} on ${fabric.name}")
        else fabric.reservations.${reservation} or (throw "Unknown reservation ${reservation} on ${fabric.name}");
      family =
        location.family or (
          if endpoint != null && builtins.attrNames endpoint.addresses == ["ipv6"]
          then "ipv6"
          else "ipv4"
        );
      attached =
        if fabric == null
        then machine
        else
          machine
          // {
            network =
              lib.mapAttrs (_: address: {
                inherit address;
                filtering = true;
              })
              endpoint.addresses;
          };
      legacyAddress =
        if family == "ipv4"
        then machine.ipv4Address or null
        else null;
      address = attached.network.${family}.address or legacyAddress;
      instance = machine.name or key;
      parent = location.parent or manager;
      jump = location.proxyJump or parent;
    in
      assert lib.assertMsg (
        if fabric == null
        then member == null && reservation == null
        else (member == null) != (reservation == null)
      ) "Incus placement ${name} must select exactly one fabric member or reservation on its target";
      assert lib.assertMsg (fabric == null || !(machine ? network || machine ? ipv4Address)) "Incus placement ${name} already gets its addresses from ${fabric.name}";
      assert lib.assertMsg (validId controller && validId manager && validId project && project != "global" && validId key && validId instance) "Invalid Incus placement for ${name}";
      assert lib.assertMsg (host == null || (builtins.isAttrs host && !lib.any (field: builtins.hasAttr field host) ["target" "resourceId" "parent" "proxyJump"])) "Incus host ${name} cannot override its assignment";
      assert lib.assertMsg (host == null || (validId name && parent != name && jump != name)) "Invalid Incus inventory host ${name}";
      assert lib.assertMsg (host == null || (builtins.elem family ["ipv4" "ipv6"] && validId address)) "Incus host ${name} needs a ${family} address"; {
        inherit name target controller manager project key logicalName instance;
        machine = attached;
        endpoint =
          if fabric == null
          then null
          else {
            fabric = fabric.name;
            inherit (fabric) prefixes;
            inherit (endpoint) addresses;
          };
        physicalHost = location.physicalHost or null;
        state = machine.state or "running";
        reconcilePolicy = machine.reconcilePolicy or "auto";
        inventory =
          if host == null
          then null
          else
            host
            // {
              target = address;
              resourceId = logicalName;
            }
            // lib.optionalAttrs (parent != null) {parent = parent;}
            // lib.optionalAttrs (jump != null) {proxyJump = jump;};
      };
    placements = lib.mapAttrs place instances;
    rows = builtins.attrValues placements;
    # Normalize only the ownership key, not the machine or inventory address.
    addresses = lib.concatMap (row:
      lib.mapAttrsToList (family: address: {
        inherit (row) manager logicalName;
        inherit (row.endpoint) fabric;
        address =
          if family == "ipv6"
          then (lib.network.ipv6.fromString address).address
          else address;
      }) (row.endpoint.addresses or {}))
    rows;
    managers = builtins.groupBy (row: row.manager) rows;
    managerConfigs = lib.mapAttrs (_: managed: let
      projects = builtins.groupBy (row: row.project) managed;
    in
      lib.mapAttrs (_: guests: {
        instances = builtins.listToAttrs (map (row: lib.nameValuePair row.key row.machine) guests);
      })
      projects)
    managers;
  in
    assert uniqueAssignments (row: [row.manager row.logicalName]) rows;
    assert uniqueAssignments controllerIdentity rows;
    assert uniqueAssignments (row: [row.fabric row.address]) addresses;
    assert lib.assertMsg (lib.all (group: lib.all (row: row.controller == (builtins.head group).controller) group) (builtins.attrValues managers)) "An Incus manager cannot manage multiple controllers"; {
      assignments = placements;
      managers = managerConfigs;
      hosts = lib.mapAttrs (_: row: row.inventory) (lib.filterAttrs (_: row: row.inventory != null) placements);
    };

  defaultVideoGid =
    if config == null
    then null
    else config.users.groups.video.gid;
  defaultRenderGid =
    if config == null
    then null
    else config.users.groups.render.gid;

  mkUnixCharDevice = {
    source,
    path ? source,
    gid ? null,
    extraProperties ? {},
  }: {
    type = "unix-char";
    source = source;
    path = path;
    extraProperties =
      lib.optionalAttrs (gid != null) {
        gid = toString gid;
      }
      // extraProperties;
  };

  mkGpuDevices = {
    card ? null,
    render ? null,
    kfd ? false,
    videoGid ? defaultVideoGid,
    renderGid ? defaultRenderGid,
    cardName ?
      if card == null
      then null
      else "dev-dri-card-${toString card}",
    renderName ?
      if render == null
      then null
      else "dev-dri-render-${toString render}",
    kfdName ? "kfd",
  }:
    lib.optionalAttrs (card != null) {
      ${cardName} = mkUnixCharDevice {
        source = "/dev/dri/card${toString card}";
        gid = videoGid;
      };
    }
    // lib.optionalAttrs (render != null) {
      ${renderName} = mkUnixCharDevice {
        source = "/dev/dri/renderD${toString render}";
        gid = renderGid;
      };
    }
    // lib.optionalAttrs kfd {
      ${kfdName} = mkUnixCharDevice {
        source = "/dev/kfd";
        gid = renderGid;
      };
    };

  mkIncusProxy = {
    connectHost,
    listenHost ? "127.0.0.1",
    listenPort ? 8443,
    connectPort ? listenPort,
    bind ? "instance",
    extraProperties ? {},
  }: {
    type = "proxy";
    extraProperties =
      {
        inherit bind;
        listen = "tcp:${listenHost}:${toString listenPort}";
        connect = "tcp:${connectHost}:${toString connectPort}";
      }
      // extraProperties;
  };

  mkCertDelegation = name: {
    type = "disk";
    certDelegation = name;
  };

  mkLxc = {
    name,
    ipv4Address ? null,
    network ? null,
    image ? null,
    startPriority ? null,
    removalPolicy ? null,
    adopt ? null,
    recreateTag ? null,
    privileged ? false,
    nestedContainers ? false,
    interceptMounts ? false,
    interceptMountShift ? true,
    stateVolumeSize ? null,
    limits ? {},
    extraConfig ? {},
    extraDevices ? {},
  }:
    {
      name = name;
      limits = limits;
      config =
        {
          "security.privileged" =
            if privileged
            then "true"
            else "false";
          "security.syscalls.intercept.mknod" = "true";
          "security.syscalls.intercept.setxattr" = "true";
        }
        // lib.optionalAttrs nestedContainers {
          "security.nesting" = "true";
        }
        // lib.optionalAttrs interceptMounts {
          "security.syscalls.intercept.mount" = "true";
        }
        // lib.optionalAttrs (interceptMounts && interceptMountShift) {
          "security.syscalls.intercept.mount.shift" = "true";
        }
        // extraConfig;
      devices =
        {
          state = {
            source = name;
            path = "/var/lib";
            removalPolicy = "keep";
            extraProperties = lib.optionalAttrs (stateVolumeSize != null) {
              size = stateVolumeSize;
            };
          };
        }
        // lib.optionalAttrs nestedContainers {
          fuse = mkUnixCharDevice {
            source = "/dev/fuse";
          };
        }
        // extraDevices;
    }
    // lib.optionalAttrs (ipv4Address != null) {
      ipv4Address = ipv4Address;
    }
    // lib.optionalAttrs (network != null) {
      network = network;
    }
    // lib.optionalAttrs (image != null) {
      image = image;
    }
    // lib.optionalAttrs (startPriority != null) {
      startPriority = startPriority;
    }
    // lib.optionalAttrs (removalPolicy != null) {
      removalPolicy = removalPolicy;
    }
    // lib.optionalAttrs (adopt != null) {
      adopt = adopt;
    }
    // lib.optionalAttrs (recreateTag != null) {
      recreateTag = recreateTag;
    };

  certsForUsers = users: import ./certs.nix {users = users;};

  mkUserCertsForProjects = {
    users,
    root,
    projects,
    certPath,
    keyPath,
    pfxPath,
    extraKeyRecipients ? [],
    keyType ? "ecdsa-p256",
    days ? 3650,
  }: let
    certs = certsForUsers users;
  in
    certs.mkUserCertsForProjects {
      root = root;
      projects = projects;
      mkUserCert = {
        user,
        projects,
      }:
        certs.mkUserCertWithKeys {
          inherit days keyType projects user;
          cert = certPath user;
          inherit extraKeyRecipients;
          key = keyPath user;
          pfx = pfxPath user;
        };
    };
in {
  inherit certsForUsers compareAssignments instanceAssignments mkCertDelegation mkGpuDevices mkIncusProxy mkLxc mkUserCertsForProjects projectFleet projectInstanceEntries;
  certs = import ./certs.nix;
}
