{
  accessSelectors,
  mkContract,
  addressBases,
  definitions,
  registryFor,
  preferredServiceFamily ?
    if addressBases ? ipv4
    then "ipv4"
    else "ipv6",
}: let
  unique = values:
    builtins.foldl' (
      result: value:
        if builtins.elem value result
        then result
        else result ++ [value]
    ) []
    values;
  checkedAttrs = context: allowed: attrs: let
    unknown = builtins.filter (name: !builtins.elem name allowed) (builtins.attrNames attrs);
  in
    if unknown == []
    then attrs
    else throw "Unknown ${context} attributes: ${builtins.toJSON unknown}";
  validSubnetId = value: let
    parsed = builtins.tryEval (builtins.fromJSON (toString value));
  in
    parsed.success
    && builtins.isInt parsed.value
    && parsed.value >= 0
    && parsed.value <= 255;
  validIpv4Part = value: let
    parsed = builtins.tryEval (builtins.fromJSON value);
  in
    parsed.success
    && builtins.isInt parsed.value
    && parsed.value >= 0
    && parsed.value <= 255;
  validAddressBase = family: base:
    builtins.isString base
    && (
      if family == "ipv4"
      then let
        parts = builtins.match "([0-9]{1,3})\\.([0-9]{1,3})" base;
      in
        parts != null && builtins.all validIpv4Part parts
      else if family == "ipv6"
      then builtins.match "([0-9a-fA-F]{1,4}:){2}[0-9a-fA-F]{1,4}" base != null
      else false
    );
  enabledFamilies = builtins.attrNames addressBases;
  validAddressBases =
    enabledFamilies
    != []
    && builtins.all (family: validAddressBase family addressBases.${family}) enabledFamilies;
  familyAttrs = make:
    builtins.listToAttrs (
      map (family: {
        name = family;
        value = make family;
      })
      enabledFamilies
    );
  addressSpaces = familyAttrs (
    family:
      if family == "ipv4"
      then "${addressBases.ipv4}.0.0/16"
      else if family == "ipv6"
      then "${addressBases.ipv6}::/48"
      else throw "Unsupported fabric address family ${family}"
  );
  prefixFor = family: subnetId:
    if family == "ipv4"
    then "${addressBases.ipv4}.${toString subnetId}.0/24"
    else if family == "ipv6"
    then "${addressBases.ipv6}:${toString subnetId}::/64"
    else throw "Unsupported fabric address family ${family}";

  definitionNames = builtins.attrNames definitions;
  firstDefinition =
    if definitionNames == []
    then throw "A fabric stack requires at least one stack definition"
    else definitions.${builtins.head definitionNames};
  roleDefinitionsFor = definition:
    builtins.mapAttrs (_role: spec: {
      addressId = toString spec.octet;
      host = spec.host;
    })
    (registryFor definition).roles;
  roles = roleDefinitionsFor firstDefinition;
  consistentRoleDefinitions = builtins.all (
    definition: roleDefinitionsFor definition == roles
  ) (builtins.attrValues definitions);

  primaryFabricName = definition: definition.network.name or definition.stackName;
  endpointFabricName = definition: group:
    if definition.endpointGroups.${group} ? network
    then definition.endpointGroups.${group}.network.name or "${definition.stackName}-${group}"
    else primaryFabricName definition;
  endpointMetadata = endpoint: builtins.removeAttrs endpoint ["network"];
  primaryEndpoint = definition:
    builtins.removeAttrs definition.network [
      "kind"
      "members"
      "name"
      "project"
      "reservations"
      "routerHost"
      "segments"
      "state"
      "subnetId"
    ]
    // {fabric = primaryFabricName definition;};
  endpointDeclaration = definition: group:
    endpointMetadata definition.endpointGroups.${group}
    // {fabric = endpointFabricName definition group;};

  memberRolesFor = stackDefinition: fabricDefinition: let
    defaults = builtins.attrNames stackDefinition.instances;
    members = checkedAttrs "fabric members" ["exclude" "include"] (fabricDefinition.members or {});
    include = members.include or [];
    exclude = members.exclude or [];
    unknownExclusions = builtins.filter (role: !builtins.elem role defaults) exclude;
  in
    if unknownExclusions != []
    then throw "Fabric member exclusions are not stack instances: ${builtins.toJSON unknownExclusions}"
    else unique (builtins.filter (role: !builtins.elem role exclude) defaults ++ include);
  normalizeReservation = name: rawReservation: let
    reservation =
      checkedAttrs "fabric reservation ${name}" [
        "addressId"
        "host"
        "role"
        "state"
      ] (
        if builtins.isAttrs rawReservation
        then rawReservation
        else {addressId = rawReservation;}
      );
  in
    reservation
    // {
      addressId = toString reservation.addressId;
      host = reservation.host or name;
    };
  normalizeFabric = stackDefinition: rawDefinition: let
    fabricDefinition =
      checkedAttrs "fabric network" [
        "kind"
        "members"
        "name"
        "nodeLabel"
        "priority"
        "project"
        "reservations"
        "routerHost"
        "state"
        "subnetId"
      ]
      rawDefinition;
  in
    if !validSubnetId (fabricDefinition.subnetId or null)
    then throw "Fabric subnetId must be an integer from 0 through 255"
    else
      {
        kind = fabricDefinition.kind or "bridge";
        project = fabricDefinition.project or stackDefinition.stackName;
        prefixes = familyAttrs (family: prefixFor family fabricDefinition.subnetId);
        memberRoles = memberRolesFor stackDefinition fabricDefinition;
        reservations = builtins.mapAttrs normalizeReservation (fabricDefinition.reservations or {});
      }
      // (
        if fabricDefinition ? routerHost
        then {routerHost = fabricDefinition.routerHost;}
        else {}
      )
      // (
        if fabricDefinition ? state
        then {state = fabricDefinition.state;}
        else {}
      );
  # Split existing membership, never replicate a role or allocate new IDs.
  networkEntries = definition: name: network: let
    base = normalizeFabric definition (builtins.removeAttrs network ["segments"]);
    segments = network.segments or {};
    extras = map (id: let
      segment = checkedAttrs "segment ${id}" ["kind" "project" "roles" "routerHost" "subnetId"] segments.${id};
      memberRoles = segment.roles or [];
    in
      if builtins.match "[a-zA-Z0-9][a-zA-Z0-9._-]*" id == null || !builtins.isList memberRoles || !builtins.all (role: builtins.elem role base.memberRoles) memberRoles
      then throw "Invalid segment ${id} or unknown member roles on ${name}"
      else {
        name = id;
        value =
          (normalizeFabric definition ({
              kind = "routed";
              project = base.project;
            }
            // builtins.removeAttrs segment ["roles"]))
          // {inherit memberRoles;};
      })
    (builtins.attrNames segments);
    placed = builtins.concatMap (s: s.value.memberRoles) extras;
    reserved = map (reservation: reservation.role or null) (builtins.attrValues base.reservations);
  in
    if builtins.length placed != builtins.length (unique placed) || builtins.any (role: builtins.elem role reserved) placed
    then throw "A role cannot occupy multiple segments of ${name}"
    else {
      inherit name;
      entries =
        [
          {
            inherit name;
            value = base // {memberRoles = builtins.filter (role: !builtins.elem role placed) base.memberRoles;};
          }
        ]
        ++ extras;
    };
  networks = builtins.concatMap (definition:
    [(networkEntries definition (primaryFabricName definition) definition.network)]
    ++ builtins.concatMap (group: let
      endpoint = definition.endpointGroups.${group};
    in
      if endpoint ? network
      then [(networkEntries definition (endpointFabricName definition group) endpoint.network)]
      else [])
    (builtins.attrNames definition.endpointGroups))
  (builtins.attrValues definitions);
  fabricEntries = builtins.concatMap (network: network.entries) networks;
  networkFabrics = builtins.listToAttrs (map (network: {
      inherit (network) name;
      value = map (entry: entry.name) network.entries;
    })
    networks);
  fabricForRole = base: role:
    builtins.foldl' (selected: id:
      if builtins.elem role fabrics.${id}.memberRoles
      then id
      else selected)
    base (networkFabrics.${base} or [base]);
  fabricNames = map (entry: entry.name) fabricEntries;
  fabrics =
    if builtins.length (unique fabricNames) != builtins.length fabricNames
    then throw "Fabric names must be unique: ${builtins.toJSON fabricNames}"
    else builtins.listToAttrs fabricEntries;

  fabricForGroup = definition: group:
    if !builtins.hasAttr group definition.endpointGroups
    then throw "Unknown endpoint group ${definition.stackName}.${group}"
    else endpointFabricName definition group;
  normalizeAccess = definition: id: rawDeclaration: let
    declaration = checkedAttrs "fabric access rule ${id}" ["from" "tcp" "to" "udp"] rawDeclaration;
    normalizeSelector = source: raw: let
      context = "fabric access ${
        if source
        then "source"
        else "destination"
      } ${id}";
      selector = checkedAttrs context (["endpointGroup" "endpointGroups" "role" "segment" "segments"]
        ++ (
          if source
          then []
          else ["stack"]
        ))
      raw;
      target =
        if source
        then definition
        else if builtins.isString (selector.stack or null) && builtins.hasAttr selector.stack definitions
        then definitions.${selector.stack}
        else throw "Unknown destination stack for ${context}";
      groups = accessSelectors.names context selector "endpointGroup" "endpointGroups" [target.activeEndpointGroup];
      # Existing subnet-wide grants stay on the original subnet. A role
      # follows its placement, but new subnet-wide access must name it.
      selectedFabrics =
        if selector ? segment || selector ? segments
        then let
          base = fabricForGroup target (builtins.head groups);
          ids = accessSelectors.names context selector "segment" "segments" [];
        in
          if selector ? role || builtins.length groups != 1 || !builtins.all (id: builtins.elem id networkFabrics.${base}) ids
          then throw "${context} must name segments of one endpoint group without a role"
          else ids
        else
          map (group: let
            base = fabricForGroup target group;
          in
            if selector ? role
            then fabricForRole base selector.role
            else base)
          groups;
    in
      (
        if !source && builtins.length selectedFabrics == 1
        then {fabric = builtins.head selectedFabrics;}
        else {fabrics = selectedFabrics;}
      )
      // (
        if selector ? role
        then {role = selector.role;}
        else {}
      );
  in
    {
      id = id;
      from = accessSelectors.mapSelectors "access ${id} from" (normalizeSelector true) (declaration.from or {});
      to = accessSelectors.mapSelectors "access ${id} to" (normalizeSelector false) declaration.to;
    }
    // (
      if declaration ? tcp
      then {tcp = declaration.tcp;}
      else {}
    )
    // (
      if declaration ? udp
      then {udp = declaration.udp;}
      else {}
    );
  access =
    builtins.concatMap (
      stackName: let
        definition = definitions.${stackName};
      in
        map (
          id: normalizeAccess definition id definition.access.${id}
        ) (builtins.attrNames (definition.access or {}))
    )
    definitionNames;

  contract =
    if !validAddressBases
    then throw "Fabric address bases must describe valid IPv4 /16 or IPv6 /48 spaces"
    else if !consistentRoleDefinitions
    then throw "Stack definitions in one config family must share role host and address definitions"
    else
      mkContract {
        inherit
          access
          addressSpaces
          enabledFamilies
          fabrics
          preferredServiceFamily
          roles
          ;
      };
  fabricFor = name:
    contract.fabrics.${name}
    // {
      fabric = name;
    };
  hydrateEndpoint = endpoint:
    fabricFor endpoint.fabric
    // endpoint
    // {
      project = endpoint.project or contract.fabrics.${endpoint.fabric}.project;
      prefixes = contract.fabrics.${endpoint.fabric}.prefixes;
    };
  endpointFor = definition: endpointGroup:
    hydrateEndpoint (
      if endpointGroup == null
      then primaryEndpoint definition
      else endpointDeclaration definition endpointGroup
    );
  endpointRoleSpecs = endpoint: let
    fabric = contract.fabrics.${endpoint.fabric};
    members =
      builtins.mapAttrs (_role: member: {
        address = member.addresses.${contract.preferredServiceFamily};
        addresses = member.addresses;
      })
      fabric.members;
    reservations = builtins.listToAttrs (
      map (reservation: {
        name = reservation.role;
        value = {
          address = reservation.addresses.${contract.preferredServiceFamily};
          addresses = reservation.addresses;
          host = reservation.host;
        };
      }) (
        builtins.filter (reservation: reservation ? role) (builtins.attrValues fabric.reservations)
      )
    );
  in
    members // reservations;
