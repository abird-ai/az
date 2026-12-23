let
  ab = import ./lib;
  source = ab.repo.flake.lockedSource ./flake.lock;
  pkgs = import (source "nixpkgs") {
    system = builtins.currentSystem;
    config = {};
    overlays = ab.core.toolchainOverlays {};
  };
in
  import ./lib/tools.nix {pkgs = pkgs;}
