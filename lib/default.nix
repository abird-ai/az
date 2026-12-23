let
  core = import ./core;
  inherit (core.validation.mk "ab") require requireOnly;
  validExtension = extension:
    require (builtins.isAttrs extension) "extension must be an attribute set"
    && requireOnly ["services"] extension "extension"
    && require (builtins.isAttrs (extension.services or {})) "extension.services must be an attribute set";

  mkRegistry = {
    repository ? null,
    serviceSets ? [],
  }: let
    runtime = import ./runtime {inherit core;};
    services = import ./services {inherit core serviceSets;};
    repo = import ./repo {inherit core repository;};
    stack = import ./stack {inherit core;};
    system = import ./system {inherit core;};

    forPkgs = {
      pkgs,
      projectRoot ? (
        if repository == null
        then null
        else repository.root or null
      ),
      treefmtConfig ? (
        if repository == null
        then null
        else repository.treefmtConfig or null
      ),
    }:
      core.mk {
        inherit pkgs projectRoot treefmtConfig;
        extensions =
          [
            runtime.extension
            services.extension
            system.extension
          ]
          ++ (
            if repository == null
            then []
            else [repo.extension]
          );
      };
  in {
    inherit core forPkgs repo runtime services stack system;

    withRepository = nextRepository:
      mkRegistry {
        repository = nextRepository;
        serviceSets = serviceSets;
      };

    withExtensions = additions:
      assert require (builtins.isList additions) "withExtensions expects a list";
      assert builtins.all validExtension additions;
        mkRegistry {
          repository = repository;
          serviceSets = serviceSets ++ map (extension: extension.services or {}) additions;
        };
  };
in
  mkRegistry {}
