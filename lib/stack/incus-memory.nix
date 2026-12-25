# Inspect declared hard limits, not actual RAM use or available capacity.
{validation}: {
  assignments,
  physicalHosts,
  nestedControllers ? {},
}: let
  inherit (validation.mk "invalid Incus memory plan") require uniqueStrings;
  inherit (builtins) attrNames attrValues elem filter foldl' groupBy hasAttr mapAttrs;
  inherit (import ./units.nix) sizeToBytes;
  bytes = context: size:
    assert require (builtins.isString size && !builtins.hasContext size) "${context} needs an absolute memory size";
      sizeToBytes size;

  allocations = mapAttrs (name: row: let
    memory = row.machine.limits.memory or {};
    limit = bytes "guest ${name}" (memory.max or null);
  in
    assert require (row.name == name) "assignment ${name} has a mismatched guest name";
    assert require (memory.enforce or "hard" == "hard" && limit > 0) "guest ${name} needs a positive hard memory ceiling"; {
      inherit name limit;
      inherit (row) controller physicalHost;
    })
  assignments;
  guestFor = name: allocations.${name} or (throw "Unknown Incus controller guest ${name}");

  nested = controller: hasAttr controller nestedControllers;
  # The management host and proxy jump do not identify the RAM owner.
  checkAncestry = physical: seen: controller:
    if !nested controller
    then true
    else let
      name = nestedControllers.${controller}.guest;
      parent = guestFor name;
    in
      assert require (!elem controller seen) "nested controller cycle at ${controller}";
      assert require (parent.physicalHost == physical) "controller ${controller} and guest ${name} disagree on physical host";
        checkAncestry physical (seen ++ [controller]) parent.controller;
  byController = groupBy (row: row.controller) (attrValues allocations);
  validController = controller: let
    rows = byController.${controller};
    host = (builtins.head rows).physicalHost;
  in
    require (validation.isNonEmptyString host && hasAttr host physicalHosts) "controller ${controller} needs a known physical host"
    && require (builtins.all (row: row.physicalHost == host) rows) "controller ${controller} spans physical hosts"
    && checkAncestry host [] controller;
  direct = groupBy (row: row.physicalHost) (filter (row: !nested row.controller) (attrValues allocations));

  envelope = context: capacityBytes: reserve: rows: let
    reserveBytes = bytes "${context} reserve" reserve;
    guestBytes = builtins.listToAttrs (map (row: {
        inherit (row) name;
        value = row.limit;
      })
      rows);
    guests = attrNames guestBytes;
    remainingBytes =
      foldl' (left: name: let
        amount = guestBytes.${name};
      in
        assert require (amount <= left) "${context} lacks memory for ${name}: needs ${toString amount} bytes, ${toString left} available";
          left - amount)
      (capacityBytes - reserveBytes)
      guests;
  in
    assert require (capacityBytes > 0 && reserveBytes <= capacityBytes) "${context} has an invalid memory envelope"; {
      inherit capacityBytes reserveBytes remainingBytes guests guestBytes;
      allocatedBytes = capacityBytes - reserveBytes - remainingBytes;
    };
  report = {
    physicalHosts = mapAttrs (name: {
      capacity,
      reserve,
    }:
      envelope "host ${name}" (bytes "host ${name}" capacity) reserve (direct.${name} or []))
    physicalHosts;
    nestedControllers = mapAttrs (name: {
      guest,
      reserve,
    }: let
      parent = guestFor guest;
    in
      envelope "controller ${name} in guest ${guest}" parent.limit reserve (byController.${name} or [])
      // {
        inherit guest;
        inherit (parent) physicalHost;
        parentController = parent.controller;
      })
    nestedControllers;
  };
in
  assert builtins.all validController (attrNames byController);
    builtins.seq (uniqueStrings "nested controller guests" (map (c: c.guest) (attrValues nestedControllers)))
    (builtins.deepSeq report report)
