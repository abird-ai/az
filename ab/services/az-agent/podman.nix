{
  config,
  lib,
  ...
}: let
  facts = config._ab.runtime.podman.facts;
  holdGate = import ./hold-gate.nix;

  hostAgentServices =
    lib.mapAttrs (
      _: fact: {
        units = [
          {
            scope = "user";
            user = fact.user;
            unit = fact.units.primary;
          }
        ];
        dataPaths = fact.resources.storage.dataPaths;
        gatedUserUnits.${fact.user} = fact.units.gated;
      }
    )
    facts;
in {
  imports = [
    ./options.nix
  ];

  config = {
    _ab.runtime.podman.runtimeGateFor = {serviceName}:
      if config.services.abird.az-agent.enable
      then {
        execCondition =
          [
            (toString config.environment.etc."az/agent/check-start".source)
            (holdGate.holdFileName "service:${serviceName}")
          ]
          ++ lib.optional config.services.abird.az-agent.manageHostResource
          (holdGate.holdFileName "host:${config.networking.hostName}");
        conditionPathExists =
          holdGate.conditionsFor {
            stateDirectory = config.services.abird.az-agent.stateDirectory;
            resource = "service:${serviceName}";
          }
          ++ lib.optionals config.services.abird.az-agent.manageHostResource (
            holdGate.conditionsFor {
              stateDirectory = config.services.abird.az-agent.stateDirectory;
              resource = "host:${config.networking.hostName}";
              isHostResource = true;
            }
          );
      }
      else null;

    _ab.az.userStartRequests = lib.mkMerge (lib.mapAttrsToList (_: fact:
      lib.mkIf fact.lifecycle.autoStart {
        ${fact.user}.${fact.units.primary} = fact.units.ready;
      })
    facts);
    services.abird.az-agent.services = hostAgentServices;
  };
}
