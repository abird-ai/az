{validation}: let
  inherit (validation.mk "invalid access selectors") require requireOnly uniqueStrings;
  requireProtocol = protocol: require (builtins.elem protocol ["tcp" "udp"]) "service access protocol must be tcp or udp";
  selectorList = context: value: let
    values =
      if builtins.isAttrs value
      then [value]
      else value;
  in
    assert require (builtins.isList values && values != [] && builtins.all builtins.isAttrs values) "${context} must be a selector or nonempty selector list"; values;
  distinct = context: values:
    builtins.foldl' (seen: value:
      assert require (!builtins.elem value seen) "${context} duplicates a selector";
        seen ++ [value]) []
    values;
in rec {
  # Preserve singleton syntax at the logical contract boundary.
  mapSelectors = context: f: value: let
    mapped = map f (selectorList context value);
  in
    if builtins.isAttrs value
    then builtins.head mapped
    else mapped;

  names = context: attrs: singular: plural: fallback:
    assert require (!(builtins.hasAttr singular attrs && builtins.hasAttr plural attrs)) "${context} cannot specify both ${singular} and ${plural}"; let
      values = uniqueStrings context (
        if builtins.hasAttr singular attrs
        then [attrs.${singular}]
        else attrs.${plural} or fallback
      );
    in
      assert require (values != []) "${context} must not be empty"; values;

  # Admission comes from the registry. Trace the assigned roles, not a
  # co-located container's host alias or the registry's active group.
  forService = {
    contract,
    serviceRegistry,
    client,
    service,
    portName,
    protocol,
  }: let
    listener = serviceRegistry.clientEndpointForService {inherit client service portName;};
    placement = name: let
      role = serviceRegistry.roleForService name;
      group = serviceRegistry.placementForService name;
      inherit (serviceRegistry.hostIdentityForGroup role group) fabric;
      address = contract.roles.${role}.addresses.${fabric}.${contract.preferredServiceFamily} or null;
      assigned = fabric != null && address != null && address == serviceRegistry.ipForService name;
    in
      assert require assigned "service ${name} needs a matching fabric assignment"; {
        inherit role group fabric;
      };
    source = placement client;
    destination = placement service;
    matches = side: selector:
      side.fabric == selector.fabric && (selector.role == null || side.role == selector.role);
    covers = edge:
      matches source edge.source
      && matches destination edge.destination
      && builtins.elem listener.port (edge."${protocol}Ports" or []);
  in
    assert requireProtocol protocol;
      builtins.deepSeq [listener.port source destination] rec {
        inherit source destination protocol;
        endpoint = listener;
        inherit (listener) port;
        sameFabric = source.fabric == destination.fabric;
        grants = map (edge: {inherit (edge) id logicalEdge;}) (builtins.filter covers contract.access);
        missingGrant = !sameFabric && grants == [];
      };

  forListener = {
    contract,
    serviceRegistry,
    service,
    portName,
    protocol,
  }: let
    trace = client: {
      name = client;
      value = forService {inherit contract serviceRegistry client service portName protocol;};
    };
    clients = builtins.listToAttrs (map trace (serviceRegistry.allowedClientsFor service portName));
  in
    assert requireProtocol protocol;
      builtins.seq clients {
        inherit clients;
        missing = builtins.filter (client: clients.${client}.missingGrant) (builtins.attrNames clients);
      };

  # Every source reaches every destination, with exactly the declared ports.
  expand = endpointKey: edge:
    assert require (builtins.isAttrs edge && edge ? from && edge ? to) "access requires from and to";
    assert requireOnly ["id" "from" "to" "tcp" "udp"] edge "access"; let
      expandSelector = context: selector:
        assert requireOnly ["fabric" "fabrics" endpointKey] selector context;
        assert require (!(builtins.hasAttr endpointKey selector) || (builtins.isString selector.${endpointKey} && selector.${endpointKey} != "")) "${context} ${endpointKey} must be a nonempty string";
          map (fabric: (builtins.removeAttrs selector ["fabrics"]) // {fabric = fabric;})
          (names context selector "fabric" "fabrics" []);
      side = name: distinct name (builtins.concatMap (expandSelector name) (selectorList name edge.${name}));
      sources = side "from";
      destinations = side "to";
    in
      builtins.concatMap (from: map (to: edge // {inherit from to;}) destinations) sources;
}
