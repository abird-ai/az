{
  lib,
  pkgs,
}:
# Mutter 51 removed the experimental-features key, not just the scaling flags.
lib.optionalAttrs (lib.versionOlder pkgs.mutter.version "51") {
  experimental-features = [
    "scale-monitor-framebuffer"
    "xwayland-native-scaling"
  ];
}
