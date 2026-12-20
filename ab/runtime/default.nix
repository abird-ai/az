{core}:
assert core.name == "ab-core"; let
  mk = {pkgs}: {
    incus = import ./incus {inherit pkgs;};
    network = import ./network {inherit pkgs;};
    podman = import ./podman {inherit pkgs core;};
  };

  extension = {
    pkgs,
    ab,
  }:
    assert ab ? nixos; {
      runtime = mk {inherit pkgs;};
    };
in {
  name = "ab-runtime";
  dependencies = {
    required = ["core"];
    optional = [];
  };

  incus = {
    certs = import ./incus/certs.nix;
    images = import ./incus/images.nix;
  };
  podman.projection = import ./podman/projection.nix;
  inherit extension mk;

  # Probes for downstream integration checks, not part of the bound API.
  testing = {
    incus = {
      state = ./incus/tests/fixtures/pre-live-proxies-state.json;
      helper = ./incus/tests/fixtures/pre-live-proxies-helper.sh.raw;
    };
    podman = {
      sourceAttrs = import ./podman/tests/examples/source-attrs.nix;
      sourceInlineText = import ./podman/tests/examples/source-inline-text.nix;
      sourceFile = ./podman/tests/examples/source-file.compose.yml;
      imagePlan = import ./podman/compose-image-plan.nix;
    };
  };
}
