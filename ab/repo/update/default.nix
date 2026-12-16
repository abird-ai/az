{
  pkgs,
  policy,
  imageQuery,
}:
assert (imageQuery == null) == (policy.images.sharedOnly or false); let
  inherit (pkgs.lib) fileset;
  policyFile = pkgs.writeText "update-policy.json" (builtins.toJSON policy);
  runtime = fileset.toSource {
    # staged-package.nix imports the same Git-aware resolver as repository tasks.
    root = ../.;
    fileset = fileset.unions [
      ../self-flake.nix
      ./staged-package.nix
      ./fetchzip-hashes.sh
      ./update.sh
      ./lib.sh
      ./helper.py
      ./images.py
      ./source_files.py
    ];
  };
  support = "${runtime}/update";
  query =
    if imageQuery == null
    then ""
    else "${imageQuery}";
in
  pkgs.writeShellApplication {
    passthru.support = support;
    name = "update";
    runtimeInputs = with pkgs; [
      bash
      coreutils
      findutils
      gitMinimal
      jq
      nix
      python3
    ];
    text = ''
      exec ${pkgs.bash}/bin/bash ${support}/update.sh \
        ${policyFile} ${pkgs.lib.escapeShellArg query} "$@"
    '';
    meta = {
      description = "Maintain repository flake inputs, external source pins and container images";
      mainProgram = "update";
      platforms = pkgs.lib.platforms.unix;
    };
  }
