# Applied to the target's nixosConfigurations, including under a proposed lock.
configs: let
  instance = _: inst: let
    source = inst.renderedSource or inst.source;
    manifest =
      if builtins.isPath inst.source
      then inst.source
      else inst.imageUpdateManifest or null;
  in {
    source =
      if builtins.isPath source
      then builtins.readFile source
      else source;
    sourcePath =
      if manifest == null
      then null
      else toString manifest;
    imageUpdateHolds = inst.imageUpdateHolds or {};
  };
  definition = def: {
    file = def.file;
    instances = builtins.mapAttrs (_: stack: builtins.attrNames (stack.instances or {})) def.value;
  };
in
  builtins.mapAttrs (name: cfg: let
    inherit (cfg._module.specialArgs) inputs;
  in {
    # Replicas can share a machine hostname, but not image holds.
    hostName = name;
    stackName = cfg._module.specialArgs.stack.name or "";
    repoSource = toString inputs.self.outPath;
    imageInputs.az = {
      root = toString inputs.az.outPath;
      rev = inputs.az.rev or null;
    };
    definitions = map definition cfg.options.services.podman-compose.definitionsWithLocations;
    podmanSources = builtins.mapAttrs (_: stack: builtins.mapAttrs instance stack.instances) cfg.config.services.podman-compose;
  })
  configs
