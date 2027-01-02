{pkgs}: let
  root = ../..;
  system = pkgs.stdenv.hostPlatform.system;
  plainPkgs = import pkgs.path {inherit system;};
  sources = import ./isolated-sources.nix;
  # Scan owner fixtures separately; the external consumers must still work without tests.
  ownerTestSource = pkgs.lib.fileset.toSource {
    root = ../.;
    fileset = pkgs.lib.fileset.unions (map
      (name: pkgs.lib.fileset.fileFilter (file: file.hasExt "nix") (../. + "/${name}"))
      sources.components);
  };
  coreSource = sources.component "core";
  runtimeSource = sources.component "runtime";
  servicesSource = sources.component "services";
  repoSource = sources.component "repo";
  stackSource = sources.component "stack";
  systemSource = sources.component "system";
  repositoryFixtureSource = sources.fixture "repository";
  deploymentFixtureSource = sources.fixture "deployment";

  registry = import sources.registry;
  coreLib = import coreSource;
  runtimeEntry = import runtimeSource;
  servicesEntry = import servicesSource;
  repoEntry = import repoSource;
  stackEntry = import stackSource;
  systemEntry = import systemSource;

  ab = coreLib.mk {pkgs = pkgs;};
  lazyArgs.pkgs = plainPkgs // {toolchains = throw "forced unused toolchains";};
  repository = import repositoryFixtureSource;
  composedAb = registry.forPkgs lazyArgs;
  repositoryComposedAb = (registry.withRepository (repository
      // {externalPackagesFor = _: throw "forced unused repository packages";})).forPkgs
  lazyArgs;
  plainAb = coreLib.mk {pkgs = plainPkgs;};
  lazyAb = coreLib.mk lazyArgs;
  coreNames = ["build" "flake" "nixos" "package" "platform" "tasks" "toolchains" "web"];
  namesWith = extra: builtins.sort builtins.lessThan (coreNames ++ extra);
  runtime = runtimeEntry {core = coreLib;};
  runtimeAb = coreLib.mk {
    pkgs = plainPkgs;
    extensions = [runtime.extension];
  };
  runtimeFactProbe = runtimeAb.runtime.podman.facts.service {
    name = "probe";
    backend = "compose";
    user = "probe-user";
    userUid = "1234";
    userHome = "/home/probe-user";
    podmanSocket = "/run/user/1234/podman/podman.sock";
    workingDir = "/srv/probe";
    exposedPorts.http = {
      port = 8080;
      protocols = ["tcp"];
      nginxHostNames = ["ignored.example"];
      tunnels = [{kind = "ignored";}];
    };
    hardDependencies = ["database-ready.target"];
    softDependencies = ["cache-ready.target"];
    topologyDependencies = ["database" "cache"];
    primaryUnit = "probe.service";
    readyUnit = "probe-ready.target";
    managedUnit = "probe-user-managed.target";
    auxiliaryServices = [{name = "probe-stage";}];
    auxiliaryTargets = [{name = "probe-ready";}];
    containers = [{name = "web";}];
    declaredImages = ["docker.io/library/busybox:latest"];
    localImages = {};
    filePaths.compose = "/srv/probe/compose.yml";
    dirPaths.data = "/srv/probe/data";
    envSecretPaths.web = "/srv/probe/.runtime/web.env";
    fileSecretPaths.token = "/srv/probe/.runtime/token";
    desiredState = "running";
    reconcilePolicy = "auto";
    removalPolicy = "delete";
    adopt = false;
    autoStart = true;
    startConcurrency = 2;
    startPriority = 0;
    longRunning = true;
    waitForNetwork = true;
    timeoutReadySeconds = 60;
    timeoutBootstrapSeconds = 120;
    verifyCommand = ["curl" "http://127.0.0.1:8080"];
    subnet = "10.77.0.0/24";
  };
  runtimeEvalConfig = import (plainPkgs.path + "/nixos/lib/eval-config.nix");
  runtimeSystem = runtimeEvalConfig {
    system = plainPkgs.stdenv.hostPlatform.system;
    pkgs = plainPkgs;
    modules = [
      (runtimeAb.runtime.podman.nixos {})
      {
        system.stateVersion = "26.05";
        boot.loader.grub.enable = false;
        fileSystems."/".device = "/dev/null";
        services.podman-compose.probe = {
          backend = "compose";
          instances.web = {
            source.services.web = {
              image = "docker.io/library/busybox:latest";
              command = ["sleep" "infinity"];
            };
            exposedPorts.http.port = 18080;
          };
          instances.worker = {
            serviceName = "standalone-worker";
            bindingAliases = ["worker-alias"];
            source.services.worker.image = "docker.io/library/busybox:latest";
          };
        };
      }
    ];
  };
  standaloneRuntimeFact = runtimeSystem.config._ab.runtime.podman.facts."probe-web";
  instanceFact = runtimeAb.runtime.podman.projection.forInstance runtimeSystem.config "probe";
  incusFleet = runtimeAb.runtime.incus.helpers.projectFleet {
    targets = {
      local = {
        manager = "parent";
        controller = "controller-a";
        physicalHost = "metal";
      };
      lab = {
        manager = "parent";
        controller = "controller-a";
        physicalHost = "metal";
        project = "lab";
      };
      nested = {
        manager = "remote";
        controller = "inner";
        physicalHost = "metal";
      };
    };
    instances = {
      child = {
        target = "nested";
        machine.limits.memory.max = "1536MiB";
      };
      web = {
        target = "local";
        machine = {
          limits.memory.max = "2GiB";
          autoStart = false;
          network.ipv4.address = "10.0.0.10";
          state = "stopped";
          waitForSsh = false;
        };
      };
      lab-guest = {
        target = "lab";
        key = "vm";
        host.groups = [];
        machine = {
          name = "guest";
          limits.memory.max = "1GiB";
          autoStart = false;
          kind = "vm";
          network.ipv4.address = "10.0.0.11";
          state = "stopped";
          waitForSsh = false;
        };
      };
    };
  };
  memoryPlan = reserve:
    stackComponent.deployment.incusMemoryPlan {
      inherit (incusFleet) assignments;
      physicalHosts.metal = {
        capacity = "4GiB";
        reserve = "1GiB";
      };
      nestedControllers.inner = {
        guest = "web";
        inherit reserve;
      };
    };
  memory = memoryPlan "256MiB";
  innerBudget = memory.nestedControllers.inner;
  incusSystem = runtimeEvalConfig {
    system = plainPkgs.stdenv.hostPlatform.system;
    pkgs = plainPkgs;
    modules = [
      (runtimeAb.runtime.incus.nixos {
        defaultImages = {
          lxc = "images:debian/12";
          lxcAlias = "debian-12";
          vm = "images:ubuntu/24.04";
          vmAlias = "ubuntu-24-04";
        };
      })
      {
        system.stateVersion = "26.05";
        boot.loader.grub.enable = false;
        fileSystems."/" = {
          device = "/dev/null";
          fsType = "ext4";
        };
        networking.hostName = "incus-probe";
        virtualisation.incus.preseed = {
          config = {};
          networks = [];
          profiles = [];
          projects = [];
          storage_pools = [];
        };
        services.incus-manager = incusFleet.managers.parent;
      }
    ];
  };
  standaloneIncusLxc = builtins.fromJSON incusSystem.config.environment.etc."incus-machines/web.json".text;
  standaloneIncusVm = builtins.fromJSON incusSystem.config.environment.etc."incus-machines/lab.vm.json".text;
  incusAssignments = runtimeAb.runtime.incus.helpers.instanceAssignments;
  manager = controller: {
    inherit controller;
    config = incusSystem.config;
  };
  assignments = incusAssignments {
    local = manager "controller-a";
    remote = manager "controller-b";
  };
  assignmentDiff = runtimeAb.runtime.incus.helpers.compareAssignments {
    assignments =
      incusFleet.assignments
      // {
        lab-guest = incusFleet.assignments.lab-guest // {state = "running";};
      };
    managers = {
      parent = manager "controller-a";
      remote = manager "controller-b";
    };
  };
  incusProxyProbe = runtimeAb.runtime.incus.helpers.mkIncusProxy {
    connectHost = "10.0.0.2";
    listenPort = 8443;
  };
  incusImageProbe = runtimeAb.runtime.incus.images.mkBase {
    mkNixosSystem = args: args;
    machineProfile = {name = "probe-profile";};
    modules = ["probe-module"];
  };
  runtimeLxcProfileSystem = runtimeEvalConfig {
    system = plainPkgs.stdenv.hostPlatform.system;
    pkgs = plainPkgs;
    modules = [
      runtimeAb.runtime.incus.profiles.lxc
      {
        system.stateVersion = "26.05";
        fileSystems."/" = {
          device = "/dev/null";
          fsType = "ext4";
        };
      }
    ];
  };
  lxcWithGetty = runtimeLxcProfileSystem.extendModules {
    modules = [
      (
        if runtimeLxcProfileSystem.options.services.getty ? enable
        then {services.getty.enable = true;}
        else {console.enable = true;}
      )
    ];
  };
  runtimeVmProfileSystem = runtimeEvalConfig {
    system = plainPkgs.stdenv.hostPlatform.system;
    pkgs = plainPkgs;
    modules = [
      runtimeAb.runtime.incus.profiles.vm
      {
        system.stateVersion = "26.05";
        boot.loader.grub.enable = false;
        fileSystems."/" = {
          device = "/dev/null";
          fsType = "ext4";
        };
      }
    ];
  };
  wireguardPeerProbe = runtimeAb.runtime.network.wireguard.mkPeer {
    publicKey = "test-public-key";
    allowedIPs = ["10.77.0.2/32"];
  };
  services = servicesEntry {core = coreLib;};
  localServices = [
    {
      services = {
        probe = {pkgs, ...}: {value = pkgs.marker;};
        unused = throw "forced an unselected service factory";
      };
    }
  ];
  extended = registry.withExtensions localServices;
  selected = (extended.withRepository repository).forPkgs lazyArgs;
  rebound =
    (selected.nixos.packageModule {
      sourcePath = {ab, ...}: ab.services.probe;
      module = {package}: package;
    }).__boundModuleFactory {} {
      specialArgs.abNixosPkgs = plainPkgs // {marker = "target";};
    };
  rejects = value: !(builtins.tryEval value).success;
  contributed = additions: ((registry.withExtensions additions).forPkgs lazyArgs).services;
  servicesAb = coreLib.mk {
    pkgs = plainPkgs;
    extensions = [
      runtime.extension
      services.extension
    ];
  };
  servicesOnlyAb = coreLib.mk {
    pkgs = plainPkgs;
    extensions = [services.extension];
  };
  kanidmApplyProbe = servicesAb.services.kanidm.mkApplyScript {
    name = "kanidm-probe";
    url = "https://auth.example.test";
    kanidmPackage = plainPkgs.hello;
  };
  aiBackendProbe = servicesAb.services.ai.backends.backendConfig "ollama" servicesAb.services.ai.catalog.gemma4-e2b;
  aiPrefetchProbe = servicesAb.services.ai.prefetch.resolveHf {
    catalog = servicesAb.services.ai.catalog;
    selections = {
      gemma4-12b = ["bf16-eagle3"];
      qwen38-27b-fp8 = false;
    };
  };
  nginxIngressProbe = servicesAb.services.nginx.model.normalize {
    http.proxies.api = {
      serverNames = ["api.example.test"];
      port = 18080;
      upstreams = ["127.0.0.1:18080"];
    };
  };
  nginxRenderedProbe = servicesAb.services.nginx.renderer.http {
    ingress = nginxIngressProbe;
  };
  tailscaleProbe = servicesAb.services.tailscale.mkSecretBackedClient {
    config.age.secrets.tailscale-auth-key.path = "/run/agenix/tailscale-auth-key";
    authKeyFile = plainPkgs.writeText "tailscale-auth-key" "fixture";
    port = 0;
    advertiseTags = ["tag:test"];
  };
  stalwartApplyProbe = servicesAb.services.stalwart.mkApplyScript {
    name = "stalwart-probe";
    cliPackage = plainPkgs.hello;
    configHostPath = "/fixture/stalwart/config.json";
    dataDir = "/fixture/stalwart/data";
    image = "fixture/stalwart:unused";
    planHostPath = "/fixture/stalwart/plan.json";
    runtime = "systemd";
    serviceName = "stalwart-probe.service";
  };
  piWebSystem = runtimeEvalConfig {
    system = plainPkgs.stdenv.hostPlatform.system;
    pkgs = plainPkgs;
    modules = [
      (servicesAb.services.piWeb.nixos {
        defaultPackage = plainPkgs.hello;
        defaultUser = "tester";
      })
      {
        system.stateVersion = "26.05";
        boot.loader.grub.enable = false;
        fileSystems."/" = {
          device = "/dev/null";
          fsType = "ext4";
        };
        users.users.tester = {
          isNormalUser = true;
          home = "/home/tester";
          packages = [plainPkgs.git];
        };
        services.pi-web.enable = true;
      }
    ];
  };
  fakeActivesyncAwl = plainPkgs.runCommand "ab-services-activesync-awl-fixture" {} ''
    mkdir -p "$out/share/awl/inc"
  '';
  fakeActivesyncPackage =
    plainPkgs.runCommand "ab-services-activesync-package-fixture" {
      passthru.awl = fakeActivesyncAwl;
    } ''
      mkdir -p +      "$out/share/z-push/autodiscover" +      "$out/share/z-push/backend/combined" +      "$out/share/z-push/backend/imap" +      "$out/share/z-push/backend/caldav" +      "$out/share/z-push/backend/carddav"
      touch +      "$out/share/z-push/index.php" +      "$out/share/z-push/autodiscover/autodiscover.php"
    '';
  activesyncSystem = runtimeEvalConfig {
    system = plainPkgs.stdenv.hostPlatform.system;
    pkgs = plainPkgs;
    modules = [
      (servicesAb.services.activesync.nixos {
        defaultPackage = fakeActivesyncPackage;
      })
      {
        system.stateVersion = "26.05";
        boot.loader.grub.enable = false;
        fileSystems."/" = {
          device = "/dev/null";
          fsType = "ext4";
        };
        services.activesync = {
          enable = true;
          publicHostName = "sync.example.test";
          phpFpm = {
            listenAddress = "127.0.0.1";
            port = 19000;
          };
          imap = {
            server = "127.0.0.1";
            port = 1993;
          };
          smtp = {
            host = "ssl://127.0.0.1";
            port = 1465;
            peerName = "smtp.example.test";
          };
          dav = {
            protocol = "http";
            server = "127.0.0.1";
            port = 18080;
          };
          nginx.fastcgiPass = "127.0.0.1:19000";
        };
      }
    ];
  };
  observabilitySystem = runtimeEvalConfig {
    system = plainPkgs.stdenv.hostPlatform.system;
    pkgs = plainPkgs;
    modules = [
      servicesAb.services.observability.vectorAgent.module
      {
        system.stateVersion = "26.05";
        boot.loader.grub.enable = false;
        fileSystems."/" = {
          device = "/dev/null";
          fsType = "ext4";
        };
        networking.hostName = "vector-probe";
        services.vector-agent = {
          enable = true;
          user = "root";
          group = "root";
          enableSelfMetrics = true;
          hub = {
            logsAddress = "127.0.0.1:6000";
            metricsAddress = "127.0.0.1:6001";
            tls = {
              enable = true;
              caCertPath = "/run/vector/ca.crt";
              clientCertPath = "/run/vector/client.crt";
              clientKeyPath = "/run/vector/client.key";
            };
          };
        };
      }
    ];
  };
  zerobyteApplyProbe = servicesAb.services.zerobyte.mkApplyScript {
    name = "zerobyte-probe";
    clientId = "probe";
    clientSecretFile = "/run/zerobyte/probe-secret";
    domain = "example.test";
    discoveryEndpoint = "https://auth.example.test/.well-known/openid-configuration";
    issuerUrl = "https://auth.example.test/oauth2/openid/zerobyte";
  };
  machineIdSystem = runtimeEvalConfig {
    system = plainPkgs.stdenv.hostPlatform.system;
    pkgs = plainPkgs;
    modules = [
      servicesAb.services.machineId.module
      {
        system.stateVersion = "26.05";
        boot.loader.grub.enable = false;
        fileSystems."/" = {
          device = "/dev/null";
          fsType = "ext4";
        };
        networking.hostName = "machine-id-probe";
        services."machine-id" = {
          enable = true;
          opensshHostKeys.enable = false;
          runtimeHostname.enable = true;
        };
      }
    ];
  };
  fail2banSystem = runtimeEvalConfig {
    system = plainPkgs.stdenv.hostPlatform.system;
    pkgs = plainPkgs;
    modules = [
      servicesAb.services.fail2banHelper.module
      {
        system.stateVersion = "26.05";
        boot.loader.grub.enable = false;
        fileSystems."/" = {
          device = "/dev/null";
          fsType = "ext4";
        };
        networking.nftables.enable = true;
        services.fail2ban.enable = true;
        services.fail2ban-helper = {
          enable = true;
          ipv6PrefixLength = 56;
          exactBanSeconds = 900;
        };
      }
    ];
  };
  mailDirectoryProbe = servicesAb.services.mailDirectory.mkUserdataDirectory {
    domainName = "example.test";
    groupDefinitions.team = {
      mailingList = true;
      shared = {
        enable = true;
        name = "team-shared";
      };
    };
    groupSets = {
      names = ["team"];
      members.team = ["alice"];
    };
    users.alice.email = "alice@example.test";
  };
  postgresExtensionProbe = servicesAb.services.postgresExtensions.mkTimescalePolicy {
    imageTag = "pg18.6-ts2.30.1";
    extensions.vector = "0.8.6";
  };
  repo = repoEntry {
    core = coreLib;
    repository = import repositoryFixtureSource;
  };
  repoAb = coreLib.mk {
    pkgs = plainPkgs;
    extensions = [repo.extension];
  };
  repoPackages = repoAb.repo.packages;
  repoTasks = repoAb.repo.tasks;
  lazyRepo = repoEntry {
    core = coreLib;
    repository =
      (import repositoryFixtureSource)
      // {externalPackagesFor = _system: throw "unused repository packages were forced";};
  };
  lazyRepoAb = coreLib.mk {
    pkgs = plainPkgs;
    extensions = [lazyRepo.extension];
  };
  # The same package is local to the provider, external to this consumer.
  consumer = repoEntry {
    core = coreLib;
    repository =
      (import repositoryFixtureSource)
      // {
        manifest.packages.fixture = {
          aliases = ["fixture-alias"];
          toolingPackages.fixture-tool = [];
          rootApp = true;
        };
        externalPackagesFor = _: {inherit (repoPackages.packages) fixture;};
      };
  };
  imported =
    (coreLib.mk {
      pkgs = plainPkgs;
      extensions = [consumer.extension];
    }).repo;
  repoWithoutChecks = repoEntry {
    core = coreLib;
    repository = builtins.removeAttrs (import repositoryFixtureSource) ["checksFor"];
  };
  repoWithoutChecksAb = coreLib.mk {
    pkgs = plainPkgs;
    extensions = [repoWithoutChecks.extension];
  };
  stackComponent = stackEntry {core = coreLib;};
  stack = stackComponent.mk {
    definition = import deploymentFixtureSource;
  };
  systemComponent = systemEntry {core = coreLib;};
  systemAb = coreLib.mk {
    inherit (lazyArgs) pkgs;
    extensions = [systemComponent.extension];
  };
  systemDiskoProbe = systemAb.system.storage.disko.mkExt4 {
    size = "8G";
    label = "probe";
    mountpoint = "/";
  };
  installerStorageProbe = systemComponent.installer.storageOverride {
    lib = pkgs.lib;
    disk = "/dev/installer-probe";
  };

  project = coreLib.project {
    projectRoot = root;
  };
  packageProbe = project.packageFor {
    inherit pkgs;
    packageFile = {
      ab,
      callPackage,
      pkgs,
      ...
    }: let
      outerGo = ab.toolchains.go null;
      nested = callPackage ({
        ab,
        pkgs,
        ...
      }:
        assert (ab.toolchains.go null).id == outerGo.id;
          pkgs.runCommand "ab-package-context-nested" {} "touch $out") {};
    in
      assert outerGo.id == (pkgs.toolchains.go null).id; nested;
  };
  flakeUtils.lib = {
    defaultSystems = [system];
    eachSystem = systems: f:
      builtins.foldl' (outputs: currentSystem:
        builtins.foldl' (result: key:
          result
          // {
            ${key} =
              (result.${key} or {})
              // {${currentSystem} = (f currentSystem).${key};};
          })
        outputs (builtins.attrNames (f currentSystem))) {}
      systems;
  };
  childOutputs = project.mkFlakeOutputs ({
    ab,
    callPackage,
    ...
  }: let
    outerGo = ab.toolchains.go null;
  in
    callPackage ({
      ab,
      pkgs,
      ...
    }:
      assert (ab.toolchains.go null).id == outerGo.id;
        pkgs.runCommand "ab-child-context-nested" {} "touch $out") {}) {
    nixpkgs = throw "injected package set must not force nixpkgs";
    flake-utils = flakeUtils;
    systems = [system];
    defaultSystem = system;
    pkgsForSystem = _: pkgs;
  };
  childProbe = childOutputs.packages.${system}.default;

  expected = {
    core = {
      name = "ab-core";
      dependencies = {
        required = [];
        optional = [];
      };
    };
    runtime = {
      name = "ab-runtime";
      dependencies = {
        required = ["core"];
        optional = [];
      };
    };
    services = {
      name = "ab-services";
      dependencies = {
        required = ["core"];
        optional = [];
      };
    };
    repo = {
      name = "ab-repo";
      dependencies = {
        required = ["core"];
        optional = [];
      };
    };
    stack = {
      name = "ab-stack";
      dependencies = {
        required = ["core"];
        optional = [];
      };
    };
    system = {
      name = "ab-system";
      dependencies = {
        required = ["core"];
        optional = [];
      };
    };
  };
