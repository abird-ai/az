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
    # The mover keeps the original directory open across the rename. Accept
    # only that inode under the incoming name, never a flag or a stale marker.
    az_incoming=''${1-}
    az_action=''${2-}
    agent_handoff() {
      local fd=''${AZ_AGENT_HANDOFF_FD-} old new
      [[ $az_action == switch && $fd =~ ^[0-9]+$ && -n $az_incoming ]] || return 1
      old=$(</run/current-system/etc/az/agent/state-directory) || return 1
      new=$(<"$az_incoming/etc/az/agent/state-directory") || return 1
      [[ $old == /* && ! -e $old && ! -L $old && -d $new && ! -L $new && $new -ef /proc/self/fd/$fd ]]
    }
    check_authority() {
      local owner="/run/current-system/etc/az/$1" binding="/run/current-system/etc/az/$2" expected="$3"
      if [[ -e $binding || -L $binding ]]; then
        if [[ -n $expected && -e $owner && -f $binding &&
              $(${pkgs.coreutils}/bin/stat -Lc %s -- "$binding") == 64 ]]; then
          [[ $(<"$binding") == "$expected" ]] && return 0
          if [[ $1 == agent && $(<"$binding") =~ ^[0-9a-f]{64}$ ]] && agent_handoff; then
            return 0
          fi
        fi
        echo "AZ: authority binding changed: $2" >&2
        exit 1
      elif [[ -e $owner || -L $owner ]]; then
        echo "AZ: predecessor lacks qualified authority binding: $2" >&2
        exit 1
      fi
    }
    check_authority agent agent/authority ${lib.escapeShellArg (toString agent)}
    check_authority controller controller-authority ${lib.escapeShellArg (toString controller)}
  '';
}
