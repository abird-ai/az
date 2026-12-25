{pkgs}: let
  allocate = import ./policy.nix {lib = pkgs.lib;};
in {
  inherit allocate;
  compile = args: (allocate args).policy;
  mkReconciler = import ./reconciler.nix {inherit pkgs;};
}
