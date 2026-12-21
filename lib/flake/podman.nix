{tunnels}: {
  ab,
  lib,
  ...
}: let
  inherit (ab.runtime) podman;
  inherit (ab.services) nginx;
  runtimePolicy = podman.policy;
  nginxPolicy = nginx.podman.policy;
  tunnelPolicy = tunnels.policy {lib = lib;};

  projectionArgs = {factProjection = podman.projection;};
in {
  imports = [
    (podman.nixos {
      httpProbeForPort = runtimePolicy.httpProbeForPort;
      portExtraOptions =
        runtimePolicy.portOptions
        // nginxPolicy.portOptions
        // tunnelPolicy.portOptions;
      projectionModule = {
        imports = [
          podman.firewallModule
          ab.services.az-agent.podmanAdapter
          (nginx.podman.projection projectionArgs)
          (tunnels.projection projectionArgs)
        ];
      };
      stackExtraOptions = nginxPolicy.stackOptions;
    })
  ];
}
