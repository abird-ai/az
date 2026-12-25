{splitStaticSites}: let
  filterAttrs = predicate: attrs:
    builtins.listToAttrs (
      builtins.concatMap (
        name: let
          value = attrs.${name};
        in
          if predicate name value
          then [
            {
              inherit name value;
            }
          ]
          else []
      ) (builtins.attrNames attrs)
    );

  empty = {
    http = {
      proxies = {};
      routes = {};
      redirects = {};
      staticSites = {};
    };
    stream.proxies = {};
  };

  normalize = ingress: let
    http = ingress.http or {};
    stream = ingress.stream or {};
  in {
    http = {
      proxies = http.proxies or {};
      routes = http.routes or {};
      redirects = http.redirects or {};
      staticSites = http.staticSites or {};
    };
    stream.proxies = stream.proxies or {};
  };

  # Only normalized declarations with explicit callers imply service calls.
  clientCalls = declarations: let
    http = builtins.attrValues declarations.http.proxies ++ builtins.attrValues declarations.http.routes;
    sites = builtins.attrValues (declarations.http.staticSites or {});
    authSources = http ++ sites ++ builtins.concatMap (site: site.routes or []) sites;
    upstream = entry: {
      inherit (entry) client service;
      portName = entry.port;
      protocol = entry.protocol or "tcp";
    };
    auth = client: {
      inherit client;
      service = "oauth2-proxy";
      portName = "http";
      protocol = "tcp";
    };
  in
    map upstream (builtins.filter (entry: entry ? client) (http ++ builtins.attrValues declarations.stream.proxies))
    ++ map auth (builtins.catAttrs "edgeAuthClient" authSources);

  hasAny = hostnameSet: names:
    builtins.any (name: builtins.elem name hostnameSet) names;

  splitByServerNames = hostnameSet: ingress: let
    normalized = normalize ingress;
    isProxy = _: value: hasAny hostnameSet (value.serverNames or []);
    isRoute = _: value: builtins.elem (value.serverName or "") hostnameSet;
    isRedirect = _: value: hasAny hostnameSet (value.serverNames or []);
    sites = splitStaticSites hostnameSet normalized.http.staticSites;
  in {
    matched = {
      http = {
        proxies = filterAttrs isProxy normalized.http.proxies;
        routes = filterAttrs isRoute normalized.http.routes;
        redirects = filterAttrs isRedirect normalized.http.redirects;
        staticSites = sites.matched;
      };
      stream.proxies = {};
    };
    rest = {
      http = {
        proxies = filterAttrs (name: value: !(isProxy name value)) normalized.http.proxies;
        routes = filterAttrs (name: value: !(isRoute name value)) normalized.http.routes;
        redirects = filterAttrs (name: value: !(isRedirect name value)) normalized.http.redirects;
        staticSites = sites.rest;
      };
      stream.proxies = normalized.stream.proxies;
    };
  };

  hasHttpEntries = ingress: let
    normalized = normalize ingress;
  in
    builtins.any
    (values: builtins.attrNames values != [])
    [
      normalized.http.proxies
      normalized.http.routes
      normalized.http.redirects
      normalized.http.staticSites
    ];
in {
  inherit clientCalls empty hasHttpEntries normalize splitByServerNames;
}
