{
  ab,
  deployment,
  other ? {},
}:
ab.repo.config {
  shared = {};
  families.test = ab.stack.config.family {
    accountData = {
      rawUserdata = {};
      rawGroupData = {};
    };
    defaults = {
      org = "test";
      identitySuffix = "example.test";
      fabric.addressBases.ipv4 = "10.10";
      secrets.directory = "/fixture/secrets";
      secrets.labelRoot = "fixture/secrets";
    };
    stackDefinitions.production = {
      env = "test";
      domain = "example.test";
      publicDomains.site = {
        name = "www.example.test";
        dns.zone = "example.test";
      };
      internalDomain = "example.internal";
      activeEndpointGroup = "live";
      enableExternalConnectors = false;
      network = {
        subnetId = 1;
        priority = 1;
      };
      instances.proxy = {};
      instances.store = {};
      endpointGroups.live.weight = 1;
      tunnels = {};
      deployment = deployment;
    };
    placementScopes.production-live = {
      stack = "production";
      placement = "live";
    };
    registryFor = _: {
      roles.proxy = {
        host = "web";
        octet = 20;
      };
      roles.store = {
        host = "store";
        octet = 40;
      };
      services.proxy.backup = {};
      services.store.garage.ports.s3 = {
        port = 3900;
        allowedServices = ["backup"];
      };
      domains = {};
      limits = {};
      tunnelDomains = [];
    };
  };
  families.other = ab.stack.config.prebuiltFamily {stacks = {other.name = "other";} // other;};
}
