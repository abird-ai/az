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
  callUses = declarations: let
    named = prefix: entries:
      map (name: {
        path = prefix ++ [name];
        entry = entries.${name};
      }) (builtins.attrNames entries);
    http = named ["http" "proxies"] declarations.http.proxies ++ named ["http" "routes"] declarations.http.routes;
    streams = named ["stream" "proxies"] declarations.stream.proxies;
    sites = named ["http" "staticSites"] (declarations.http.staticSites or {});
    mounts = site: let
      routes = site.entry.routes or [];
    in
      builtins.genList (index: {
        path = site.path ++ ["routes" index];
        entry = builtins.elemAt routes index;
      }) (builtins.length routes);
    upstream = {
      entry,
      path,
    }: {
      path = path ++ ["client"];
      call = {
        inherit (entry) client service;
        portName = entry.port;
        protocol = entry.protocol or "tcp";
      };
    };
    auth = {
      entry,
      path,
    }: {
      path = path ++ ["edgeAuthClient"];
      call = {
        client = entry.edgeAuthClient;
        service = "oauth2-proxy";
        portName = "http";
        protocol = "tcp";
      };
    };
  in
    map upstream (builtins.filter (source: source.entry ? client) (http ++ streams))
    ++ map auth (builtins.filter (source: source.entry ? edgeAuthClient) (http ++ sites ++ builtins.concatMap mounts sites));

  clientCalls = declarations: builtins.catAttrs "call" (callUses declarations);

  explainCalls = declarations: plan: let
    key = call: builtins.toJSON [call.client call.service call.portName call.protocol];
    byCall = builtins.groupBy (use: key use.call) (callUses declarations);
  in
    map (row: row // {ingressPaths = builtins.catAttrs "path" (byCall.${key row} or []);}) plan;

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
  inherit clientCalls empty explainCalls hasHttpEntries normalize splitByServerNames;
}