in rec {
  inherit contract;

  # Routing includes every segment. DNS and TLS trust do not.
  trustedPrefixes = builtins.concatMap (family:
    map (name: contract.fabrics.${name}.prefixes.${family}) (builtins.attrNames networkFabrics))
  enabledFamilies;

  endpointGroupsFor = definition:
    builtins.mapAttrs (group: _endpoint: let
      hydrated = endpointFor definition group;
    in
      hydrated
      // {
        roles = builtins.foldl' (result: id: let
          extra = fabricFor id;
        in
          result // builtins.mapAttrs (_: member: member // {inherit (extra) fabric project prefixes;}) (endpointRoleSpecs extra))
        (endpointRoleSpecs hydrated) (builtins.tail networkFabrics.${hydrated.fabric});
      })
    definition.endpointGroups;

  resolveDependencyEndpoint = {
    declaration,
    name,
    definition,
    ...
  }: let
    placement =
      if declaration ? placement
      then {stack = definition.stackName;} // declaration.placement
      else {stack = declaration.stack;};
    placementDefinition = definitions.${placement.stack};
    placementGroup = placement.endpointGroup or declaration.endpointGroup or placementDefinition.activeEndpointGroup;
    base = endpointFor placementDefinition placementGroup;
    selected = fabricForRole base.fabric name;
    overrides = declaration.endpoint or {};
    endpoint =
      if selected == base.fabric
      then hydrateEndpoint (base // overrides)
      else base // fabricFor selected;
    addresses = contract.roles.${name}.addresses.${endpoint.fabric};
    resolved = {
      inherit addresses;
      address = addresses.${contract.preferredServiceFamily};
      inherit (endpoint) fabric prefixes project;
    };
  in
    assert selected
    == base.fabric
    || builtins.intersectAttrs resolved overrides == builtins.intersectAttrs overrides resolved
    || throw "Dependency ${name} conflicts with its assignment on ${selected}";
      resolved // {nodeLabel = endpoint.nodeLabel or placementGroup;} // overrides;

  mkProjection = {
    dependencyRoles,
    ownedRoles,
    definition,
    ...
  }: let
    network = endpointFor definition null;
    fabric = network.fabric;
    instances = builtins.mapAttrs (role: spec: let
      selected = fabricForRole fabric role;
      segment = fabricFor selected;
      addresses = contract.roles.${role}.addresses.${selected};
    in
      spec
      // {
        inherit role addresses;
        address = addresses.${contract.preferredServiceFamily};
        resourceId = "${segment.project}.${spec.host}";
      }
      // (
        if selected == fabric
        then {}
        else {inherit (segment) fabric;}
      ))
    ownedRoles;
  in {
    network =
      network
      // {
        access = builtins.filter (rule: builtins.elem rule.source.fabric networkFabrics.${fabric}) contract.access;
        enabledFamilies = contract.enabledFamilies;
        preferredServiceFamily = contract.preferredServiceFamily;
      };
    topology = {
      inherit instances;
      dependencies = builtins.mapAttrs (
        role: declaration:
          declaration // {inherit (dependencyRoles.${role}) endpoint;}
      ) (definition.dependencies or {});
    };
    infra.incus.stateVolumeSize = definition.stateVolumeSize or null;
  };
}
