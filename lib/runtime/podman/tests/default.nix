{pkgs}: let
  fakePodman = generation:
    pkgs.writeShellScriptBin "podman" ''
      export TEST_PODMAN_ARGS_FILE="$PWD/${generation}.args"
      exec ${pkgs.python3}/bin/python ${./fake_podman.py} "$@"
    '';
  tools = import ../compose-image-plan.nix {pkgs = pkgs // {podman = fakePodman "candidate";};};
  python = pkgs.python3.withPackages (packages: [packages.pyyaml (packages.toPythonModule pkgs.podman-compose)]);
in
  {
    helper =
      pkgs.runCommand "podman-compose-helper-test" {
        nativeBuildInputs = [
          pkgs.bash
          pkgs.coreutils
          pkgs.getent
          pkgs.jq
          pkgs.procps
          tools.project
          tools.nativeImages
          python
          pkgs.util-linux
        ];
      } ''
        repo="$TMPDIR/repo"
        mkdir -p "$repo/lib/runtime"
        cp -R ${../.} "$repo/lib/runtime/podman"
        chmod -R u+w "$repo"
        python -m unittest discover \
          --start-directory "$repo/lib/runtime/podman/tests" \
          --pattern 'test_*.py'

        # The candidate resolves the project, but the active engine owns the store.
        export NIX_PODMAN_PREPARE_SYSTEM="$PWD/active" XDG_RUNTIME_DIR="$PWD/runtime"
        mkdir -p active/sw/bin active/share/podman-compose runtime
        ln -s ${fakePodman "old"}/bin/podman active/sw/bin/podman
        echo 'services: {app: {image: example.org/app:1}}' >compose.yml
        jq -n --arg f "$PWD/compose.yml" '{pullComposeFiles:[$f],workingDir:env.PWD}' >project.json
        NIX_PODMAN_COMPOSE_IMAGE_PULL_PREFLIGHT_POLICY=prepare podman-compose-project "$PWD/project.json" images ensure
        grep -Fx 'image inspect -- example.org/app:1' old.args
        test ! -e candidate.args
        ln -s ${fakePodman "active"}/bin active/share/podman-compose/image-tools
        podman-owner-images example.org/native:2
        grep -Fx 'image inspect -- example.org/native:2' active.args
        podman-compose-project "$PWD/project.json" images probe
        grep -Fx 'image inspect -- example.org/app:1' candidate.args
        touch "$out"
      '';

    quadlet-conversion = import ./quadlet-conversion.nix {pkgs = pkgs;};
  }
  // pkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {
    quadlet-provider-transition = pkgs.testers.runNixOSTest ./quadlet-provider-transition.nix;
    systemd-user-lifecycle = pkgs.testers.runNixOSTest ./systemd-user-lifecycle.nix;
  }
