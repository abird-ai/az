# One immutable source for the task, standalone script imports and fixtures.
# Keep the sibling Git-aware resolver required by staged-package.nix.
let
  root = ../.;
  files = map (file: toString (root + "/${file}")) [
    "self-flake.nix"
    "update"
    "update/staged-package.nix"
    "update/fetchzip-hashes.sh"
    "update/update.sh"
    "update/lib.sh"
    "update/helper.py"
    "update/images.py"
    "update/source_files.py"
  ];
  runtime = builtins.path {
    name = "source";
    path = root;
    filter = path: _: builtins.elem path files;
  };
  support = "${runtime}/update";
in {
  support = support;
  unit = pkgs:
    pkgs.writeShellApplication {
      name = "update-unit";
      text = ''
        # A prepared shell (also used by offline fixtures) already has its tools.
        if [[ ''${AB_UPDATE_IN_NIX_SHELL:-0} != 1 ]]; then
          export PATH=${pkgs.lib.makeBinPath (with pkgs; [
          alejandra
          bash
          coreutils
          curl
          findutils
          gawk
          gitMinimal
          gnugrep
          gnused
          jq
          nix
        ])}:"$PATH"
        fi
        # shellcheck source=/dev/null
        source ${support}/lib.sh
        run_update_unit "$@"
      '';
    };
  bash = "${support}/lib.sh";
  stagedPackage = "${support}/staged-package.nix";
}
