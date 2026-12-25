{
  ab,
  cli,
  pkgs,
}: let
  inherit (ab.stack.deployment) cloudflareState httpsGateway httpsRoute postgresGrants publicCname websiteOrigin;
  project = directory: provider: {
    type = "terraform";
    directory = "tf/${directory}";
    provider = provider;
  };
  export = name: {
    readiness = "ready";
    outputs = {
      ready = "bool";
      ${name} = "string";
    };
  };
  grant = {
    identity = "site";
    policy = "read-assets";
  };
  assets = {
    kind = "bucket";
    output = "bucket";
    native = true;
    operations.read."production/website" = grant;
  };
  storage = project "storage" "cf" // export "bucket" // {provides.assets = assets;};
  platform = {
    cloudflare-platform = storage;
    data = {
      type = "nixos";
      configuration = "data";
      connection.host = "data";
      services = ["postgres"];
    };
    gpu =
      project "gpu" "compute"
      // export "cluster_ref"
      // {
        provides.cluster = {
          kind = "cluster";
          output = "cluster_ref";
          operations.describe."production/access" = {
            identity = "access";
            policy = "metadata";
          };
        };
      };
  };
  readAssets = {
    resource = {
      scope = "platform";
      name = "assets";
      kind = "bucket";
    };
    operation = "read";
  };
  website =
    project "cloudflare-apps" "cf"
    // export "origin"
    // {
      resources = ["worker"];
      services = ["site" "static-assets"];
      inputs.bundle = {
        from = "website-artifact";
        output = "bundle";
      };
      bindings.assets = readAssets;
      after = ["platform/data"];
      provides.origin = {
        kind = "https-origin";
        output = "origin";
        operations.route."production/edge" = {
          identity = "edge";
          policy = "tls";
        };
      };
    };
  publishGrants."production/dns" = {
    identity = "dns";
    policy = "public";
  };
  routes = domain: {
    edge =
      project "edge" "gateway"
      // export "hostname"
      // {
        bindings.site = httpsRoute {
          domain = domain;
          origin = "origin";
          provider = "cf";
        };
        provides.gateway = {
          kind = "public-hostname";
          output = "hostname";
          operations.publish = publishGrants;
        };
      };
    dns =
      project "records" "authority"
      // {
        bindings.www = publicCname {
          domain = domain;
          edge = "gateway";
          provider = "gateway";
          requiredGrant = publishGrants."production/dns";
        };
      };
  };
  studio = {publicDomains}: {
    roots = ["website"];
    targets =
      routes publicDomains.site
      // {
        website = website;
        # A workload access root imports a cluster fact, not a second provisioner.
        access =
          project "access" "compute"
          // {
            bindings.cluster = {
              resource = "platform/cluster";
              kind = "cluster";
              operation = "describe";
            };
          };
        website-artifact = {
          type = "artifact";
          builder = "nix";
          package = "site";
          outputs.bundle = "path";
        };
      };
  };
  fold = deployment: shared:
    import ./fixtures/repository/fleet.nix {
      inherit ab deployment;
      other.platform = {
        name = "platform";
        deployment.targets = shared;
      };
    };
  protectedStack = entry:
    (import ./fixtures/repository/fleet.nix {
      inherit ab;
      deployment = {};
      protectedServices.manual = entry;
    }).stacks.production;
  protected = entry: (protectedStack entry).ingress.declarations.http.proxies;
  manualHosts = {
    hostNames = ["guide" "docs"];
    client = "edge";
    port = "web";
    upstreamProtocol = "https";
  };
  aliasStack = protectedStack manualHosts;
  aliases = aliasStack.ingress.declarations.http.proxies;
  aliasComposer = (nginx.ingressComposerFor aliasStack.serviceRegistry).withEdgeAuthBinding listener.binding;
  aliasProxies = builtins.mapAttrs (_: alias: aliasComposer.mkProtectedAliasProxy {inherit alias;}) aliases;
  aliasConfig = nginx.renderProxyServers aliasProxies;
  config = fold studio platform;
  graph = config.deployment;
  production = config.stacks.production.deployment;
  override = fields: pkgs.lib.recursiveUpdate production {targets = fields;};
  rejects = site: shared: !(builtins.tryEval (builtins.deepSeq (fold site shared).deployment true)).success;
  denied = fields: rejects (override {website.bindings.assets = fields;}) platform;
  invalidOffer = fields: rejects production (platform // {cloudflare-platform = storage // {provides.assets = assets // fields;};});
  # Same native Worker, route and R2 declarations, before and after annotation.
  apps = {state = "cloudflare-apps";};
  buckets = {
    state = "cloudflare-platform";
    directory = "tf/cloudflare-platform";
  };
  appState = cloudflareState {
    module = "cloudflare_apps";
    workers.site = {
      routes = [{key = "www";}];
      custom_domains = [{key = "apex";}];
    };
  };
  platformState = cloudflareState {
    module = "cloudflare_platform";
    r2_buckets.assets = {};
  };
  workerAddresses = [
    ''module.cloudflare_apps.cloudflare_worker.worker["site"]''
    ''module.cloudflare_apps.cloudflare_worker_version.version["site"]''
    ''module.cloudflare_apps.cloudflare_workers_deployment.deployment["site"]''
    ''module.cloudflare_apps.cloudflare_workers_route.route["site/route/www"]''
    ''module.cloudflare_apps.cloudflare_workers_custom_domain.domain["site/domain/apex"]''
  ];
  bucketAddress = ''module.cloudflare_platform.cloudflare_r2_bucket.bucket["assets"]'';
  annotated = override {
    website = apps // {stateAddresses.worker = appState.workers.site;};
  };
  shared =
    platform
    // {
      cloudflare-platform = storage // buckets // {stateAddresses.assets = platformState.r2_buckets.assets;};
    };
  compared = fold annotated shared;
  legacy = fold (override {website = apps;}) (platform // {cloudflare-platform = storage // buckets;});
  # Address-only annotations must not disappear into an executable v1 graph.
  addressOnly = fold {
    targets.site =
      project "cloudflare-apps" "cf"
      // apps
      // {
        resources = ["worker"];
        stateAddresses.worker = workerAddresses;
      };
  } {};
  # Same site and edge with customer DNS. No DNS target or synthetic output.
  customerZone = {
    kind = "zone";
    provider = "customer";
    operations.verify."production/edge" = {
      identity = "reader";
      policy = "check-only";
    };
    operations.list."production/edge" = {
      identity = "reader";
      policy = "list-records";
    };
  };
  customerEdge =
    builtins.removeAttrs production.targets.edge ["provides"]
    // {
      bindings =
        production.targets.edge.bindings
        // {
          zone = {
            resource = "zone";
            kind = "zone";
            operation = "verify";
            provider = "customer";
          };
        };
    };
  external = fold (production
    // {
      external.zone = customerZone;
      targets = builtins.removeAttrs production.targets ["dns"] // {edge = customerEdge;};
    })
  platform;
  alternate =
    fold (override {
      edge.provider = "alternate";
      dns.bindings.www.provider = "alternate";
    })
    platform;
  # A parent and delegated zone cannot both publish the same public alias.
  alias = zone: name:
    (routes {
      inherit name;
      dns.zone = zone;
    }).dns.bindings.www;
  competing = alias "Example.Test" "WWW.Example.Test";
  delegated = name:
    override {
      dns.bindings = {
        parent = alias "example.test" "docs.team.example.test";
        child = alias "team.example.test" name;
      };
    };
  delegatedDns = fold (delegated "blog.team.example.test") platform;
  splitGateway =
    fold (override {
      fallback =
        project "fallback" "gateway"
        // export "hostname"
        // {
          provides.backup = production.targets.edge.provides.gateway;
        };
      dns.bindings.www.resource = "backup";
    })
    platform;
  # A machine provider owns the address, not the NixOS configuration or SSH policy.
  machine = provider:
    project "machine" provider
    // export "address"
    // {
      provides.worker = {
        kind = "host-address";
        output = "address";
        operations.resolve."production/worker" = {
          identity = "deployer";
          policy = "read-endpoint";
        };
      };
    };
  worker = provider: {
    type = "nixos";
    configuration = "worker";
    provider = "hosts";
    connection = {
      user = "deployer";
      port = 2222;
    };
    bindings."connection.host" = {
      resource = "platform/worker";
      kind = "host-address";
      operation = "resolve";
      provider = provider;
    };
  };
  machines = platform // {machine = machine "compute";};
  onMachine = provider: fold (override {worker = worker provider;}) (platform // {machine = machine provider;});
  resolved = onMachine "compute";
  workerTarget = resolved.deployment.stacks.production.targets.worker;
  rejectsWorker = fields: rejects (override {worker = pkgs.lib.recursiveUpdate (worker "compute") fields;}) machines;
  # Host publication is a hard dependency, not an invented Terraform output.
  domain = config.stacks.production.publicDomains.site;
  inherit ((ab.forPkgs {inherit pkgs;}).services) nginx websites postgres;
  hosted =
    (pkgs.lib.evalModules {
      modules = [
        (websites.module {optionPath = ["websites"];})
        {
          options.assertions = pkgs.lib.mkOption {type = pkgs.lib.types.listOf pkgs.lib.types.attrs;};
          config.websites = {
            enable = true;
            logDirectory = "/var/log/docs";
            providers.identity.staff.upstream = "127.0.0.1:4180";
            policies.staff.identity = "staff";
            providers.backends.search.upstreams = ["127.0.0.1:8080"];
            sites.manual = {
              access.policy = "staff";
              routes."/search".backend = "search";
              routes."/lookup".backend = "search";
              origin = "https://www.example.test";
              root = pkgs.emptyDirectory;
            };
          };
        }
      ];
    }).config.websites;
  inherit (hosted.publishedSites) manual;
  publishManual = origin:
    websiteOrigin {
      inherit domain origin;
      grants."production/edge" = {
        identity = "edge";
        policy = "tls";
      };
    };
  proxy = {
    type = "nixos";
    configuration = "proxy";
    connection.host = "proxy";
    provider = "hosts";
    provides.manual = publishManual manual.origin;
  };
  gateway = {
    inherit domain;
    origin = "manual";
    provider = "hosts";
    requiredGrant = {
      identity = "edge";
      policy = "tls";
    };
    grants = publishGrants;
  };
  terraformGateway = httpsGateway (gateway // {output = "hostname";});
  viaProxy = override {
    proxy = proxy;
    edge.bindings.site = terraformGateway.route;
    edge.provides.gateway = terraformGateway.hostname;
  };
  # Move only the gateway. The proxy, grants and DNS consumer stay unchanged.
  hostGateway = httpsGateway gateway;
  viaHost =
    viaProxy
    // {
      targets =
        viaProxy.targets
        // {
          edge = {
            type = "nixos";
            configuration = "edge";
            connection.host = "edge";
            provider = "gateway";
            bindings.site = hostGateway.route;
            provides.gateway = hostGateway.hostname;
          };
        };
    };
  urlOnly = fold viaHost platform;
  publicManual = pkgs.lib.recursiveUpdate manual {
    policy = null;
    routes."/lookup".policy = null;
  };
  publicRoot = (httpsGateway (gateway // {requirePublicRoot = true;})).route;
  publicSite = pkgs.lib.recursiveUpdate viaHost {
    targets.proxy.provides.manual = publishManual publicManual;
    targets.edge.bindings.site =
      publicRoot
      // {
        requiredRoutes."/lookup" = {
          match = "exact";
          policy = null;
        };
      };
  };
  published = (fold publicSite platform).deploymentBindings."production/edge".site;
  hostChain = urlOnly.deployment;
  chain = hostChain.stacks.production.targets;
  staffRoute = staffGateway false;
  privateRoute = staffGateway true manual;
  staffGateway = requireEndpoint: origin:
    pkgs.lib.recursiveUpdate viaHost {
      targets = {
        proxy.provides.manual = publishManual origin;
        edge.bindings.site =
          (httpsGateway (gateway
            // {
              inherit requireEndpoint;
              requiredPolicy = "staff";
              requiredRoutes."/search" = {
                match = "exact";
                policy = "staff";
              };
            })).route;
      };
    };
  manualEndpoint = serviceRegistry: client:
    serviceRegistry.clientEndpointForService {
      inherit client;
      service = "manual";
      portName = "https";
    };
  viaListener = client: {serviceRegistry}:
    pkgs.lib.recursiveUpdate privateRoute {
      targets.proxy.provides.manual.operations.route."production/edge".endpoint = manualEndpoint serviceRegistry client;
    };
  # The same hosts and listener, without a public route or DNS grant.
  privateSite = grants: {
    targets = {
      proxy =
        proxy
        // {
          provides.manual = {
            kind = "service-endpoint";
            operations.connect = grants;
          };
        };
      edge = {
        inherit (viaHost.targets.edge) type configuration connection provider;
        bindings.manual = {
          resource = "manual";
          provider = "hosts";
          kind = "service-endpoint";
          operation = "connect";
        };
      };
    };
  };
  connect = {
    identity = "edge";
    policy = "private";
    endpoint = manualEndpoint config.stacks.production.serviceRegistry "edge";
  };
  private = fold (privateSite {"production/edge" = connect;}) {};
  privateAt = host: privateSite {"production/edge" = pkgs.lib.recursiveUpdate connect {endpoint.host = host;};};
  privateV6 = fold (privateAt "fd42::20") {};
  ownerBackend =
    hosted.providers.backends.search
    // {
      inherit (manual) origin;
      requiredPolicy = manual.policy;
    };
  boundBackend = binding:
    websites.backendForBinding {
      inherit binding;
      backend = ownerBackend;
    };
  composer = nginx.ingressComposerFor config.stacks.production.serviceRegistry;
  listener = {
    serviceName = "manual";
    portName = "web";
    binding = privateV6.deploymentBindings."production/edge".manual;
  };
  boundProxy = overrides:
    composer.mkHttpsServiceProxy (listener
      // {
        hostGroup = "site";
        hostName = domain.name;
        serverNames = [domain.name];
      }
      // overrides);
  boundAuth = composer.withEdgeAuthBinding listener.binding;
  callback = {
    inherit (listener) serviceName portName;
    hostGroup = "site";
    serverName = domain.name;
    path = "/oauth2";
  };
  protectedRoute = boundAuth.mkEdgeProtectedRoute (callback
    // {
      path = "/";
      binding = private.deploymentBindings."production/edge".manual;
    });
  logout = composer.mkLogoutChainRoutes {
    finalUrl = manual.origin;
    hops = [
      (listener
        // {
          name = "manual";
          hostGroup = "site";
          upstreamPath = "/sign-out";
        })
    ];
  };
  boundApi = binding:
    (ab.services.ai.projection.mkServiceApis {
      services.gpu = {
        inherit binding;
        scheme = "https";
        modelIds = ["chat"];
      };
    }).gpu;
  routed = fold (viaListener "edge") platform;
  gatewayArgs = {
    route = routed.deploymentBindings."production/edge".site;
    client = "edge";
    serviceName = "manual";
  };
  gatewayProxy = overrides: composer.mkHttpsGatewayProxy (gatewayArgs // overrides);
  routedProxy = gatewayProxy {};
  protectedGateway = boundAuth.mkEdgeProtectedHttpsGateway gatewayArgs;
  gatewayConfig = nginx.renderProxyServers {manual = protectedGateway.proxy;};
  hostGraph = (fold viaProxy platform).deployment;
  changeRoute = fields: pkgs.lib.recursiveUpdate viaProxy {targets.edge.bindings.site = fields;};
  storeHost = {
    type = "nixos";
    configuration = "store";
    connection.host = "store";
  };
  # The backup consumer needs the registry's authorized endpoint and the
  # bucket grant. Neither changes the host connection or exports credentials.
  archiveDestination = {
    bucket = "controller-backups";
    region = "garage";
  };
  backup = granted: {serviceRegistry}:
    override {
      store = {
        inherit (storeHost) type configuration connection;
        provider = "garage";
        provides.archive = {
          kind = "bucket";
          s3 = archiveDestination;
          operations.backup."production/proxy" = {
            identity = "backup-client";
            policy = "verified-snapshots";
            endpoint = serviceRegistry.clientEndpointForService {
              client = "backup";
              service = "garage";
              portName = "s3";
            };
            scheme = "http";
            prefix = "controller-prod";
            verbs = granted;
          };
        };
      };
      proxy =
        proxy
        // {
          bindings.archive = {
            verbs = ["list" "get" "put" "delete"];
            resource = "archive";
            kind = "bucket";
            provider = "garage";
            operation = "backup";
          };
        };
    };
  archived = fold (backup ["list" "get" "put" "delete"]) platform;
  archive = archived.deploymentBindings."production/proxy".archive.s3;
  archivedV6 =
    fold (pkgs.lib.recursiveUpdate archived.stacks.production.deployment {
      targets.store.provides.archive.operations.backup."production/proxy" = {
        endpoint.host = "fd42::40";
        scheme = "https";
      };
    })
    platform;
  backupWith = fields: pkgs.lib.recursiveUpdate archived.stacks.production.deployment {targets.proxy.bindings.archive = fields;};
  scopedBackup =
    fold (backupWith {
      requiredS3 = archiveDestination;
      prefix = "controller-prod/reports";
      scheme = "http";
    })
    platform;
  splitBackup =
    fold (pkgs.lib.recursiveUpdate (backupWith {verbs = ["list" "get"];}) {
      targets.proxy.bindings.reports =
        scopedBackup.stacks.production.deployment.targets.proxy.bindings.archive
        // {verbs = ["put"];};
    })
    platform;
  # Manual and backup share an address; edge has SQL but not listener admission.
  reporting = {
    registry = config.stacks.production.serviceRegistry;
    declarations = [
      {
        databases.reporting = {
          owner = "report_owner";
          connections.reader.from.services = ["manual" "edge"];
          connections.archiver.from.services = ["backup"];
        };
      }
    ];
  };
  sql = {
    service = "postgres";
    portName = "sql";
  };
  allocation = postgres.allocate (reporting // {listener = sql;});
  emptyAllocation = postgres.allocate (reporting
    // {
      listener = sql;
      declarations = [];
    });
  reader = client: {
    inherit client;
    database = "reporting";
    role = "reader";
  };
  withReports = grants:
    override {
      store = {
        inherit (storeHost) type configuration connection;
        provider = "data";
        provides.reporting = {
          kind = "postgres";
          operations.connect = grants;
        };
      };
      proxy =
        proxy
        // {
          bindings.reports = {
            kind = "postgres";
            resource = "reporting";
            provider = "data";
            operation = "connect";
          };
        };
    };
  reportGrants = overrides:
    postgresGrants {
      inherit allocation;
      database = "reporting";
      grants."production/proxy" = {
        client = "manual";
        role = "reader";
        identity = "portal";
        policy = "reports";
      };
      grants."platform/data" =
        {
          client = "backup";
          role = "archiver";
          identity = "exporter";
          policy = "archive";
        }
        // overrides;
    };
  reportGrant = reportGrants {};
  reports = fold (withReports reportGrant) platform;
  reportsFor = database: role:
    pkgs.lib.recursiveUpdate (withReports reportGrant) {
      targets.proxy.bindings.reports.requiredPostgres = {inherit database role;};
    };
  app = reports.deployment.stacks.production.targets.proxy;
  # A tool registration grants only the operation explicitly selected.
  tools = operation:
    (override {
      access.bindings.docs = {
        resource = "documentation";
        provider = "broker";
        kind = "mcp";
        operation = operation;
      };
    })
    // {
      external.documentation = {
        kind = "mcp";
        provider = "broker";
        operations.search."production/access" = {
          identity = "assistant";
          policy = "docs-only";
        };
      };
    };
  manifestFor = graph:
    pkgs.writeText "deployment.json" (builtins.toJSON {
      version = graph.schemaVersion;
      inherit (graph) inspectionOnly stacks;
    });
