{
  lib,
  pkgs,
  ...
}: let
  scaling = import ./mutter-scaling.nix {inherit lib pkgs;};
in {
  services.displayManager.gdm.enable = true;
  services.displayManager.gdm.autoSuspend = false;

  programs.dconf.profiles.gdm.databases = [
    {
      settings = {
        "org/gnome/mutter" = scaling // {layout-mode = "physical";};
        "org/gnome/desktop/interface" = {
          # Force the UI scaling factor to 1
          scaling-factor = lib.gvariant.mkUint32 1;
        };
      };
    }
  ];
}
