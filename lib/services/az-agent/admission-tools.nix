{
  pkgs,
  host,
  agent,
  stateDirectory,
  backupRoot,
  hasDeclaredState,
  systemStateDirectories,
  runtimeDirectories,
  configurationDirectories,
}: let
  lib = pkgs.lib;
  paths = (import ../../core).validationPaths {inherit lib;};
  stateDirectories = lib.unique ([stateDirectory] ++ systemStateDirectories);
  dataDirectories = lib.unique ([backupRoot] ++ runtimeDirectories ++ map (root: "${root}/backups") systemStateDirectories);
  # Both the dispatcher and the placement adapter can span generations.
  preflight = name: source: extra: let
    replacements =
      {
        "@JQ@" = lib.getExe pkgs.jq;
        "@HOST_AGENT@" = "${agent}/bin/az-agent";
        "@HOST@" = host;
      }
      // extra;
  in
    pkgs.writeShellApplication {
      name = name;
      runtimeInputs = [pkgs.coreutils pkgs.jq];
      text =
        ''
          require_canonical_config() {
            local generation retired
            for generation; do
              for retired in "$generation/etc/abird-host-agent" "$generation/etc/az/agent/declared-holds"; do
                if [[ -e $retired || -L $retired ]]; then
                  echo "retired agent configuration: $retired" >&2
                  return 1
                fi
              done
            done
          }
        ''
        + builtins.replaceStrings (builtins.attrNames replacements) (builtins.attrValues replacements) (builtins.readFile source);
    };
in
  assert lib.assertMsg
  (lib.all paths.isCanonicalAbsolutePath (stateDirectories ++ dataDirectories ++ configurationDirectories))
  "host-agent admission directories must be canonical absolute paths"; {
    generation = preflight "az-agent-generation-preflight" ./generation-preflight.sh {
      "@SHA256SUM@" = lib.getExe' pkgs.coreutils "sha256sum";
      "@STATE_DIRECTORIES@" = lib.escapeShellArgs stateDirectories;
      "@DATA_DIRECTORIES@" = lib.escapeShellArgs dataDirectories;
      "@CONFIGURATION_DIRECTORIES@" = lib.escapeShellArgs configurationDirectories;
      "@HAS_DECLARED_STATE@" = lib.boolToString hasDeclaredState;
    };
    statefulServicePlacement = preflight "az-agent-stateful-service-placement-preflight" ./stateful-service-placement-preflight.sh {
      "@CMP@" = lib.getExe' pkgs.diffutils "cmp";
    };
  }
