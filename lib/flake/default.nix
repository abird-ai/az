# Compose a consumer's flake. All paths and deployment choices come from the caller.
ab: {
  inputs,
  repository,
  systems ? inputs.flake-utils.lib.defaultSystems,
  moduleSystem ? builtins.head systems,
  overlays ? {
    packages,
    toolchains,
    ...
  }:
    toolchains ++ [packages],
  checks ? null,
  extendedChecks ? null,
  devShells ? null,
  fleet ? null,
}: let
  inherit (inputs) nixpkgs;
  inherit (nixpkgs) lib;
  registry = assert checks == null || !(repository ? checksFor) || throw "mkFlake: declare either checks or repository.checksFor";
    ab.withRepository (repository
      // lib.optionalAttrs (checks != null) {
        checksFor = args:
          checks (args
            // {
              host = hostFor args.pkgs;
              outputs = perSystem.${args.pkgs.stdenv.hostPlatform.system};
              standardOutputs = standardOutputs;
              inherit (registry.repo) packagesFor;
            });
      });
  packages = final: prev: let
    installable = value:
      if prev.lib.isDerivation value
      then value.build or value
      else if builtins.isAttrs value
      then builtins.mapAttrs (_: installable) value
      else value;
  in
    builtins.mapAttrs (_: installable) (registry.repo.packagesFor final).packages;
  overlaysFor = selected:
    overlays {
      inputs = selected;
      packages = packages;
      toolchains = ab.core.toolchainOverlays {inputs = selected;};
    };
  rootOverlays = overlaysFor inputs;
  hostFor = import ./host.nix {
    abLib = ab;
    repository = repository;
  };
  flake = ab.repo.flake.outputs {
    inherit lib nixpkgs;
    overlays = rootOverlays;
    flakeUtils = inputs.flake-utils;
    contextFor = pkgs: registry.forPkgs {pkgs = pkgs;};
    mkApps = ab.core.flake.apps;
    checksFor = pkgs: ab:
      lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux (ab.repo.checks or {});
  };
  pkgsFor = lib.genAttrs systems flake.pkgsFor;
  perSystem = builtins.mapAttrs (_: flake.withPkgs) pkgsFor;
  standardOutputs = flake.standardOutputsFrom systems perSystem;
  forSystems = make:
    builtins.mapAttrs (system: pkgs:
      make {
        inherit system pkgs;
        packageSet = perSystem.${system}.packages;
        inherit (perSystem.${system}) tasks;
      })
    pkgsFor;
  nixosModules = (perSystem.${moduleSystem} or (flake.withPkgs (flake.pkgsFor moduleSystem))).nixosModules;
in
  standardOutputs
  // {
    inherit nixosModules;
    overlays.default = lib.composeManyExtensions rootOverlays;
    pkgs = builtins.mapAttrs (_: output: output.packages) perSystem;
  }
  // lib.optionalAttrs (devShells != null) {devShells = forSystems devShells;}
  // lib.optionalAttrs (extendedChecks != null) {extendedChecks = forSystems extendedChecks;}
  // lib.optionalAttrs (fleet != null) (import ./fleet.nix {
    inherit ab fleet hostFor inputs lib overlaysFor;
    nixosModulesFor = pkgs: (flake.withPkgs pkgs).nixosModules;
  })
