# Also usable on a pinned predecessor's evaluated config. Never infer identity
# from the existence of a state directory or from the successor's defaults.
{
  config,
  lib,
}: let
  agent = config.services.abird.az-agent or {};
  cfg = config.services.abird.az or {};
  fingerprint = fields: builtins.hashString "sha256" (lib.escapeShellArgs fields);
  nixbotRepositories = config.services.nixbot.repos or {};
  matchingRepositories = lib.filterAttrs (_: repo: repo.path == cfg.repository) nixbotRepositories;
  matchingRepositoryNames = builtins.attrNames matchingRepositories;
  matchingRepositoryName =
    if builtins.length matchingRepositoryNames == 1
    then builtins.head matchingRepositoryNames
    else null;
  matchingRepository =
    if matchingRepositoryName == null
    then null
    else matchingRepositories.${matchingRepositoryName};
in {
  inherit matchingRepositoryNames matchingRepositoryName matchingRepository;
  agent =
    if agent.enable or false
    then fingerprint [agent.stateDirectory agent.backupRoot]
    else null;
  controller =
    if cfg.enable or false
    then
      fingerprint [
        cfg.user
        cfg.stateDirectory
        cfg.repository
        cfg.projectionBranch
        (
          if matchingRepository == null
          then ""
          else matchingRepository.url
        )
      ]
    else null;
}
