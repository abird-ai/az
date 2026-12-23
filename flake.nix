{
  description = "AZ infrastructure tools and the ab framework";

  inputs = {
    nixpkgs.url = "github:nixos/nixpkgs/nixos-26.05";
    crane.url = "github:ipetkov/crane/v0.24.0";
    systems.url = "github:nix-systems/default";
    flake-utils = {
      url = "github:numtide/flake-utils";
      inputs.systems.follows = "systems";
    };
  };

  outputs = inputs @ {nixpkgs, ...}: let
    system = "x86_64-linux";
    # Flake assembly must close over the registry selected by the caller.
    withFlake = registry:
      registry
      // {
        mkFlake = import ./lib/flake registry;
        withExtensions = additions: withFlake (registry.withExtensions additions);
        withRepository = repository: withFlake (registry.withRepository repository);
      };
    ab = withFlake (import ./lib);
    pkgs = import nixpkgs {
      inherit system;
      config = {};
      overlays =
        ab.core.toolchainOverlays {inherit inputs;}
        ++ [
          (_final: _prev: {rustWorkspaceDeps = false;})
        ];
    };
    repository = ab.withRepository {
      root = ./.;
      manifest = import ./pkgs/manifest.nix;
    };
    products = repository.repo.packagesFor pkgs;
    tools = import ./lib/tools.nix {pkgs = pkgs;};
  in {
    lib = ab;
    devShells.${system} = {
      inherit (tools) default rust;
    };
    packages.${system} =
      products.packages
      // {
        inherit (tools) update worktree;
        az-standalone = import ./lib/standalone.nix {
          pkgs = pkgs;
          cli = products.packages.az-cli;
        };
      };
    apps.${system} = ab.core.flake.apps {
      rootApps = products.rootApps // {inherit (tools) update;};
    };
    nixosModules = {
      az-agent = import ab.services.modules.azAgent;
      nixbot = products.packages.nixbot.flakeExtraNixosModules.nixbot;
    };
    checks.${system} = import ./lib/tests {
      inherit ab inputs pkgs;
      inherit (products) packages;
    };
    formatter.${system} = pkgs.alejandra;
  };
}
