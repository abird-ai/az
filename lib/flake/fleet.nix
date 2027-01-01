{
  ab,
  fleet,
  hostFor,
  inputs,
  lib,
  nixosModulesFor,
  overlaysFor,
}: let
  inherit (fleet) config;
  inherit (ab.core.validation.mk "invalid fleet") require;
  inherit (ab.stack.serviceStack) isServiceStack;
  # Only force the folded graph when the consumer opts into publication.
  deployment = assert require (!(config.deployment.inspectionOnly or false) || (fleet.deployment.inspectionOnly or false))
  "fleet.deployment must retain inspectionOnly from config.deployment";
    fleet.deployment;
  inventory =
    if builtins.isFunction fleet.inventory
    then fleet.inventory {inherit (config) stacks;}
    else fleet.inventory;
  phaseDirectory = fleet.phaseDirectory or null;
  projectionDomains = ab.repo.projectionDomains {
    inherit lib inventory;
    inherit (ab.stack) serviceStack;
    phaseProjectionFor = ab.stack.phase.projection;
    phaseProjectionDirectory = phaseDirectory;
    stacks = config.scopeStacks;
    inherit (config) scopeOwners scopeDefinitions;
    repositoryProjections = config.projections;
    extraAdapters = config.projectionAdapters;
    extraRuntimeAdapters = config.projectionRuntimeAdapters;
  };
  scopes = projectionDomains.effectiveStacks;
  stacks = config.materializeScopeStacks scopes;
  inherit (projectionDomains.contracts) serviceMoves servicePlacements;
  runtimeProjectionCloseouts = ab.repo.runtimeCloseouts {
    lib = lib;
    document = let
      catalog = phaseDirectory + "/meta/closeouts.json";
    in
      if phaseDirectory != null && builtins.pathExists catalog
      then lib.importJSON catalog
      else null;
  };
  systems = import ./systems.nix {
    inherit ab config fleet hostFor inputs inventory lib nixosModulesFor overlaysFor projectionDomains runtimeProjectionCloseouts stacks;
  };
  nixosConfigurations = fleet.hosts systems;

  inventoryEndpointForHost = declaredHost: let
    exact =
      if builtins.hasAttr declaredHost inventory.hosts
      then [declaredHost]
      else [];
    resourceMatches = builtins.filter (
      host: (inventory.hosts.${host}.resourceId or host) == declaredHost
    ) (builtins.attrNames inventory.hosts);
    matches =
      if exact != []
      then exact
      else resourceMatches;
  in
    assert require (builtins.length matches <= 1) "inventory host ${declaredHost} matches more than one resource identity";
      if matches == []
      then null
      else let
        host = builtins.head matches;
        inventoryHost = inventory.hosts.${host};
      in {
        host = host;
        host_resource = "host:${inventoryHost.resourceId or host}";
      };

  inventoryHosts = builtins.attrNames inventory.hosts;
  controllerEndpoint = inventoryEndpointForHost inventory.config.controller;
  controllerHost = assert require (controllerEndpoint != null) "inventory controller capability ${inventory.config.controller} must select one host";
    controllerEndpoint.host;
  closeoutRuntimeHosts = lib.unique (
    builtins.concatMap
    (closeout: closeout.affected_hosts)
    (builtins.attrValues runtimeProjectionCloseouts.closeouts)
  );
  projectionRuntimeHosts =
    builtins.filter (
      host: host != controllerHost
    )
    (lib.unique (projectionDomains.runtime.runtimeHosts ++ closeoutRuntimeHosts));
  validatedProjectionRuntimeHosts = assert require (lib.all (
      host: builtins.elem host inventoryHosts
    )
    projectionRuntimeHosts) "projection runtime hosts must all exist in the deployment inventory"; projectionRuntimeHosts;

  nixbot = {
    deployDependencies = {
      ${controllerHost} = validatedProjectionRuntimeHosts;
    };
    plans =
      builtins.mapAttrs (_: nixosConfig: {
        drvPath = nixosConfig.config.system.build.toplevel.drvPath;
        # Lazy: transition inspection never forces the system derivation.
        transition = let
          inherit (nixosConfig.config.environment) etc;
        in {
          schemaVersion = 1;
          agent = etc."az/agent/authority".text or null;
          controller = etc."az/controller-authority".text or null;
        };
      })
      nixosConfigurations;
  };

  hostAgentServicePath = fleet.agentPath or ["abird" "az-agent"];
  serviceResourcesByHost = builtins.mapAttrs (_: system: (lib.getAttrFromPath hostAgentServicePath system.config.services).services) nixosConfigurations;
  localServiceNames = import ./service-binding-names.nix {inherit ab lib;};
  azApi = {
    inherit (config) defaultSelection;
    inherit stacks scopes servicePlacements runtimeProjectionCloseouts serviceResourcesByHost;
    serviceBindingsFor = ab.repo.serviceBindings {
      inherit lib scopes serviceResourcesByHost;
      inherit (inventory) hosts;
      inherit (config) defaultSelection;
      inherit (projectionDomains) scopeCatalog;
      placements = servicePlacements.placements;
      resourceForPlacement = fleet.resourceForPlacement or (_: throw "fleet has no placement resolver");
      localNamesFor = host: localServiceNames nixosConfigurations.${host}.config;
    };
    scopeCatalog = projectionDomains.scopeCatalog;
    serviceMoveRepositoryMutationsFor = projectionDomains.serviceMoveMutationsFor;
    projectionDomains = {
      schema_version = projectionDomains.schema_version;
      inherit (projectionDomains) claims contracts repository runtime;
      generation = projectionDomains.generation.domains;
      admission = projectionDomains.admission;
    };
    projectionSnapshot = {
      schema_version = 1;
      repository = projectionDomains.repository;
      service_moves = serviceMoves;
      service_placements = servicePlacements;
      runtime_plans = projectionDomains.runtime.plans;
      scope_role_endpoints = builtins.mapAttrs (_scope: stack:
        lib.filterAttrs (_role: endpoint: endpoint != null)
        (builtins.mapAttrs (_role: role: inventoryEndpointForHost role.host) stack.serviceRegistry.roles))
      (lib.filterAttrs (_scope: isServiceStack) scopes);
    };
  };
in
  {
    inherit nixbot nixosConfigurations;
    az =
      azApi
      // lib.optionalAttrs (fleet ? deployment) {
        fleet = deployment;
      };
  }
  // lib.optionalAttrs (fleet ? images) {
    nixosImages = fleet.images (systems // {hosts = nixosConfigurations;});
  }