in
  assert builtins.pathExists (sources.registry + "/repo/update/helper.py");
  assert !(builtins.pathExists (sources.registry + "/flake"));
  assert builtins.functionArgs coreLib.mk
  == {
    extensions = true;
    pkgs = false;
    projectRoot = true;
    treefmtConfig = true;
  };
  assert builtins.functionArgs runtimeEntry == {core = false;};
  assert builtins.functionArgs servicesEntry
  == {
    core = false;
    serviceSets = true;
  };
  assert builtins.functionArgs services.mk == {pkgs = false;};
  assert builtins.functionArgs repoEntry
  == {
    core = false;
    repository = true;
  };
  assert builtins.functionArgs stackEntry == {core = false;};
  assert builtins.functionArgs systemEntry == {core = false;};
  assert builtins.attrNames coreLib == ["bindingAliasesOption" "dependencies" "flake" "mk" "name" "packageScope" "project" "registryModule" "splitStaticSites" "testing" "toolchainOverlays" "validation" "validationPaths"];
  assert builtins.attrNames coreLib.flake == ["apps" "devShells"];
  assert builtins.removeAttrs coreLib ["bindingAliasesOption" "flake" "mk" "packageScope" "project" "registryModule" "splitStaticSites" "testing" "toolchainOverlays" "validation" "validationPaths"] == expected.core;
  assert coreLib.validation.isName "stack-1";
  assert builtins.attrNames plainAb == coreNames;
  assert builtins.attrNames lazyAb == coreNames;
  assert builtins.attrNames ab.build
  == ["aggregate" "bun" "cargoWorkspace" "crane" "go" "node" "python" "rust" "shell" "staticWeb" "trunk" "web"];
  assert pkgs.lib.isFunction ab.build.bun && pkgs.lib.isFunction ab.build.bun.webStatic;
  assert builtins.attrNames ab.build.node == ["npm"];
  assert builtins.attrNames ab.platform == ["db" "target"];
  assert builtins.attrNames ab.platform.db == ["bunPostgres" "bunSqlite" "d1" "hyperdrivePostgres"];
  assert builtins.attrNames ab.platform.target == ["bunHttp" "cloudflareWorker"];
  assert builtins.attrNames ab.web == ["devTools" "release" "static" "tools"];
  assert builtins.attrNames ab.web.static == ["compose"];
  assert builtins.attrNames ab.web.tools == ["externalizeInlineScript" "validateStaticRoot"];
  assert builtins.attrNames ab.package == ["check" "checks" "installBin" "ops" "wire" "withDeps"];
  assert builtins.attrNames ab.flake == ["app" "modules" "outputs"];
  assert builtins.attrNames ab.nixos
  == ["composeServices" "http" "identity" "natsClient" "packageModule" "postgresClient" "registryModule" "service" "systemService" "tcpService" "userService"];
  assert coreLib.registryModule == ab.nixos.registryModule;
  assert builtins.attrNames registry == ["core" "forPkgs" "repo" "runtime" "services" "stack" "system" "withExtensions" "withRepository"];
  assert builtins.attrNames (contributed []) == builtins.attrNames composedAb.services;
  assert builtins.attrNames (extended.services.mk lazyArgs) == builtins.attrNames selected.services;
  assert selected.repo.root == repository.root && selected.services ? unused;
  assert (builtins.head rebound.imports).value == "target";
  assert rejects (registry.withExtensions [{unknown = {};}]);
  assert rejects (registry.withExtensions [{services = [];}]);
  assert rejects (contributed [{services.nginx = throw "forced duplicate";}]);
  assert rejects (contributed (localServices ++ localServices));
  assert rejects (contributed [{services."bad name" = _: {};}]);
  assert rejects (contributed [{services.bad = false;}]).bad;
  assert rejects (contributed [{services.bad = _: null;}]).bad;
  assert builtins.attrNames composedAb == namesWith ["runtime" "services" "system"];
  assert builtins.attrNames repositoryComposedAb == namesWith ["repo" "runtime" "services" "system"];
  assert builtins.attrNames repositoryComposedAb.repo == ["checks" "packages" "root" "tasks"];
  assert repositoryComposedAb.repo.root == repository.root;
  assert builtins.attrNames systemAb == namesWith ["system"];
  assert (ab.toolchains.go null).id == (pkgs.toolchains.go null).id;
  assert builtins.removeAttrs runtime ["extension" "incus" "mk" "podman" "testing"] == expected.runtime;
  assert !(plainAb ? runtime);
  assert !(plainAb ? repo);
  assert !(plainAb ? system);
  assert builtins.attrNames runtimeAb.runtime == ["incus" "network" "podman"];
  assert builtins.removeAttrs systemComponent ["extension" "hardware" "installer" "mk" "modules" "nix" "profiles" "storage"] == expected.system;
  assert builtins.attrNames systemAb.system == ["hardware" "installer" "modules" "nix" "profiles" "storage"];
  assert builtins.attrNames systemAb.system.nix == ["guardedGc" "module"];
  assert builtins.attrNames systemComponent.installer == ["buildImage" "images" "module" "persistence" "scripts" "storageOverride"];
  assert builtins.attrNames systemComponent.installer.scripts == ["builder" "genericInstallHelp" "installerToDisk" "offlineInstall" "persistence"];
  assert builtins.attrNames systemAb.system.profiles == ["incusGuest" "mkWmModule" "vm"];
  assert builtins.attrNames systemAb.system.modules
  == ["boot" "desktop" "gpg" "hardware" "kernel" "mdns" "neovim" "networkManaged" "networkWifi" "nixLd" "options" "security" "ssh" "sudo" "swapAuto" "sysctl" "systemd" "users"];
  assert builtins.attrNames systemAb.system.modules.sysctl == ["coredump" "inotify" "panic" "sysrq" "vm"];
  assert builtins.attrNames systemAb.system.hardware == ["amdgpuStrix" "desktop" "devices" "logitech" "mesa" "mt7921e" "nvidia" "openrgb" "tpm"];
  assert builtins.functionArgs systemComponent.storage.diskoModule == {overridePathForHost = true;};
  assert systemDiskoProbe.size == "8G";
  assert systemDiskoProbe.content.format == "ext4";
  assert systemDiskoProbe.content.mountpoint == "/";
  assert installerStorageProbe ? config;
  assert builtins.attrNames runtimeAb.runtime.incus == ["certs" "helpers" "helpersFor" "images" "nixos" "profiles" "scripts"];
  assert builtins.attrNames runtimeAb.runtime.incus.images == ["mkBase"];
  assert builtins.attrNames runtimeAb.runtime.incus.profiles == ["lxc" "vm"];
  assert builtins.attrNames runtimeAb.runtime.incus.scripts == ["certs" "manager"];
  assert builtins.attrNames runtimeAb.runtime.network == ["tunnels" "wireguard"];
  assert builtins.attrNames runtimeAb.runtime.network.tunnels == ["cloudflare" "managed" "rathole"];
  # Reserve stopped guests. The remote controller's child fits inside web,
  # not on top of the physical host's already full reservation.
  assert memory.physicalHosts.metal.guestBytes
  == {
    lab-guest = 1024 * 1024 * 1024;
    web = 2 * 1024 * 1024 * 1024;
  };
  assert [innerBudget.guest innerBudget.parentController innerBudget.physicalHost] == ["web" "controller-a" "metal"];
  assert innerBudget.guestBytes == {child = 1536 * 1024 * 1024;};
  assert memory.physicalHosts.metal.remainingBytes == 0;
  assert innerBudget.remainingBytes == 256 * 1024 * 1024;
  assert !(builtins.tryEval (memoryPlan "1GiB")).success;
  assert incusFleet.hosts
  == {
    lab-guest = {
      target = "10.0.0.11";
      parent = "parent";
      proxyJump = "parent";
      resourceId = "lab.vm";
      groups = [];
    };
  };
  assert map (a: [a.manager a.controller a.logicalName a.project a.instance a.state]) assignments
  == [
    ["local" "controller-a" "web" "default" "web" "stopped"]
    ["local" "controller-a" "lab.vm" "lab" "guest" "stopped"]
    ["remote" "controller-b" "web" "default" "web" "stopped"]
    ["remote" "controller-b" "lab.vm" "lab" "guest" "stopped"]
  ];
  assert map (a: a.name) assignmentDiff.missing == ["child"];
  assert map (a: [a.controller a.instance]) assignmentDiff.extra == [["controller-b" "web"] ["controller-b" "guest"]];
  assert map (a: [a.name a.project a.instance a.projected.state a.declared.state]) assignmentDiff.changed
  == [["lab-guest" "lab" "guest" "running" "stopped"]];
  assert !(builtins.tryEval (incusAssignments {remote = manager " ";})).success;
  assert !(builtins.tryEval (incusAssignments {
    local = manager "controller-a";
    remote = manager "controller-a";
  })).success;
  assert incusProxyProbe.extraProperties.listen == "tcp:127.0.0.1:8443";
  assert incusProxyProbe.extraProperties.connect == "tcp:10.0.0.2:8443";
  assert incusImageProbe.hostName == "nixos";
  assert incusImageProbe.system == "x86_64-linux";
  assert incusImageProbe.machineProfile.name == "probe-profile";
  assert incusImageProbe.modules == ["probe-module"];
  assert runtimeLxcProfileSystem.config.boot.isContainer;
  assert !(runtimeLxcProfileSystem.config.systemd.services.console-getty.enable or false);
  assert lxcWithGetty.config.systemd.services.console-getty.enable;
  assert runtimeLxcProfileSystem.config.systemd.services.nixos-lxc-boot-system-links.wantedBy == ["sysinit.target"];
  assert runtimeLxcProfileSystem.config.systemd.network.networks."10-eth0".DHCP == "yes";
  assert runtimeVmProfileSystem.config.virtualisation.incus.agent.enable;
  assert runtimeVmProfileSystem.config.systemd.network.networks."10-eth0".DHCP == "yes";
  assert wireguardPeerProbe.publicKey == "test-public-key";
  assert wireguardPeerProbe.allowedIPs == ["10.77.0.2/32"];
  assert builtins.attrNames runtimeAb.runtime.podman == ["compose" "facts" "firewallModule" "hostModule" "nixos" "policy" "projection" "quadlet" "scripts"];
  assert runtimeAb.runtime.podman.facts.version == 2;
  assert builtins.attrNames runtimeAb.runtime.podman.scripts
  == ["composeHelper" "composectl" "globalHelper" "imageHelper" "quadletHelper"];
  assert (runtimeAb.runtime.podman.compose.metadata {
    composeFiles = ["compose.yml"];
    pullComposeFiles = [];
    composeArgs = ["--project-name" "runtime-probe"];
    expectedServices = ["web"];
  }).kind
  == "compose";
  assert runtimeFactProbe.version == 2;
  assert runtimeFactProbe.ports
  == [
    {
      name = "http";
      port = 8080;
      protocols = ["tcp"];
    }
  ];
  assert runtimeFactProbe.dependencies.hard == ["database-ready.target"];
  assert runtimeFactProbe.units.primary == "probe.service";
  assert runtimeFactProbe.paths.secrets.files.token == "/srv/probe/.runtime/token";
  assert runtimeFactProbe.readiness.timeoutSeconds == 60;
  assert runtimeFactProbe.resources.identity
  == {
    home = "/home/probe-user";
    name = "probe-user";
    rootless = true;
    uid = "1234";
  };
  assert runtimeFactProbe.resources.storage
  == {
    dataPaths = [];
    workingDirectory = "/srv/probe";
  };
  assert runtimeFactProbe.resources.network.subnet == "10.77.0.0/24";
  assert runtimeFactProbe.resources.network.ports == runtimeFactProbe.ports;
  assert runtimeFactProbe.resources.control.socket == "/run/user/1234/podman/podman.sock";
  assert !(runtimeFactProbe ? nginxRoutes);
  assert !(builtins.head runtimeFactProbe.ports ? nginxHostNames);
  assert !(builtins.head runtimeFactProbe.ports ? tunnels);
  assert instanceFact "web" == standaloneRuntimeFact;
  assert (instanceFact "worker").name == "standalone-worker";
  assert runtimeSystem.config._ab.nixos.serviceBindings.worker-alias == ["standalone-worker"];
  assert standaloneRuntimeFact.backend == "compose";
  assert standaloneRuntimeFact.version == 2;
  assert standaloneRuntimeFact.resources.identity.name == "root";
  assert standaloneRuntimeFact.resources.identity.uid == "0";
  assert standaloneRuntimeFact.resources.identity.rootless == false;
  assert standaloneRuntimeFact.resources.control.socket == "/run/podman/podman.sock";
  assert standaloneRuntimeFact.ports
  == [
    {
      name = "http";
      port = 18080;
      protocols = ["tcp"];
    }
  ];
  assert standaloneIncusLxc.kind == "lxc";
  assert standaloneIncusLxc.imageAlias == "debian-12";
  assert standaloneIncusVm.kind == "vm";
  assert standaloneIncusVm.imageAlias == "ubuntu-24-04";
  assert !(builtins.tryEval (builtins.deepSeq (coreLib.mk {
      pkgs = plainPkgs;
      extensions = [(_args: {build = {};})];
    })
    true)).success;
  assert builtins.removeAttrs services ["ai" "analytics" "extension" "mk" "modules" "nginx" "stalwart" "testing"] == expected.services;
  assert builtins.attrNames services.ai == ["backends" "catalog" "consumer" "deployment" "inference" "modelPrefetch" "module" "prefetch" "projection" "runtime"];
  assert builtins.attrNames services.modules == ["ai" "az" "azAgent" "azAgentNixosAdapter" "azAgentPodmanAdapter" "rolloutHealth"];
  assert builtins.attrNames servicesAb.services
  == [
    "activesync"
    "ai"
    "analytics"
    "az"
    "az-agent"
    "excalidash"
    "fail2banHelper"
    "forgejo"
    "hostNetworkQos"
    "kache"
    "kanidm"
    "llamaRouter"
    "machineId"
    "mailDirectory"
    "modelReconciler"
    "nginx"
    "observability"
    "ollama"
    "piWeb"
    "postgres"
    "postgresExtensions"
    "stalwart"
    "support"
    "tailscale"
    "uauth"
    "websites"
    "zerobyte"
  ];
  assert builtins.attrNames servicesOnlyAb.services == builtins.attrNames servicesAb.services;
  assert !(servicesOnlyAb ? runtime);
  assert builtins.attrNames servicesAb.services.activesync == ["nixos"];
  assert builtins.attrNames servicesAb.services.az-agent == ["module" "nixosAdapter" "podmanAdapter"];
  assert builtins.attrNames servicesAb.services.az == ["module"];
  assert builtins.attrNames servicesAb.services.ai == ["backends" "catalog" "consumer" "deployment" "inference" "modelPrefetch" "module" "prefetch" "projection" "runtime"];
  assert builtins.attrNames servicesAb.services.ai.deployment == ["plan"];
  assert aiBackendProbe == {ref = "gemma4:e2b";};
  assert builtins.map (unit: unit.id) aiPrefetchProbe.units == ["hf:gemma4-12b" "hf:gemma4-12b:bf16-eagle3"];
  assert builtins.attrNames servicesAb.services.ai.modelPrefetch == ["cachePreparer" "script"];
  assert builtins.baseNameOf servicesAb.services.ai.runtime == "runtime.py";
  assert builtins.baseNameOf servicesAb.services.ai.modelPrefetch.script == "model-prefetch.sh";
  assert builtins.baseNameOf servicesAb.services.ai.modelPrefetch.cachePreparer == "model-prefetch-cache.py";
  assert builtins.attrNames servicesAb.services.excalidash == ["mkHelperScript"];
  assert builtins.attrNames servicesAb.services.fail2banHelper == ["module"];
  assert builtins.attrNames servicesAb.services.forgejo == ["mkApplyScript"];
  assert builtins.attrNames servicesAb.services.hostNetworkQos == ["module"];
  assert builtins.attrNames servicesAb.services.kanidm == ["mkApplyScript" "mkPasswordAutoApplyScript" "mkServerConfig"];
  assert (builtins.functionArgs servicesAb.services.kanidm.mkApplyScript).kanidmPackage == false;
  assert plainPkgs.lib.hasSuffix "/bin/kanidm-probe" (plainPkgs.lib.getExe kanidmApplyProbe);
  assert builtins.attrNames servicesAb.services.llamaRouter
  == [
    "mkModelReconciler"
    "renderModelsPresetIni"
    "validModelRef"
    "validOptionName"
    "validOptionValue"
    "validOptions"
    "validSectionName"
  ];
  assert builtins.attrNames servicesAb.services.machineId == ["module"];
  assert builtins.attrNames servicesAb.services.mailDirectory == ["mkUserdataDirectory"];
  assert builtins.attrNames servicesAb.services.modelReconciler == ["mkApplication" "mkStateBinding"];
  assert builtins.attrNames servicesAb.services.nginx.model == ["empty" "normalize" "rateLimit" "types"];
  assert builtins.attrNames servicesAb.services.nginx.renderer == ["http" "stream" "tls"];
  assert servicesAb.services.nginx ? ingressComposerFor;
  assert builtins.attrNames servicesAb.services.nginx.podman == ["policy" "projection"];
  assert builtins.attrNames servicesAb.services.nginx.model.types
  == ["httpProxy" "httpRedirect" "httpRoute" "rateLimitOverride" "rateLimitProfile" "streamProxy"];
  assert servicesAb.services.nginx ? module;
  assert servicesAb.services.nginx ? helper;
  assert nginxIngressProbe.http.proxies.api.serverNames == ["api.example.test"];
  assert plainPkgs.lib.hasInfix "server_name api.example.test;" nginxRenderedProbe;
  assert plainPkgs.lib.hasInfix "server 127.0.0.1:18080;" nginxRenderedProbe;
  assert builtins.attrNames servicesAb.services.observability == ["dashboards" "nginxAgent" "vectorAgent" "vectorHub"];
  assert builtins.attrNames servicesAb.services.observability.vectorHub == ["settings"];
  assert builtins.attrNames servicesAb.services.observability.dashboards == ["websiteRequests"];
  assert servicesAb.services.analytics.adapters.umami.compose == services.analytics.umami.compose;
  assert servicesAb.services.analytics.adapters.umami.launcher == services.analytics.umami.launcher;
  assert builtins.attrNames servicesAb.services.analytics == ["adapters" "checks" "dashboardIndex" "endpoint" "instancesModule" "maintenance" "namedEndpoints" "options" "resolveEvents" "resolveImports" "resolveInstances" "resolveWebsiteAttachments"];
  assert builtins.attrNames servicesAb.services.websites == ["aliasesFor" "backendForBinding" "backendForClient" "backendOptions" "connectionsModule" "instances" "module" "options" "requestBindings" "resolve" "routeOptions" "siteOptions"];
  assert builtins.attrNames servicesAb.services.websites.instances == ["mk" "module" "options" "resolve" "select" "serve"];
  assert builtins.attrNames servicesAb.services.uauth == ["check" "module"];
  assert !(servicesAb.services.nginx ? hosting);
  assert servicesAb.services.support.parseUpstreamHost "[FD00::0001]:8080" == "fd00:0:0:0:0:0:0:1";
  assert servicesAb.services.support.parseUpstreamHost "[::1]:65536" == null;
  assert servicesAb.services.support.parseIpAddress "::ffff:127.0.0.1" == "0:0:0:0:0:ffff:7f00:1";
  assert servicesAb.services.support.parseIpAddress "127.1" == null;
  assert servicesAb.services.support.parseIpAddress "fe80::1%eth0" == null;
  assert servicesAb.services.support.parseIpAddress "::ffff:999.0.0.1" == null;
  assert !servicesAb.services.support.validUpstream "[::ffff:0.0.0.0]:80";
  assert builtins.attrNames servicesAb.services.observability.vectorAgent == ["module"];
  assert builtins.attrNames servicesAb.services.ollama == ["mkModelReconciler"];
  assert builtins.attrNames servicesAb.services.piWeb == ["nixos"];
  assert builtins.functionArgs servicesAb.services.piWeb.nixos
  == {
    defaultPackage = true;
    defaultUser = true;
  };
  assert piWebSystem.config.systemd.services.pi-web.serviceConfig.User == "tester";
  assert plainPkgs.lib.hasInfix "--hostname 127.0.0.1 --port 30141" piWebSystem.config.systemd.services.pi-web.serviceConfig.ExecStart;
  assert piWebSystem.config.systemd.services.pi-web.environment.PATH
  == builtins.concatStringsSep ":" [
    "/etc/profiles/per-user/tester/bin"
    "/run/current-system/sw/bin"
    "/etc/profiles/per-user/tester/sbin"
    "/run/current-system/sw/sbin"
  ];
  assert builtins.attrNames servicesAb.services.postgresExtensions == ["mkRunner" "mkTimescalePolicy" "release"];
  assert builtins.attrNames servicesAb.services.postgresExtensions.release == ["mkRunner" "release"];
  assert builtins.attrNames servicesAb.services.stalwart == ["mkApplyScript" "mkDataStoreConfig" "mkUserdataProvisioning"];
  assert (builtins.functionArgs servicesAb.services.stalwart.mkApplyScript).cliPackage == false;
  assert plainPkgs.lib.hasSuffix "/bin/stalwart-probe" (plainPkgs.lib.getExe stalwartApplyProbe);
  assert builtins.fromJSON (servicesAb.services.stalwart.mkDataStoreConfig {})
  == {
    "@type" = "RocksDb";
    path = "/var/lib/stalwart";
  };
  assert builtins.attrNames servicesAb.services.support == ["httpsOrigin" "httpsOriginHost" "isLoopbackUpstream" "isRuntimePath" "parseIpAddress" "parseUpstreamHost" "privateIPv4Type" "userService" "validUpstream"];
  assert builtins.attrNames servicesAb.services.support.userService == ["mkTimeoutReadyAttrs"];
  assert builtins.attrNames servicesAb.services.tailscale == ["mkOptionalAuthKeyClient" "mkSecretBackedClient"];
  assert tailscaleProbe.services.tailscale.enable;
  assert tailscaleProbe.services.tailscale.port == 0;
  assert tailscaleProbe.services.tailscale.extraUpFlags == ["--advertise-tags=tag:test"];
  assert builtins.attrNames servicesAb.services.zerobyte == ["mkApplyScript"];
  assert (servicesAb.services.support.userService.mkTimeoutReadyAttrs 90).serviceConfig.TimeoutStartSec == 90;
  assert builtins.all (entry: entry.assertion)
  (servicesAb.services.modelReconciler.mkStateBinding {
    stateDirectory = "ai/reconciler";
    stateName = "probe.json";
  }).assertions;
  assert mailDirectoryProbe.groups.team.listAddress == "team@example.test";
  assert mailDirectoryProbe.groups.team.sharedAddress == "team-shared@example.test";
  assert mailDirectoryProbe.groups.team.recipients == ["alice@example.test"];
  assert postgresExtensionProbe.image == "docker.io/timescale/timescaledb-ha:pg18.6-ts2.30.1";
  assert postgresExtensionProbe.postgresMajor == 18;
  assert postgresExtensionProbe.extensions.vector.target == "0.8.6";
  assert servicesAb.services.postgresExtensions.release.release.postgresMajor == 18;
  assert activesyncSystem.config.services.activesync.package == fakeActivesyncPackage;
  assert activesyncSystem.config.users.users.zpush.isSystemUser;
  assert activesyncSystem.config.services.phpfpm.pools.activesync.settings.listen == "127.0.0.1:19000";
  assert plainPkgs.lib.hasInfix "server_name sync.example.test;" activesyncSystem.config.services.activesync.nginx.serverConfig;
  assert observabilitySystem.config.services.vector.enable;
  assert observabilitySystem.config.systemd.services.vector.serviceConfig.User == "root";
  assert observabilitySystem.config.services.vector.settings.sinks.hub_logs.address == "127.0.0.1:6000";
  assert observabilitySystem.config.services.vector.settings.sinks.hub_metrics.address == "127.0.0.1:6001";
  assert plainPkgs.lib.hasSuffix "/bin/zerobyte-probe" (plainPkgs.lib.getExe zerobyteApplyProbe);
  assert fail2banSystem.config.services.fail2ban-helper.enable;
  assert fail2banSystem.config.services.fail2ban.bantime == "900s";
  assert builtins.elem "d /var/lib/fail2ban/fail2ban-helper 0750 root root -" fail2banSystem.config.systemd.tmpfiles.rules;
  assert fail2banSystem.config.networking.nftables.tables.fail2ban_helper.family == "inet";
  assert builtins.hasAttr "fail2ban/action.d/fail2ban-helper-nftables.conf" fail2banSystem.config.environment.etc;
  assert machineIdSystem.config.services."machine-id".enable;
  assert machineIdSystem.config.systemd.services.machine-id-runtime-hostname.wantedBy
  == [
    "multi-user.target"
    "sysinit-reactivation.target"
  ];
  assert builtins.attrNames repo
  == [
    "cache"
    "config"
    "dependencies"
    "extension"
    "flake"
    "fold"
    "importDirectory"
    "inputSets"
    "modules"
    "name"
    "packagesFor"
    "projectionDomains"
    "projections"
    "runtimeCloseouts"
    "serviceBindings"
    "testing"
    "update"
    "worktree"
  ];
  assert builtins.attrNames repo.flake == ["lockedSource" "outputs" "self"];
  assert builtins.removeAttrs repo ["cache" "config" "extension" "flake" "fold" "importDirectory" "inputSets" "modules" "packagesFor" "projectionDomains" "projections" "runtimeCloseouts" "serviceBindings" "testing" "update" "worktree"] == expected.repo;
  assert builtins.attrNames repo.projections == ["fold" "services" "specifications"];
  assert builtins.attrNames repoAb.repo == ["checks" "packages" "root" "tasks"];
  assert builtins.attrNames lazyRepoAb.repo == ["checks" "packages" "root" "tasks"];
  assert builtins.attrNames repoWithoutChecksAb.repo == ["packages" "root" "tasks"];
  assert toString repoAb.repo.root == toString repositoryFixtureSource;
  assert builtins.attrNames repoPackages
  == ["canonicalPackages" "localPackages" "manifest" "packageAliases" "packages" "rootApps" "stdPackages" "toolingPackages"];
  assert builtins.attrNames repoPackages.canonicalPackages == ["fixture" "fixture-dependent"];
  assert builtins.attrNames repoAb.repo.checks == ["fixture-repository"];
  assert repoAb.repo.checks.fixture-repository.name == "ab-repo-fixture-check";
  assert builtins.attrNames repoPackages.packageAliases == ["fixture-alias"];
  assert builtins.attrNames repoPackages.packages == ["fixture" "fixture-alias" "fixture-dependent"];
  assert repoPackages.packages.fixture.drvPath == repoPackages.packages.fixture-alias.drvPath;
  assert repoPackages.packages.fixture.repoVisible == false;
  assert repoPackages.packages.fixture-dependent.fixture.drvPath == repoPackages.packages.fixture.drvPath;
  assert repoPackages.rootApps.fixture.drvPath == repoPackages.packages.fixture.drvPath;
  assert builtins.attrNames repoTasks == ["apps" "fmt" "formatter" "formatterPackages" "lint" "lintPackages" "packageOps" "packages"];
  assert imported.packages.rootApps.fixture.drvPath == repoPackages.packages.fixture.drvPath;
  assert imported.packages.stdPackages.fixture-tool ? passthru.pkgOps;
  assert imported.tasks.packageOps.manifest.packages == [];
  assert imported.tasks.packageOps.runtimeInputs == [];
  assert repoTasks.formatter.drvPath == repoTasks.fmt.drvPath;
  assert builtins.attrNames repoTasks.apps == ["fmt" "lint"];
  assert builtins.attrNames repoTasks.packages == ["fmt" "lint"];
  assert builtins.map (entry: entry.name) repoTasks.packageOps.manifest.packages == ["fixture" "fixture-alias"];
  assert builtins.all (entry: entry.path == "fixture") repoTasks.packageOps.manifest.packages;
  assert builtins.all (entry: entry.apps.fmt.command == "echo fixture-fmt") repoTasks.packageOps.manifest.packages;
  assert builtins.length repoTasks.packageOps.runtimeInputs == 1;
  assert (builtins.head repoTasks.packageOps.runtimeInputs).drvPath == plainPkgs.hello.drvPath;
  assert plainPkgs.lib.hasSuffix "-pkg-ops-manifest.json" (builtins.baseNameOf repoTasks.packageOps.manifestFile);
  assert builtins.attrNames stackComponent.fabric == ["access" "contract" "incus" "mk" "projection"];
  assert builtins.attrNames stackComponent.config == ["family" "prebuiltFamily"];
  assert builtins.attrNames stackComponent.phase == ["ingressProfiles" "projection" "routeProfiles"];
  assert builtins.attrNames (stackComponent.fabric.incus {lib = pkgs.lib;}).fabricPolicyProfiles
  == ["contained" "containedPublic" "isolated" "isolatedPublic" "open" "quarantine"];
  assert builtins.attrNames stackComponent
  == [
    "accounts"
    "buildSet"
    "config"
    "dependencies"
    "deployment"
    "fabric"
    "ingress"
    "mk"
    "mkBase"
    "name"
    "phase"
    "registry"
    "secrets"
    "servicePolicy"
    "serviceStack"
    "tunnels"
    "units"
  ];
  assert builtins.removeAttrs stackComponent ["accounts" "buildSet" "config" "deployment" "fabric" "ingress" "mk" "mkBase" "phase" "registry" "secrets" "servicePolicy" "serviceStack" "tunnels" "units"] == expected.stack;
  assert stackComponent.tunnels.kinds == ["cloudflare" "rathole"];
  assert builtins.attrNames stackComponent.tunnels.podman == ["policy" "projection"];
  assert stackComponent.accounts.userHasGroup "admins" {groups = ["admins"];};
  assert stackComponent.units.sizeToBytes "1G" == 1073741824;
  assert stack.name == "fixture";
  assert stack.instances == {};
  assert stack.ingress == stackComponent.ingress.empty;
  assert packageProbe.name == "ab-package-context-nested";
  assert childProbe.name == "ab-child-context-nested";
    pkgs.runCommand "component-boundaries-test" {
      nativeBuildInputs = [pkgs.ripgrep];
    } ''
      set -euo pipefail

      for source in ${coreSource} ${runtimeSource} ${servicesSource} ${repoSource} ${stackSource} ${systemSource}; do
        bash ${./audit-component-source.sh} "$source"
      done

      if rg -n --glob '**/tests/**/*.nix' '(\.\./)+(lib|flake|hosts|config|pkgs|overlays|data)(/|$)|/(home|Users)/[^/[:space:]]+/(src|spaces)/' \
        ${ownerTestSource}; then
        exit 1
      else
        test "$?" = 1
      fi
      touch "$out"
    ''
