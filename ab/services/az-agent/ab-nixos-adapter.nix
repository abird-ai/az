{
  registryModule,
  bindingAliasesOption,
}: {
  config,
  lib,
  ...
}: let
  groupedUnits = builtins.groupBy (entry: entry.name) config._ab.nixos.registeredUnits;
in {
  imports = [
    registryModule
    ./options.nix
  ];

  # Extend the typed service option only at the NixOS integration boundary.
  # Standalone agent runtime manifests and resource capability types need
  # no repository alias metadata.
  options.services.abird.az-agent.services = lib.mkOption {
    type = lib.types.attrsOf (lib.types.submodule {
      options.bindingAliases = bindingAliasesOption {inherit lib;};
    });
  };

  config = {
    services.abird.az-agent.services =
      lib.mapAttrs (
        _: entries: {
          units =
            map
            (entry:
              builtins.removeAttrs entry ["name"])
            entries;
        }
      )
      groupedUnits;

    _ab.nixos.serviceBindings = lib.mkMerge (lib.mapAttrsToList (name: resource:
      lib.genAttrs resource.bindingAliases (_: name))
    config.services.abird.az-agent.services);
  };
}
