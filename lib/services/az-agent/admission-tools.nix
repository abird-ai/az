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
  legacyHandoff ? null,
}: let
  lib = pkgs.lib;
  paths = (import ../../core).validationPaths {inherit lib;};
  stateDirectories = lib.unique ([stateDirectory] ++ systemStateDirectories);
  dataDirectories = lib.unique ([backupRoot] ++ runtimeDirectories ++ map (root: "${root}/backups") systemStateDirectories);
  documents = [
    "generation-admission-registry.json"
    "service-placement-contract.json"
    "desired-resource-states.json"
    "resources.json"
  ];
  # The bridge recognizes its own mirror by executable identity. Its
  # successor recognizes only the explicitly pinned bridge generation.
  bridgeCheck = isDispatcher:
    if isDispatcher
    then ''
      [[ $system/sw/bin/az-agent-generation-preflight -ef $0 ]] || return 1
    ''
    else ''
      local program
      program=$(jq -er '.domains[] | select(.name=="serviceMoves") | .program' "$dir/generation-admission-registry.json") || return 1
      [[ $program -ef $0 ]] || return 1
    '';
  publishCheck = isDispatcher: ''
    local peer=$2
    if [[ $system -ef $previous ]]; then
      [[ ! -e $dir && ! -L $dir && -x $system/sw/bin/abird-host-agent-generation-preflight &&
        -d $peer/etc/abird-host-agent && -d $peer/etc/az/agent ]] || return 1
      jq -e '.schema_version == 1 and .domains == []' "$legacy/generation-admission-registry.json" >/dev/null || return 1
      jq -se 'length == 2 and (map(del(.configuration_revision)) | .[0] == .[1])' \
        "$legacy/resources.json" "$peer/etc/az/agent/resources.json" >/dev/null || return 1
      for file in desired-resource-states.json service-placement-contract.json; do
        ${pkgs.diffutils}/bin/cmp -s "$legacy/$file" "$peer/etc/az/agent/$file" || return 1
      done
      printf '%s\n' "$legacy"
      return 0
    fi
    ${bridgeCheck isDispatcher}
  '';
  handoff = isDispatcher: let
    check =
      if legacyHandoff.publish
      then publishCheck isDispatcher
      else ''[[ $system -ef $previous ]] || return 1'';
  in
    lib.optionalString (legacyHandoff != null) ''
      handoff_directory() {
        local system=$1 dir=$3 legacy=$4 file
        local previous=${lib.escapeShellArg legacyHandoff.predecessor}
        shopt -s dotglob nullglob
        local files=("$legacy"/*)
        [[ -d $legacy && ! -L $legacy && ''${#files[@]} == ${toString (builtins.length documents)} ]] || return 1
        for file in ${lib.escapeShellArgs documents}; do
          [[ -f $legacy/$file ]] || return 1
        done

        ${check}
        # Even an identical copy is not a single authority.
        [[ -f $dir/authority && $(stat -Lc %s "$dir/authority") == 64 &&
           $(<"$dir/authority") =~ ^[0-9a-f]{64}$ && -x $system/sw/bin/az-agent-generation-preflight ]] || return 1
        for file in ${lib.escapeShellArgs documents}; do
          [[ $dir/$file -ef $legacy/$file ]] || return 1
        done
        printf '%s\n' "$dir"
      }
    '';
  tryHandoff = lib.optionalString (legacyHandoff != null) ''
    if handoff_directory "$1" "$2" "$dir" "$legacy"; then
      return 0
    fi
  '';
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
          authority_directory() {
            local dir="$1/etc/az/agent" legacy="$1/etc/abird-host-agent"
            if [[ -e $dir/declared-holds || -L $dir/declared-holds ]]; then
              echo "retired agent configuration: $dir/declared-holds" >&2
              return 1
            fi
            if [[ -e $legacy || -L $legacy ]]; then
              ${tryHandoff}
              echo "retired agent configuration: $legacy" >&2
              return 1
            fi
            printf '%s\n' "$dir"
          }
        ''
        + handoff (name == "az-agent-generation-preflight")
        + builtins.replaceStrings (builtins.attrNames replacements) (builtins.attrValues replacements) (builtins.readFile source);
    };
in
  assert lib.assertMsg
  (lib.all paths.isCanonicalAbsolutePath (stateDirectories ++ dataDirectories ++ configurationDirectories))
  "host-agent admission directories must be canonical absolute paths"; {
    documents = documents;
    generation = preflight "az-agent-generation-preflight" ./generation-preflight.sh {
      "@SHA256SUM@" = lib.getExe' pkgs.coreutils "sha256sum";
      "@STATE_DIRECTORIES@" = lib.escapeShellArgs stateDirectories;
      "@DATA_DIRECTORIES@" = lib.escapeShellArgs dataDirectories;
      "@CONFIGURATION_DIRECTORIES@" = lib.escapeShellArgs configurationDirectories;
      "@HAS_DECLARED_STATE@" = lib.boolToString hasDeclaredState;
    };
    statefulServicePlacement = preflight "az-agent-stateful-service-placement-preflight" ./stateful-service-placement-preflight.sh {};
  }