in
  assert !(config.scopeStacks.production-live ? deployment);
  assert builtins.attrNames graph.stacks == ["platform" "production"];
  assert graph.inspectionOnly && config.deploymentBindings."production/website".assets.policy == "read-assets";
  assert (fold (override {
      website.bindings.assets = {
        resource = "platform/assets";
        kind = "bucket";
        requiredGrant = grant;
      };
    })
    platform).deployment
  == graph;
  assert compared.deployment.inspectionOnly && compared.deployment == legacy.deployment;
  assert addressOnly.deployment.inspectionOnly;
  assert !(addressOnly.deployment.stacks.production.targets.site ? stateAddresses);
  assert compared.deployment.stacks.production.targets.website.inputs
  == {
    bundle = website.inputs.bundle;
    assets = {
      from = "platform/cloudflare-platform";
      output = "bucket";
      type = "string";
    };
  };
  assert compared.deploymentBindings == config.deploymentBindings;
  assert compared.deploymentResourceConsumers."platform/assets" == {"production/website".assets = "read";};
  assert compared.deploymentStateOwners
  == {
    "platform/assets" = {
      owner = "platform/cloudflare-platform";
      provider = "cf";
      state = "cloudflare-platform";
      addresses = [bucketAddress];
    };
    "production/worker" = {
      owner = "production/website";
      provider = "cf";
      state = "cloudflare-apps";
      addresses = workerAddresses;
    };
  };
  assert compared.deploymentStateResources.${buckets.state} == {${bucketAddress} = "platform/assets";};
  assert builtins.all (address: compared.deploymentStateResources.${apps.state}.${address} == "production/worker") workerAddresses;
  assert rejects (override {website.stateAddresses.worker = workerAddresses;}) platform;
  assert rejects (override {website = apps // {stateAddresses.other = workerAddresses;};}) platform;
  assert rejects (override {website.state = "cloudflare-platform";}) shared;
  assert rejects (pkgs.lib.recursiveUpdate annotated {targets.website.stateAddresses.origin = [(builtins.head workerAddresses)];}) shared;
  assert external.deployment.inspectionOnly && external.deploymentBindings."production/edge".zone.owner == null;
  assert external.deploymentResourceConsumers."production/zone" == {"production/edge".zone = "verify";};
  assert external.deploymentUnusedGrants == {"production/zone".list = ["production/edge"];};
  assert !(external.deployment.stacks.production.targets ? dns);
  assert external.deploymentUnpairedRoutes."www.example.test"
  == {
    status = "https-only";
    gateway = external.deploymentClaimOwners."https:www.example.test/";
  };
  assert external.deployment.stacks.production.targets.website == graph.stacks.production.targets.website;
  assert !(external.deployment.stacks.production.targets.edge.inputs ? zone);
  assert alternate.deployment.stacks.production.targets.website == graph.stacks.production.targets.website;
  assert alternate.deploymentBindings."production/dns".www.provider == "alternate";
  assert rejects (production // {external.worker = customerZone;}) platform;
  assert rejects (override {website.inputs.assets = website.inputs.bundle;}) platform;
  assert invalidOffer {operations.read = {};};
  assert denied {
    resource = "assets";
    kind = "bucket";
  };
  assert rejects (override {edge.bindings.site.resource = "production-live/origin";}) platform;
  assert denied {operation = "write";} && denied {provider = "another-account";};
  assert denied {requiredGrant = grant // {identity = "other";};};
  assert denied {requiredGrant = grant // {policy = "write-assets";};};
  assert rejects (override {
    website = {
      provider = "elsewhere";
      bindings.assets.provider = "cf";
    };
  })
  platform;
  assert invalidOffer {operations.read."production/website" = {identity = "site";};};
  assert invalidOffer {operations.read."production/website" = {policy = "read-assets";};};
  assert rejects production (platform // {cloudflare-platform = builtins.removeAttrs storage ["readiness"];});
  assert rejects production (platform // {gpu = platform.gpu // {resources = ["assets"];};});
  assert rejects (override {dns.bindings.competing = competing;}) platform;
  assert rejects (delegated "DOCS.team.example.test") platform;
  assert delegatedDns.deploymentBindings."production/dns".child.claim
  == "dns:public:team.example.test:blog.team.example.test:CNAME";
  assert delegatedDns.deploymentClaimOwners."dns:public:team.example.test:blog.team.example.test:CNAME"
  == {
    consumer = "production/dns";
    binding = "child";
  };
  assert builtins.attrNames delegatedDns.deploymentResourceConsumers."production/gateway"."production/dns" == ["child" "parent" "www"];
  assert builtins.attrNames delegatedDns.deploymentPublicRoutes == ["www.example.test"];
  assert delegatedDns.deploymentPublicRoutes."www.example.test".origin.owner == "production/website";
  assert builtins.attrNames delegatedDns.deploymentUnpairedRoutes == ["blog.team.example.test" "docs.team.example.test"];
  assert delegatedDns.deploymentUnpairedRoutes."blog.team.example.test".status == "dns-only";
  assert splitGateway.deploymentPublicRoutes == {};
  assert splitGateway.deploymentUnpairedRoutes."www.example.test"
  == {
    status = "gateway-mismatch";
    dnsTarget = "production/fallback";
    inherit (delegatedDns.deploymentPublicRoutes."www.example.test") dns gateway;
  };
  assert rejects (override (routes config.stacks.production.publicDomains.primary)) platform;
  assert rejects (override {edge.provides.gateway.kind = "private-address";}) platform;
  assert rejects (override {website.provides.origin.kind = "tcp";}) platform;
  assert rejects (changeRoute {claim = "https:other.example.test/";}) platform;
  assert rejects (pkgs.lib.recursiveUpdate viaProxy {targets.dns.bindings.www = alias "example.test" "other.example.test";}) platform;
  assert rejects (changeRoute {claim = null;}) platform;
  assert rejects (pkgs.lib.recursiveUpdate viaProxy {targets.proxy.provides.manual.output = "origin";}) platform;
  assert rejects (changeRoute {operation = "authorize";}) platform;
  assert rejects (changeRoute {kind = "mcp";}) platform;
  assert (fold (tools "search") platform).deploymentBindings."production/access".docs.policy == "docs-only";
  assert rejects (tools "write") platform;
  assert workerTarget.connection
  == {
    user = "deployer";
    port = 2222;
    host = {
      from = "platform/machine";
      output = "address";
      type = "string";
    };
  };
  assert workerTarget == (onMachine "alternate").deployment.stacks.production.targets.worker;
  assert resolved.deploymentBindings."production/worker"."connection.host".provider == "compute";
  assert (onMachine "alternate").deploymentBindings."production/worker"."connection.host".provider == "alternate";
  assert resolved.deployment.stacks.platform.targets.data == platform.data;
  assert rejectsWorker {connection.host = "literal";};
  assert rejectsWorker {inputs.bundle = website.inputs.bundle;};
  assert rejectsWorker {bindings."connection.host".provider = "alternate";};
  assert rejectsWorker {bindings.address = (worker "compute").bindings."connection.host";};
  assert rejects (override {other = worker "compute";}) machines;
  assert rejects (override {worker = pkgs.lib.recursiveUpdate (worker "compute") {bindings."connection.host".kind = "bucket";};})
  (pkgs.lib.recursiveUpdate machines {machine.provides.worker.kind = "bucket";});
  assert !(hostGraph.stacks.production.targets.edge ? inputs);
  assert hostChain.inspectionOnly && chain.edge.connection == viaHost.targets.edge.connection;
  assert chain.edge.requires == ["production/proxy"] && !(chain.edge ? inputs);
  assert chain.dns.requires == ["production/edge"] && !(chain.dns ? inputs);
  assert rejects (pkgs.lib.recursiveUpdate viaHost {targets.proxy.provides.manual.requiredClaim = null;}) platform;
  assert (protected ["guide"]).guide.port == "http";
  assert aliases.guide.client == "edge" && aliases.docs.port == "web";
  assert aliases.guide.policy.auth == "edge" && aliases.docs.upstream.host == "domain";
  assert aliases.guide.upstream.protocol == "https" && aliases.docs.upstream.tlsName == "domain";
  assert aliasProxies.docs.upstreams == ["10.10.1.20:8081"] && aliasProxies.docs.authRequest.upstream == "[fd42::20]:8443";
  assert builtins.all (directive: pkgs.lib.hasInfix directive aliasConfig) [
    "proxy_set_header Host guide.example.test;"
    "proxy_ssl_name docs.example.test;"
    "proxy_ssl_verify on;"
    "auth_request /oauth2/auth;"
  ];
  assert !(builtins.tryEval (aliasComposer.mkProtectedAliasProxy {alias = aliases.docs // {policy.auth = null;};})).success;
  assert !(builtins.tryEval (protected (manualHosts // {upstreamProtocol = "tcp";}))).success;
  assert !(builtins.tryEval (protected (manualHosts // {client = "backup";})).guide).success;
  assert !(builtins.tryEval (protected (manualHosts // {policy.auth = null;}))).success;
  assert routed.deployment == hostChain;
  assert routed.deploymentClaimOwners."https:www.example.test/"
  == {
    consumer = "production/edge";
    binding = "site";
  };
  assert routed.deploymentPublicRoutes."www.example.test"
  == {
    dns = {
      consumer = "production/dns";
      binding = "www";
    };
    gateway = routed.deploymentClaimOwners."https:www.example.test/";
    origin = {
      owner = "production/proxy";
      resource = "production/manual";
    };
  };
  assert !(urlOnly.deploymentBindings."production/edge".site ? siteRoutes);
  assert routed.deploymentBindings."production/edge".site.siteRoutes == manual.routes;
  assert routed.deploymentBindings."production/edge".site.sitePolicy == "staff";
  assert routed.deploymentBindings."production/edge".site.policy == "tls";
  assert rejects (pkgs.lib.recursiveUpdate (staffRoute manual) {targets.proxy.provides.manual.operations.route."production/edge".policy = "staff";}) platform;
  assert rejects (pkgs.lib.recursiveUpdate viaHost {targets.edge.provides.gateway.operations.publish."production/dns".policy = "tls";}) platform;
  assert published.sitePolicy == null && published.siteRoutes == publicManual.routes;
  assert rejects (changeRoute publicRoot) platform;
  assert rejects (pkgs.lib.recursiveUpdate (staffRoute manual) {targets.edge.bindings.site = publicRoot;}) platform;
  assert rejects (pkgs.lib.recursiveUpdate publicSite {targets.proxy.provides.manual.siteRoutes."/lookup".policy = "staff";}) platform;
  assert rejects (staffRoute publicManual) platform;
  assert rejects (staffRoute (pkgs.lib.recursiveUpdate manual {routes."/lookup".policy = null;})) platform;
  assert rejects (staffRoute (pkgs.lib.recursiveUpdate manual {routes."/lookup".policy = "visitors";})) platform;
  assert rejects (staffRoute (manual // {routes = {};})) platform;
  assert rejects (staffRoute (pkgs.lib.recursiveUpdate manual {routes."/search".policy = null;})) platform;
  assert rejects (staffRoute (pkgs.lib.recursiveUpdate manual {routes."/search".match = "prefix";})) platform;
  assert rejects (changeRoute {requiredPolicy = "tls";}) platform;
  assert routed.deploymentBindings."production/edge".site.endpoint
  == {
    host = "10.10.1.20";
    port = 8443;
  };
  assert routedProxy.serverNames == [domain.name] && routedProxy.upstreams == ["10.10.1.20:8443"];
  assert routedProxy.upstreamProtocol == "https" && routedProxy.upstreamHost == domain.name && routedProxy.upstreamTlsName == domain.name;
  assert protectedGateway.callback == "${manual.origin}/oauth2/callback";
  assert builtins.all (directive: pkgs.lib.hasInfix directive gatewayConfig) [
    "auth_request /oauth2/auth;"
    "location ^~ /oauth2/ {"
    "proxy_pass http://[fd42::20]:8443;"
    "proxy_ssl_verify on;"
  ];
  assert builtins.all (args: !(builtins.tryEval (gatewayProxy args).serverNames).success) [
    {client = "backup";}
    {portName = "web";}
    {route = urlOnly.deploymentBindings."production/edge".site;}
    {route = listener.binding;}
  ];
  assert rejects privateRoute platform;
  assert rejects (viaListener "backup") platform;
  assert private.deployment.inspectionOnly;
  assert private.deployment.stacks.production.targets.edge == builtins.removeAttrs chain.edge ["resources"];
  assert private.deploymentBindings."production/edge".manual.endpoint == connect.endpoint;
  assert privateV6.deployment == private.deployment;
  assert privateV6.deploymentBindings."production/edge".manual.endpoint == connect.endpoint // {host = "fd42::20";};
  assert boundBackend privateV6.deploymentBindings."production/edge".manual == ownerBackend // {upstreams = ["[fd42::20]:8443"];};
  assert !(builtins.tryEval (boundBackend routed.deploymentBindings."production/edge".site)).success;
  assert (boundProxy {}).upstreams == ["[fd42::20]:8443"] && (boundProxy {}).port == 8081;
  assert (boundProxy {}).upstreamTlsName == domain.name;
  assert (composer.mkTcpServiceProxy listener).upstreams == (boundProxy {}).upstreams;
  assert protectedRoute.upstreams == ["10.10.1.20:8443"] && protectedRoute.authRequest.upstream == "[fd42::20]:8443";
  assert (boundAuth.mkOauth2ProxyRoute callback).upstreams == [protectedRoute.authRequest.upstream];
  assert !(builtins.tryEval (composer.withEdgeAuthBinding routed.deploymentBindings."production/edge".site)).success;
  assert !(builtins.tryEval (boundAuth.withEdgeAuthClient "edge")).success;
  assert !(builtins.tryEval (boundAuth.mkOauth2ProxyRoute (callback // {extra.upstreams = ["other:4180"];}))).success;
  assert logout.manual.upstreams == (boundProxy {}).upstreams && (builtins.head logout.manual.proxyRedirects).to == manual.origin;
  assert boundApi listener.binding
  == {
    port = 8443;
    baseUrl = "https://[fd42::20]:8443";
    openAiBaseUrl = "https://[fd42::20]:8443/v1";
    modelIds = ["chat"];
  };
  assert !(builtins.tryEval (boundApi routed.deploymentBindings."production/edge".site).modelIds).success;
  assert builtins.all (args: !(builtins.tryEval (boundProxy args)).success) [
    {client = "edge";}
    {upstreamPortName = "https";}
    {timeout.upstreams = ["other:8443"];}
    {binding = routed.deploymentBindings."production/edge".site;}
  ];
  assert builtins.all (host: rejects (privateAt host) {}) ["fd42::1::20" "[fd42::20]:8443" "fd42::/64"];
  assert rejects (privateSite {}) {};
  assert rejects (privateSite {"production/edge" = builtins.removeAttrs connect ["endpoint"];}) {};
  assert "s3:${archive.endpointUrl}/${archive.bucket}/${archive.prefix}"
  == "s3:http://10.10.1.40:3900/controller-backups/controller-prod";
  assert archivedV6.deployment == archived.deployment;
  assert archivedV6.deploymentBindings."production/proxy".archive.s3.endpointUrl == "https://[fd42::40]:3900";
  assert archived.deployment.stacks.production.targets.proxy.connection == proxy.connection;
  assert rejects (backup ["list" "get" "put"]) platform;
  assert archived.deploymentUnusedS3Verbs == {};
  assert splitBackup.deploymentUnusedS3Verbs == {"production/archive".backup."production/proxy" = ["delete"];};
  assert scopedBackup.deployment == archived.deployment;
  assert scopedBackup.deploymentBindings."production/proxy".archive.s3 == archive // {prefix = "controller-prod/reports";};
  assert rejects (backupWith {requiredS3 = archiveDestination // {bucket = "other";};}) platform;
  assert rejects (backupWith {requiredS3 = archiveDestination // {region = "other";};}) platform;
  assert denied {requiredS3 = null;};
  assert rejects (backupWith {scheme = "https";}) platform;
  assert builtins.all (prefix: rejects (backupWith {inherit prefix;}) platform) ["" "controller-prod-old" "controller-prod/../other"];
  assert denied {prefix = "reports";};
  assert denied {scheme = "https";};
  assert reports.deployment.inspectionOnly && app.requires == ["production/store"];
  assert !(reports.deploymentResourceConsumers ? "production/manual");
  assert reports.deploymentUnusedGrants
  == {
    "production/manual".route = ["production/edge"];
    "production/reporting".connect = ["platform/data"];
  };
  assert app.connection == proxy.connection && !(app ? inputs);
  assert reports.deploymentBindings."production/proxy".reports.postgres
  == {
    host = "10.10.1.40";
    port = 5432;
    database = "reporting";
    role = "reader";
  };
  assert (fold (reportsFor "reporting" "reader") platform).deployment == reports.deployment;
  assert rejects (reportsFor "reporting" "writer") platform;
  assert rejects (reportsFor "other" "reader") platform;
  assert rejects (withReports {}) platform;
  assert rejects (withReports (pkgs.lib.recursiveUpdate reportGrant {"production/proxy".postgres.url = "unexpected";})) platform;
  assert allocation.listenerAccess
  == {
    manual = {
      listenerAllowed = true;
      databases.reporting = ["reader"];
    };
    backup = {
      listenerAllowed = true;
      databases.reporting = ["archiver"];
    };
    edge = {
      listenerAllowed = false;
      databases.reporting = ["reader"];
    };
  };
  assert allocation.clientCalls
  == map (client:
    sql
    // {
      inherit client;
      protocol = "tcp";
    }) ["backup" "manual"];
  assert emptyAllocation.listenerAccess.manual.databases == {};
  assert emptyAllocation.clientCalls == [];
  assert (postgres.allocate reporting).clientForService (reader "manual" // sql) == reportGrant."production/proxy".postgres;
  assert reportGrant."platform/data".postgres.role == "archiver";
  assert rejects (withReports (reportGrants {role = "reader";})) platform;
  assert rejects (withReports (reportGrants {
    client = "edge";
    role = "reader";
  }))
  platform;
  assert rejects (withReports (reportGrants {portName = "sql";})) platform;
  # Edge is admitted to manual.web, but that is not this allocation's listener.
  assert !(builtins.tryEval (allocation.clientForService (reader "edge"
    // {
      service = "manual";
      portName = "web";
    }))).success;
    pkgs.runCommand "deployment-bindings" {nativeBuildInputs = [cli pkgs.jq];} ''
      set -euo pipefail
      graph() { az --json fleet graph --manifest ${manifestFor graph} "$@"; }
      az --json fleet graph --manifest ${manifestFor archived.deployment} --target production/proxy |
        jq -e '.result | .inspection_only and [.targets[].id] == ["production/store","production/proxy"]'
      az --json fleet graph --manifest ${manifestFor hostGraph} --target production/edge |
        jq -e '.result | .inspection_only and [.targets[].id] == ["production/proxy","production/edge"]'
      az --json fleet graph --manifest ${manifestFor resolved.deployment} --target production/worker |
        jq -e '.result | .inspection_only and [.targets[].id] == ["platform/machine","production/worker"] and
          .targets[0].selection == "check_only" and .targets[1].inputs["connection.host"].output == "address"'
      graph --service production/site >site
      graph --service production/static-assets | cmp site -
      graph --resource production/worker | cmp site -
      jq -e '.result | .inspection_only and .roots == ["production/website"] and
        [.targets[].id] == ["platform/cloudflare-platform", "production/website-artifact", "production/website"] and
        .targets[0].selection == "check_only" and .targets[2].inputs.assets.output == "bucket"' site
      graph --target production/website --target production/dns | jq -e '.result.targets | map(.id) ==
        ["platform/cloudflare-platform", "production/website-artifact", "production/website", "production/edge", "production/dns"]'
      graph --target production/access | jq -e '.result.targets |
        map(.id) == ["platform/gpu","production/access"] and .[0].selection == "check_only" and
        .[1].inputs.cluster.output == "cluster_ref"'
      graph --service platform/postgres | jq -e '.result.targets | map(.id) == ["platform/data"] and .[0].operation == "activate"'
      if graph --service site || graph --target production/website --allow apply:production/website; then exit 1; fi
      touch "$out"
    ''
