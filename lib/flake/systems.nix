{
  ab,
  config,
  fleet,
  hostFor,
  inputs,
  inventory,
  lib,
  nixosModulesFor,
  overlaysFor,
  projectionDomains,
  runtimeProjectionCloseouts,
  stacks,
}: let
  machineProfiles = fleet.profiles or {};
  defaultProfile = fleet.defaultProfile or null;
  inputSets = ab.repo.inputSets {lib = lib;} {
    inherit inputs overlaysFor;
    definitions =
      {
        default = {
          nixpkgs = "nixpkgs";
          homeManager = "home-manager";
          agenix = "agenix";
          disko = "disko";
          vscodeExt = "vscode-ext";
        };
      }
      // (fleet.inputSets or {});
  };
  repoModules = ab.repo.modules {
    inherit lib stacks;
    repoModules = config.modules;
  };
  inventoryNixCache = inventory.config.registries.nix or null;
  repositoryNix = {
    caches = config.nix.caches;
    substituters = lib.unique (
      lib.optional (inventoryNixCache != null && !(builtins.elem inventoryNixCache.url (map (cache: cache.url) (builtins.attrValues config.nix.caches)))) inventoryNixCache.url
      ++ config.nix.substituters
    );
    trustedPublicKeys = config.nix.trustedPublicKeys;
  };
  mkNixosSystem = {
    hostName,
    inputSet ? inputSets.default,
    machineProfile ? (
      if defaultProfile == null
      then null
      else machineProfiles.${defaultProfile}
    ),
    modules,
    stack ? null,
    system ? "x86_64-linux",
  }: let
    hostPkgs = import inputSet.nixpkgs {
      system = system;
      overlays = inputSet.overlays;
    };
    host = hostFor hostPkgs;
    nixosModules = nixosModulesFor hostPkgs;
    selectedAccounts =
      if stack == null
      then config.shared.accounts or null
      else stack.accounts or null;
    accounts =
      if ab.stack.accounts.isAccounts selectedAccounts
      then selectedAccounts
      else if stack == null
      then throw "stack-independent system ${hostName} requires a valid repository.shared.accounts contract"
      else throw "stack ${stack.name or hostName} requires a valid accounts contract";
    repository = {
      inherit (config) fabrics shared;
      inherit (host) ingress;
      inherit inventory stacks;
      nix = ab.repo.cache.forHost {
        policy = repositoryNix;
        host = hostName;
        fabric = stack.network.fabric or null;
      };
    };
    sharedArgs = {
      inherit accounts inputSet inputSets machineProfile machineProfiles repository stack;
      inputs = inputSet.inputs;
    };
  in
    inputSet.nixpkgs.lib.nixosSystem {
      system = system;
      specialArgs =
        sharedArgs
        // {
          inherit (host) ab repoPkgs;
          inherit hostName system runtimeProjectionCloseouts;
          abNixosPkgs = hostPkgs;
          abNixosUser =
            if stack == null
            then null
            else stack.service.user;
          abNixosPolicy =
            if stack == null
            then null
            else {
              identityFor = serviceName:
                stack.identity.mk {
                  name = serviceName;
                  suffix = stack.identity.serviceSuffix;
                };
              nats = stack.nats;
              postgres = stack.postgres;
            };
          serviceMoveContract = projectionDomains.contracts.serviceMoves;
          projectionAdmission = projectionDomains.admission;
          phaseProjections = projectionDomains.phaseProjection.documents;
        };
      modules =
        [
          inputSet.homeManager.nixosModules.home-manager
          inputSet.agenix.nixosModules.default
          {nixpkgs.overlays = inputSet.overlays;}
          host.podmanModule
        ]
        ++ repoModules.modulesFor stack
        ++ [
          ab.services.modules.azAgentNixosAdapter
          ab.services.modules.rolloutHealth
          {
            imports = builtins.attrValues (builtins.removeAttrs nixosModules ["default"]);
            system.configurationRevision = inputs.self.rev or null;
            home-manager.extraSpecialArgs = sharedArgs;
          }
        ]
        ++ lib.optional (machineProfile != null) machineProfile.module
        ++ modules;
    };
in {
  inherit inputSets machineProfiles mkNixosSystem stacks;
}
