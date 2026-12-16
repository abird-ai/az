# Both modules import this check. An older caller may not compare bindings;
# compare the running owner to this generation's own declaration as well.
{
  config,
  lib,
  pkgs,
  ...
}: let
  inherit (import ./az-bindings.nix {inherit config lib;}) agent controller;
in {
  environment.etc = {
    "az/agent/authority" = lib.mkIf (agent != null) {text = agent;};
    "az/controller-authority" = lib.mkIf (controller != null) {text = controller;};
  };
  system.preSwitchChecks.az-authority = ''
    check_authority() {
      local owner="/run/current-system/etc/az/$1" binding="/run/current-system/etc/az/$2" expected="$3"
      if [[ -e $binding || -L $binding ]]; then
        if [[ -z $expected || ! -e $owner || ! -f $binding ||
              $(${pkgs.coreutils}/bin/stat -Lc %s -- "$binding") != 64 || $(<"$binding") != "$expected" ]]; then
          echo "AZ: authority binding changed: $2" >&2
          exit 1
        fi
      elif [[ -e $owner || -L $owner ]]; then
        echo "AZ: predecessor lacks qualified authority binding: $2" >&2
        exit 1
      fi
    }
    check_authority agent agent/authority ${lib.escapeShellArg (toString agent)}
    check_authority controller controller-authority ${lib.escapeShellArg (toString controller)}
  '';
}
