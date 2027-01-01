{
  pkgs,
  policy,
  imageQuery,
}:
assert (imageQuery == null) == (policy.images.sharedOnly or false); let
  resources = import ./resources.nix;
  inherit (resources) support;
  policyFile = pkgs.writeText "update-policy.json" (builtins.toJSON policy);
  unit = resources.unit pkgs;
  query =
    if imageQuery == null
    then ""
    else "${imageQuery}";
in
  pkgs.writeShellApplication {
    passthru = {
      inherit (resources) bash stagedPackage;
      inherit imageQuery support unit;
    };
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
      export AB_UPDATE_UNIT=${pkgs.lib.getExe unit}
      exec ${pkgs.bash}/bin/bash ${support}/update.sh \
        ${policyFile} ${pkgs.lib.escapeShellArg query} "$@"
    '';
    meta = {
      description = "Maintain repository flake inputs, external source pins and container images";
      mainProgram = "update";
      platforms = pkgs.lib.platforms.unix;
    };
  }
