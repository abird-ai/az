{
  ab,
  lib,
}: let
  inherit (ab.runtime.podman.projection {inherit lib;}) factFor;
in
  config: logical: let
    claims = config._ab.nixos.serviceBindings.${logical} or [];
    units = builtins.filter (entry:
      entry.name == logical || (entry.scope == "user" && entry.user != null && entry.name == "${entry.user}:${logical}"))
    config._ab.nixos.registeredUnits;
    instances = builtins.concatMap (stack:
      lib.optional (stack.instances ? ${logical})
      (factFor {
        inherit stack;
        serviceName = logical;
        service = stack.instances.${logical};
        facts = config._ab.runtime.podman.facts;
      }).name) (builtins.attrValues (config.services.podman-compose or {}));
  in
    if builtins.length claims > 1
    then throw "duplicate service binding claims for ${logical}: ${lib.concatStringsSep ", " claims}"
    else claims ++ map (entry: entry.name) units ++ instances
