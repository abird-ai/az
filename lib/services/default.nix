{
  core,
  serviceSets ? [],
}:
assert core.name == "ab-core"; let
  inherit (core.validation.mk "ab-services") mergeUniqueAttrs require;

  ai = import ./ai;
  modules = {
    azAgent = ./az-agent;
    azAgentNixosAdapter = import ./az-agent/ab-nixos-adapter.nix {
      inherit (core) registryModule bindingAliasesOption;
    };
    azAgentPodmanAdapter = ./az-agent/podman.nix;
    ai = ./ai/module.nix;
    az = ./az;
    rolloutHealth = ./support/rollout-health.nix;
  };

  builtInsFor = pkgs:
    assert builtins.isAttrs pkgs; let
      inherit (pkgs) lib;
      paths = core.validationPaths {inherit lib;};
      support = import ./support {inherit lib paths;};
      nginx = import ./nginx {
        inherit lib;
        inherit (core) splitStaticSites;
      };
      staticSitesFromDeclarations = import ./nginx/static-declarations.nix {
        inherit pkgs paths;
        inherit (core.validation) isDnsName isLiteralFilename;
        inherit (nginx) ingressComposerFor mkStaticSite staticReservedPaths;
      };
      ingressFromDeclarations = serviceRegistry: {
        http,
        stream,
      }: let
        composer = nginx.ingressComposerFor serviceRegistry;
        proxy = _: declaration:
          if declaration ? upstream
          then composer.mkProtectedAliasProxy {alias = declaration;}
          else composer.mkDeclaredServiceProxy declaration;
        # HTTP proxies and routes share upstreams and rate zones. Streams have their own namespace.
        distinctNames = names:
          lib.all paths.isName names
          && lib.allUnique (map (name: builtins.replaceStrings ["-"] ["_"] (lib.toLower name)) names);
      in
        assert require (distinctNames (builtins.attrNames http.proxies ++ builtins.attrNames http.routes)) "nginx requires safe, distinct HTTP proxy and route names";
        assert require (distinctNames (builtins.attrNames stream.proxies)) "nginx requires safe, distinct stream proxy names";
          composer.mkIngressModel {
            serviceConfigs = [];
            proxies = lib.mapAttrs proxy http.proxies;
            routes = lib.mapAttrs (_: composer.mkDeclaredServiceRoute) http.routes;
            redirects = nginx.redirectVhostsFromDeclarations serviceRegistry http.redirects;
            staticSites = staticSitesFromDeclarations serviceRegistry http.staticSites;
            streamProxies = nginx.streamProxiesFromDeclarations serviceRegistry stream.proxies;
          };
      websites = import ./websites {inherit lib nginx support;};
    in {
      activesync = import ./activesync;
      inherit ai support websites;
      analytics = import ./analytics {inherit lib pkgs support websites;};
      az.module = modules.az;
      az-agent = {
        module = modules.azAgent;
        nixosAdapter = modules.azAgentNixosAdapter;
        podmanAdapter = modules.azAgentPodmanAdapter;
      };
      fail2banHelper = {
        module = ./fail2ban-helper/default.nix;
      };
      excalidash = import ./excalidash {inherit pkgs;};
      forgejo = import ./forgejo {inherit pkgs;};
      hostNetworkQos = {
        module = ./host-network-qos/default.nix;
      };
      kache.module = ./kache;
      kanidm = import ./kanidm {
        lib = pkgs.lib;
        inherit pkgs;
      };
      llamaRouter = import ./llama-router {
        lib = pkgs.lib;
        inherit pkgs;
      };
      machineId = {
        module = ./machine-id/default.nix;
      };
      mailDirectory = import ./mail-directory {lib = pkgs.lib;};
      modelReconciler = import ./model-reconciler {
        lib = pkgs.lib;
        inherit pkgs;
      };
      nginx =
        nginx
        // {
          helper = import ./nginx/helper.nix {inherit pkgs;};
          inherit ingressFromDeclarations staticSitesFromDeclarations;
          module = ./nginx/module.nix;
          logsModule = import ./nginx/logs.nix;
          websitesModule = import ./nginx/websites.nix;
        };
      observability = import ./observability {inherit lib support;};
      ollama = import ./ollama {
        lib = pkgs.lib;
        inherit pkgs;
      };
      piWeb = import ./pi-web;
      postgres = import ./postgres {inherit pkgs;};
      postgresExtensions =
        (import ./postgres-extensions {inherit pkgs;})
        // {
          release = import ./postgres-extensions/release.nix {inherit pkgs;};
        };
      stalwart = import ./stalwart {inherit pkgs;};
      tailscale = import ./tailscale {lib = pkgs.lib;};
      uauth = {
        module = import ./uauth/module.nix {inherit support;};
        check = assert import ./uauth/tests/module.nix {inherit pkgs support;};
          pkgs.runCommand "abird-uauth-service-test" {} ''touch "$out"'';
      };
      zerobyte = import ./zerobyte {inherit pkgs;};
    };

  # Name discovery must not evaluate service factories.
  registrations = mergeUniqueAttrs "service registrations" serviceSets;
  validName = name: require (core.validation.isName name) "invalid service name '${name}'";
  mk = {pkgs}: let
    builtIns = builtInsFor pkgs;
    bind = name: factory:
      assert require (builtins.isFunction factory) "service '${name}' must be a factory"; let
        service = factory {
          pkgs = pkgs;
          lib = pkgs.lib;
          support = builtIns.support;
        };
      in
        assert require (builtins.isAttrs service) "factory '${name}' must return an attribute set"; service;
  in
    if serviceSets == []
    then builtIns
    else
      assert builtins.all validName (builtins.attrNames registrations);
        mergeUniqueAttrs "built-in and contributed services" [builtIns (builtins.mapAttrs bind registrations)];

  extension = {pkgs, ...}: {
    services = mk {pkgs = pkgs;};
  };
in {
  name = "ab-services";
  dependencies = {
    required = ["core"];
    optional = [];
  };

  nginx.phaseRoutes = import ./nginx/phase-routes.nix;
  analytics.umami = import ./analytics/adapters/umami/resources.nix;
  stalwart.scripts.helper = ./stalwart/helper.sh;
  inherit ai extension mk modules;

  # Probes for downstream integration checks, not part of the bound API.
  testing = {
    postgresPolicy = import ./postgres/tests/fixture.nix;
    projectionAdmission = import ./az-agent/projection-admission-adapters.nix;
    authorityProof = ./kanidm/tests/authority_proof.py;
  };
}
