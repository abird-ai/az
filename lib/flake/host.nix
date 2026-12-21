# NixOS imports cannot depend on the final config._module.args.pkgs.
{
  abLib,
  repository,
}: let
  podmanModule = import ./podman.nix {tunnels = abLib.stack.tunnels.podman;};
  localServiceNames = import ./service-binding-names.nix;
in
  pkgs: let
    args = {
      pkgs = pkgs;
      projectRoot = repository.root;
      treefmtConfig = repository.treefmtConfig or null;
    };
    ab = abLib.forPkgs args;
  in {
    inherit ab podmanModule;
    repoPkgs = abLib.core.packageScope args;
    localServiceNames = localServiceNames {
      ab = abLib;
      inherit (pkgs) lib;
    };
    ingress = {
      inherit (abLib.stack.ingress) splitByServerNames;
      phaseRoutes = ab.services.nginx.phaseRoutes {inherit (abLib.stack.phase) ingressProfiles;};
    };
  }
