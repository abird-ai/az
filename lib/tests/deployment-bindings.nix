{
  ab,
  cli,
  pkgs,
}: let
  inherit (ab.stack.deployment) httpsRoute publicCname websiteOrigin;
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
          operations.publish."production/dns" = {
            identity = "dns";
            policy = "public";
          };
        };
      };
    dns =
      project "records" "authority"
      // {
        bindings.www = publicCname {
          domain = domain;
          edge = "gateway";
          provider = "gateway";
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
    import ../../ab/tests/fixtures/repository/fleet.nix {
      inherit ab deployment;
      other.platform = {
        name = "platform";
        deployment.targets = shared;
      };
    };
  config = fold studio platform;
  graph = config.deployment;
  production = config.stacks.production.deployment;
  override = fields: pkgs.lib.recursiveUpdate production {targets = fields;};
  rejects = site: shared: !(builtins.tryEval (builtins.deepSeq (fold site shared).deployment true)).success;
  denied = fields: rejects (override {website.bindings.assets = fields;}) platform;
  invalidOffer = fields: rejects production (platform // {cloudflare-platform = storage // {provides.assets = assets // fields;};});
  # Same site and edge with customer DNS. No DNS target or synthetic output.
  customerZone = {
    kind = "zone";
    provider = "customer";
    operations.verify."production/edge" = {
      identity = "reader";
      policy = "check-only";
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
  competing =
    (routes {
      name = "WWW.Example.Test";
      dns.zone = "Example.Test";
    }).dns.bindings.www;
  # Host publication is a hard dependency, not an invented Terraform output.
  domain = config.stacks.production.publicDomains.site;
  websites = (ab.forPkgs {inherit pkgs;}).services.websites;
  hosted =
    (pkgs.lib.evalModules {
      modules = [
        (websites.module {optionPath = ["websites"];})
        {
          options.assertions = pkgs.lib.mkOption {type = pkgs.lib.types.listOf pkgs.lib.types.attrs;};
          config.websites = {
            enable = true;
            logDirectory = "/var/log/docs";
            sites.manual = {
              origin = "https://www.example.test";
              root = pkgs.emptyDirectory;
            };
          };
        }
      ];
    }).config.websites;
  proxy = {
    type = "nixos";
    configuration = "proxy";
    connection.host = "proxy";
    provider = "hosts";
    provides.manual = websiteOrigin {
      domain = domain;
      origin = hosted.publishedOrigins.manual;
      grants."production/edge" = {
        identity = "edge";
        policy = "tls";
      };
    };
  };
  viaProxy = override {
    proxy = proxy;
    edge.bindings.site = httpsRoute {
      domain = domain;
      origin = "manual";
      provider = "hosts";
    };
  };
  hostGraph = (fold viaProxy platform).deployment;
  changeRoute = fields: pkgs.lib.recursiveUpdate viaProxy {targets.edge.bindings.site = fields;};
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
      };
    })
    platform).deployment
  == graph;
  assert external.deployment.inspectionOnly && external.deploymentBindings."production/edge".zone.owner == null;
  assert !(external.deployment.stacks.production.targets ? dns);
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
  assert rejects (override (routes config.stacks.production.publicDomains.primary)) platform;
  assert rejects (override {edge.provides.gateway.kind = "private-address";}) platform;
  assert rejects (override {website.provides.origin.kind = "tcp";}) platform;
  assert rejects (changeRoute {claim = "https:other.example.test/";}) platform;
  assert rejects (changeRoute {claim = null;}) platform;
  assert rejects (pkgs.lib.recursiveUpdate viaProxy {targets.proxy.provides.manual.output = "origin";}) platform;
  assert rejects (changeRoute {operation = "authorize";}) platform;
  assert rejects (changeRoute {kind = "mcp";}) platform;
  assert (fold (tools "search") platform).deploymentBindings."production/access".docs.policy == "docs-only";
  assert rejects (tools "write") platform;
  assert !(hostGraph.stacks.production.targets.edge ? inputs);
    pkgs.runCommand "deployment-bindings" {nativeBuildInputs = [cli pkgs.jq];} ''
      set -euo pipefail
      graph() { az --json fleet graph --manifest ${manifestFor graph} "$@"; }
      az --json fleet graph --manifest ${manifestFor hostGraph} --target production/edge |
        jq -e '.result | .inspection_only and [.targets[].id] == ["production/proxy","production/edge"]'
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
