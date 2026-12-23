{
  ab,
  inputs,
  pkgs,
  packages,
}: let
  check = path: import path {pkgs = pkgs;};
  update = check ../../ab/repo/update/tests;
  productPkgs = pkgs.extend (_final: _prev: packages);
  productCheck = path: import path {pkgs = productPkgs;};
  cli = packages.az-cli;
  rustChecks = name:
    pkgs.lib.mapAttrs' (kind: drv: pkgs.lib.nameValuePair "${name}-${kind}" drv)
    packages.${name}.checks;
in
  {
    extraction = check ../../ab/tests/extraction.nix;
    package-contracts = check ../../ab/tests/package-contracts.nix;
    system-features = check ../../ab/tests/system-features.nix;
    stack-assembly = import ../../ab/stack/tests/assembly.nix {
      pkgs = pkgs;
      registry = ab.stack.registry;
    };
    external-core-package = check ./external-core-package.nix;
    external-repo = import ./external-repo.nix {inherit ab inputs pkgs;};
    deployment-bindings = import ./deployment-bindings.nix {inherit ab cli pkgs;};
    external-runtime = check ./external-runtime.nix;
    external-services = check ./external-services.nix;
    external-stack = check ./external-stack.nix;
    worktree = check ../../ab/repo/worktree/tests;
    update-helper = update.helper;
    update-images = update.images;
    update-runtime = update.runtime;
    tailscale = check ../../ab/services/tailscale/tests;

    az-agent = productCheck ../../ab/services/az-agent/tests/az-agent.nix;
    az-agent-generation = productCheck ../../ab/services/az-agent/tests/az-agent-generation.nix;
    az-agent-transfer = productCheck ../../ab/services/az-agent/tests/az-agent-transfer.nix;
    az-controller = productCheck ../../ab/services/az/tests/module.nix;
    build-executor-control = productCheck ../../ab/services/az-agent/tests/build-executor-control.nix;
    nixbot-module = productCheck ../../pkgs/tools/nixbot/tests/module.nix;
    nixbot-helper = packages.nixbot.tests.helper;
    nixbot-runtime = packages.nixbot.tests.runtime;
    az-cli-publication = pkgs.runCommand "az-cli-publication-test" {} ''
      test -s ${packages.nixbot}/share/bash-completion/completions/nixbot
      ${packages.nixbot}/bin/nixbot version
      ${packages.az-agent}/bin/az-agent --help > /dev/null
      bash ${../../pkgs/tools/az-cli/tests/package.sh} ${cli} ${pkgs.lib.makeBinPath cli.fleetRuntimeInputs}
      ${
        if cli.buildNativeNix.version == "2.34.9"
        then ''
          test ${cli}/libexec/libaz-nix.so -ef ${cli.buildNativeAdapter}/lib/libaz-nix.so
          preflight=(${cli}/bin/az _owned-acquire-preflight ${cli.buildNativeNix}/bin/nix)
          if [[ $(stat -c %u /) == 65534 ]]; then
            test "$(stat -Lc %u ${cli}/libexec/libaz-nix.so)" = 65534
            # The user namespace hides root ownership. Require refusal here;
            # successful admission is a separate installed-host check.
            if "''${preflight[@]}" >result 2>error; then exit 1; fi
            test ! -s result
            grep -Fx 'owned native consumer preflight failed' error
          else
            test "$("''${preflight[@]}")" = ready
          fi
        ''
        else ''test ! -e ${cli}/libexec/libaz-nix.so''
      }
      ${pkgs.python3}/bin/python3 ${../../pkgs/tools/az-cli/tests/service-bindings-smoke.py} ${cli}/bin/az --scratch "$TMPDIR"
      touch "$out"
    '';
  }
  // rustChecks "az-agent"
  // rustChecks "az-cli"
  // import ./framework.nix {
    ab = ab;
    pkgs = productPkgs;
  }
