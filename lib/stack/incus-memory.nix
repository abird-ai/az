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

  guest = name: assignments.${name} or (throw "Unknown Incus controller guest ${name}");
  hardLimit = name: let
    memory = (guest name).machine.limits.memory or {};
    limit = bytes "guest ${name}" (memory.max or null);
  in
    assert require (memory.enforce or "hard" == "hard" && limit > 0) "guest ${name} needs a positive hard memory ceiling"; limit;

  nested = controller: hasAttr controller nestedControllers;
  # The management host and proxy jump do not identify the RAM owner.
  checkAncestry = physical: seen: controller:
    if !nested controller
    then true
    else let
      name = nestedControllers.${controller}.guest;
      parent = guest name;
    in
      assert require (!elem controller seen) "nested controller cycle at ${controller}";
      assert require (parent.physicalHost == physical) "controller ${controller} and guest ${name} disagree on physical host";
        checkAncestry physical (seen ++ [controller]) parent.controller;
  byController = groupBy (row: row.controller) (attrValues assignments);
  validController = controller: let
    rows = byController.${controller};
    host = (builtins.head rows).physicalHost;
  in
    require (validation.isNonEmptyString host && hasAttr host physicalHosts) "controller ${controller} needs a known physical host"
    && require (builtins.all (row: row.physicalHost == host) rows) "controller ${controller} spans physical hosts"
    && checkAncestry host [] controller;
  direct = groupBy (row: row.physicalHost) (filter (row: !nested row.controller) (attrValues assignments));

  envelope = context: capacityBytes: reserve: rows: let
    reserveBytes = bytes "${context} reserve" reserve;
    remainingBytes =
      foldl' (left: row: let
        amount = hardLimit row.name;
      in
        assert require (amount <= left) "${context} lacks memory for ${row.name}: needs ${toString amount} bytes, ${toString left} available";
          left - amount)
      (capacityBytes - reserveBytes)
      rows;
  in
    assert require (capacityBytes > 0 && reserveBytes <= capacityBytes) "${context} has an invalid memory envelope"; {
      inherit capacityBytes reserveBytes remainingBytes;
      allocatedBytes = capacityBytes - reserveBytes - remainingBytes;
      guests = map (row: row.name) rows;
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
    }:
      envelope "controller ${name}" (hardLimit guest) reserve (byController.${name} or []))
    nestedControllers;
  };
in
  assert builtins.all validController (attrNames byController);
    builtins.seq (uniqueStrings "nested controller guests" (map (c: c.guest) (attrValues nestedControllers)))
    (builtins.deepSeq report report)
