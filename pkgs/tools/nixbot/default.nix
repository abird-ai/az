{
  pkgs,
  ab,
  buildController ? ../az-cli,
}:
ab.package.withDeps {
  inherit buildController;
} ({buildController}: let
  admission = "${../az-cli/src/fleet/generation-admission.bash}";
  script = pkgs.replaceVars ./nixbot.sh {
    azFleetDelegate = "${buildController}/bin/az";
    # Interpolate the file: replaceVars stringifies bare paths without retaining them.
    azGenerationAdmission = admission;
  };
  app = pkgs.writeShellApplication {
    name = "nixbot";
    meta = {
      description = "NixOS management bot";
      platforms = pkgs.lib.platforms.linux;
      mainProgram = "nixbot";
    };
    runtimeInputs = with pkgs; [
      age
      cloudflared
      coreutils
      findutils
      gawk
      git
      jq
      getent
      gnugrep
      gnused
      inetutils
      iproute2
      nix
      openssh
      opentofu
      procps
      util-linux
    ];
    text = ''
      export NIXBOT_IN_NIX_SHELL=1
      exec ${pkgs.bash}/bin/bash ${script} "$@"
    '';
  };
  tests = import ./tests {
    inherit pkgs app script buildController;
  };
  drv = ab.build.shell {
    inherit pkgs;
    src = ./.;
    build = pkgs.symlinkJoin {
      pname = "nixbot";
      name = "nixbot";
      paths = [app];
      # CI must be able to acquire the final wrapper with builders disabled.
      allowSubstitutes = true;
      postBuild = ''
        install -Dm0644 ${./nixbot.bash} \
          $out/share/bash-completion/completions/nixbot
      '';
      meta = app.meta;
    };
    extraPassthru = {
      completion = ./nixbot.bash;
      releasePaths = [app script admission];
      tests = tests;
      flakeExtraNixosModules.nixbot = import ./nixos-module.nix;
    };
  };
in
  drv)
