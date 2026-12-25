rec {
  validDuration = duration: builtins.isString duration && builtins.match "[0-9]+(ms|[smhdw])?" duration != null;

  mkTimeout = value:
    if builtins.isAttrs value
    then {
      proxyReadTimeout = value.read;
      proxySendTimeout = value.send;
    }
    else {
      proxyReadTimeout = value;
      proxySendTimeout = value;
    };

  mkIngressComposer = options @ {
    lib,
    rateLimitProfiles,
    serviceRegistry,
    edgeAuthClient ? null,
    edgeAuthBinding ? null,
    oauth2ProxyListenPort ? serviceRegistry.portFor "oauth2-proxy" "http",
  }: let
    registry = serviceRegistry;
    optional = cond: attrs:
      if cond
      then attrs
      else {};
    without = builtins.removeAttrs;
    withExtra = args: extra:
      (without args ["extra"]) // {extra = extra // (args.extra or {});};
    urlEncode = lib.strings.escapeURL;
    logoutPath = "/.abird/logout";
    edgeAuthCachePolicyResponseHeaders = {
      default = [];
      no-cache = [
        {
          name = "Cache-Control";
          value = ''"no-cache, private, max-age=0, must-revalidate"'';
        }
      ];
      no-store = [
        {
          name = "Cache-Control";
          value = ''"no-store, private, max-age=0"'';
        }
      ];
    };
    edgeAuthCachePolicyHeaders = policy:
      if builtins.hasAttr policy edgeAuthCachePolicyResponseHeaders
      then edgeAuthCachePolicyResponseHeaders.${policy}
      else throw "Unsupported edge auth cache policy: ${policy}";
    withEdgeAuthCachePolicy = args: let
      extra = args.extra or {};
      cachePolicy = args.edgeAuthCachePolicy or "default";
      cachePolicyHeaders = edgeAuthCachePolicyHeaders cachePolicy;
    in
      (without args ["edgeAuthCachePolicy" "extra"])
      // {
        extra =
          extra
          // optional (cachePolicyHeaders != []) {
            responseHeaders = cachePolicyHeaders ++ (extra.responseHeaders or []);
          };
      };

    inherit (import ../support/backend-for-client.nix) backendForBinding backendForClient endpointForBinding;
    hostPort = import ../support/host-port.nix;
    edgeAuthEndpoint =
      if options ? edgeAuthBinding
      then endpointForBinding edgeAuthBinding
      else null;
    edgeAuthUpstream =
      if edgeAuthEndpoint != null
      then hostPort edgeAuthEndpoint
      else if edgeAuthClient == null
      then "host.containers.internal:${toString oauth2ProxyListenPort}"
      else
        registry.upstreamForClient {
          client = edgeAuthClient;
          service = "oauth2-proxy";
          portName = "http";
        };
    checkEdgeOverride = field: args:
      (edgeAuthClient == null && edgeAuthEndpoint == null)
      || !(args ? ${field} || args ? extra.${field} || args ? timeout.${field})
      || throw "Cannot override ${field} with an edge authentication client or binding";

    mkEdgeAuth = clientMaxBodySize:
      {
        provider = "oauth2-proxy";
        upstream = edgeAuthUpstream;
        resolver = null;
        externalScheme = "https";
        prefix = "/oauth2";
        passHeaders = true;
      }
      // optional (clientMaxBodySize != null) {
        # nginx checks the auth subrequest body limit before
        # proxy_pass_request_body off, so this must cover protected upload
        # routes on the same hostname.
        inherit clientMaxBodySize;
      };

    # Resolve after all overrides so none can replace an admitted endpoint.
    withServiceUpstreams = {
      args,
      binding,
      client,
      serviceName,
      upstreamPortName,
      defaultUpstreams ? registry.upstreamsForService serviceName upstreamPortName,
    }: config:
      if args ? binding
      then
        if
          client
          != null
          || args ? upstreamPortName
          || builtins.any (field: config ? ${field}) ["binding" "client" "upstreamPortName" "upstream" "upstreams"]
        then throw "Cannot combine a listener binding with another upstream selection for ${serviceName}"
        else
          backendForBinding {
            inherit binding;
            backend = config;
          }
      else if client == null
      then {upstreams = defaultUpstreams;} // config
      else if config ? upstreams
      then throw "Cannot override upstreams with a named client for ${serviceName}.${upstreamPortName}"
      else
        backendForClient {
          inherit serviceRegistry client;
          service = serviceName;
          portName = upstreamPortName;
          backend = config;
        };

    mkServiceProxy = args @ {
      serviceName,
      hostGroup,
      portName ? "http",
      upstreamPortName ? portName,
      serverNames ? registry.domains.${hostGroup},
      binding ? null,
      client ? null,
      upstreams ? null,
      authRequest ? null,
      useUpstreamCsp ? false,
      useUpstreamReferrer ? false,
      useUpstreamPermissionsPolicy ? false,
      clientMaxBodySize ? null,
      timeout ? null,
      rateLimit ? rateLimitProfiles.web,
      extra ? {},
    }: let
      proxy =
        {
          service = null;
          port = registry.portFor serviceName portName;
          serverNames = serverNames;
          rateLimit = rateLimit;
        }
        // optional (args ? upstreams) {inherit upstreams;}
        // optional (authRequest != null) {authRequest = authRequest;}
        // optional useUpstreamCsp {useUpstreamCsp = true;}
        // optional useUpstreamReferrer {useUpstreamReferrer = true;}
        // optional useUpstreamPermissionsPolicy {useUpstreamPermissionsPolicy = true;}
        // optional (clientMaxBodySize != null) {clientMaxBodySize = clientMaxBodySize;}
        // extra
        // optional (timeout != null) timeout;
    in
      withServiceUpstreams {inherit args binding client serviceName upstreamPortName;} proxy;

    mkServiceRoute = args @ {
      serviceName,
      hostGroup,
      path,
      portName ? "http",
      upstreamPortName ? portName,
      serverName ? registry.domainFor hostGroup,
      binding ? null,
      client ? null,
      upstreams ? null,
      authRequest ? null,
      useUpstreamCsp ? true,
      useUpstreamReferrer ? false,
      useUpstreamPermissionsPolicy ? false,
      clientMaxBodySize ? null,
      timeout ? null,
      rateLimit ? rateLimitProfiles.default,
      extra ? {},
    }: let
      route =
        {
          service = null;
          mode = "upstream";
          serverName = serverName;
          path = path;
          port = registry.portFor serviceName portName;
          rateLimit = rateLimit;
        }
        // optional (args ? upstreams) {inherit upstreams;}
        // optional (authRequest != null) {authRequest = authRequest;}
        // optional useUpstreamCsp {useUpstreamCsp = true;}
        // optional useUpstreamReferrer {useUpstreamReferrer = true;}
        // optional useUpstreamPermissionsPolicy {useUpstreamPermissionsPolicy = true;}
        // optional (clientMaxBodySize != null) {clientMaxBodySize = clientMaxBodySize;}
        // extra
        // optional (timeout != null) timeout;
    in
      withServiceUpstreams {inherit args binding client serviceName upstreamPortName;} route;

    mkCspServiceProxy = args:
      mkServiceProxy ({useUpstreamCsp = true;} // args);

    withEdgeAuth = args: defaultBodyLimit:
      assert checkEdgeOverride "authRequest" args;
        withEdgeAuthCachePolicy ((without args ["authClientMaxBodySize"])
          // {
            authRequest = mkEdgeAuth (args.authClientMaxBodySize or defaultBodyLimit);
            useUpstreamCsp = true;
          });

    mkEdgeProtectedProxy = args: mkServiceProxy (withEdgeAuth args null);
    mkEdgeProtectedRoute = args: mkServiceRoute (withEdgeAuth args (args.clientMaxBodySize or null));

    mkHttpsServiceProxy = args @ {hostName, ...}: let
      proxyArgs = {portName = "https";} // without args ["hostName"];
    in
      mkCspServiceProxy (withExtra proxyArgs {
        upstreamProtocol = "https";
        upstreamHost = hostName;
        upstreamTlsName = hostName;
      });

    systemCa = "/etc/ssl/certs/ca-certificates.crt";
    httpsOrigin = import ../support/origin.nix {
      inherit lib;
      dnsOnly = true;
    };
    validCa = path: builtins.isString path && builtins.match "/[A-Za-z0-9_./-]+" path != null;
    withEdgeAuthClient = client:
      assert builtins.isString client && client != "";
        mkIngressComposer (options // {edgeAuthClient = client;});

    declaredEdgeClient = client:
      assert edgeAuthClient == null || edgeAuthClient == client || throw "Conflicting edge authentication clients";
        withEdgeAuthClient client;

    bodyLimit = profile: let
      size = registry.limits.httpReqBodyLimits.${profile} or null;
    in
      assert builtins.isString size
      && builtins.match "[0-9]+[kKmMgG]?" size != null
      || throw "Expected a literal nginx body size for ${profile}"; size;

    declaredTimeout = profile: let
      value = registry.limits.timeouts.${profile} or null;
    in
      assert (
        if builtins.isAttrs value
        then builtins.attrNames value == ["read" "send"] && validDuration value.read && validDuration value.send
        else validDuration value
      )
      || throw "Expected a literal nginx duration or read/send pair for ${profile}";
        mkTimeout value;

    declaredHttpPolicy = caller: uploadLimit: {
      auth,
      authBodyLimit ? null,
      authCache ? null,
      csp,
      rateLimit,
      referrer ? null,
    }: let
      makeAuth =
        if caller == null
        then mkEdgeAuth
        else (declaredEdgeClient caller).mkEdgeAuth;
    in
      assert builtins.elem auth [null "edge"] || throw "Unsupported declared HTTP authentication";
      assert auth == "edge" || (caller == null && authCache == null && authBodyLimit == null) || throw "OAuth2 settings require edge authentication";
        withEdgeAuthCachePolicy {
          authRequest =
            if auth == "edge"
            then
              makeAuth (
                if authBodyLimit == null
                then uploadLimit
                else bodyLimit authBodyLimit
              )
            else null;
          edgeAuthCachePolicy =
            if authCache == null
            then "default"
            else authCache;
          rateLimit = rateLimitProfiles.${rateLimit};
          useUpstreamCsp = csp == "upstream";
          useUpstreamReferrer = referrer == "upstream";
        };

    literalPrefix = prefix:
      builtins.match "/[A-Za-z0-9_./-]+" prefix
      != null
      && lib.all (part: !(builtins.elem part ["" "." ".."])) (lib.splitString "/" (lib.removePrefix "/" prefix));

    redirectOrigin = {
      domain,
      scheme,
      ...
    }: let
      host = registry.domainFor domain;
    in
      assert builtins.elem scheme ["http" "https"] || throw "Expected an HTTP or HTTPS redirect origin";
      assert registry.domains.${domain}
      == [host]
      && (httpsOrigin "https://${host}").host or null == host
      || throw "A redirect origin needs one DNS hostname"; "${scheme}://${host}";

    redirectUrl = to:
      assert to.path
      == "/"
      || literalPrefix (lib.removeSuffix "/" to.path)
      || throw "Expected a literal absolute redirect path";
        redirectOrigin to + to.path;

    declaredRedirect = redirect: let
      inherit (redirect) source to;
      preserve = redirect.preservePath or false;
    in
      assert redirect ? source && !(redirect ? from) || throw "Expected a structured upstream redirect source";
      assert !preserve || to.path == "/" || throw "Preserving the upstream path requires a / destination"; {
        from =
          if source == {kind = "path";}
          then "~^(/(?!/).*)$"
          else if source.kind == "url"
          then "~^${builtins.replaceStrings ["."] ["[.]"] (redirectOrigin source)}([/?#].*)?$"
          else throw "Expected a path or URL redirect source";
        to =
          if preserve
          then redirectOrigin to + "$1"
          else redirectUrl to;
      };

    declaredRootRedirect = serverNames: redirect:
      if redirect == null
      then null
      else
        assert (redirect ? path) != (redirect ? to) || throw "Expected either rootRedirect.path or rootRedirect.to";
        assert builtins.elem redirect.status [301 302 303 307 308] || throw "Invalid root redirect status"; {
          inherit (redirect) status;
          path =
            if redirect ? path
            then
              assert literalPrefix (lib.removeSuffix "/" redirect.path) || throw "Expected a literal non-root redirect on the same host";
                redirect.path
            else let
              inherit (redirect) to;
            in
              assert to.path
              != "/"
              || !(builtins.elem (registry.domainFor to.domain) (map lib.toLower serverNames))
              || throw "A proxy cannot redirect / back to its own root";
                redirectUrl to;
        };

    # After removing proxy/route fields, reject any unsupported overrides here.
    declaredServiceArgs = {
      client ? null,
      domain,
      edgeAuthClient ? null,
      policy,
      port,
      requestBody ? {},
      response ? {},
      responseHeaderBufferSize ? null,
      service,
      timeout ? null,
      upstreamRedirects ? [],
    }: let
      clientMaxBodySize =
        if (requestBody.maxSize or null) == null
        then null
        else bodyLimit requestBody.maxSize;
      extra =
        optional (upstreamRedirects != []) {proxyRedirects = map declaredRedirect upstreamRedirects;}
        // optional ((requestBody.buffering or null) == "stream") {proxyRequestBuffering = false;}
        // optional ((response.buffering or null) == "stream") {proxyBuffering = false;}
        // optional (responseHeaderBufferSize != null) {proxyBufferSize = responseHeaderBufferSize;};
    in
      assert responseHeaderBufferSize
      == null
      || (builtins.isString responseHeaderBufferSize && builtins.match "[1-9][0-9]*[kKmM]?" responseHeaderBufferSize != null)
      || throw "Expected a positive literal nginx response header buffer size";
        withExtra (declaredHttpPolicy edgeAuthClient clientMaxBodySize policy) extra
        // {
          inherit client clientMaxBodySize;
          timeout =
            if timeout == null
            then null
            else declaredTimeout timeout;
          serviceName = service;
          hostGroup = domain;
          portName = port;
        };

    # Only the fixed protectedServices profile, not arbitrary HTTP declarations.
    isProtectedAlias = alias: let
      protocol = alias.upstream.protocol or null;
      profile = without alias ["service" "domain" "port" "client" "edgeAuthClient"];
    in
      builtins.elem protocol [null "http" "https"]
      && profile
      == {
        rootRedirect = null;
        policy = {
          auth = "edge";
          csp = "upstream";
          rateLimit = "web";
        };
        upstream = {
          inherit protocol;
          host = "domain";
          tlsName =
            if protocol == "https"
            then "domain"
            else null;
        };
      };

    declaredHttpsArgs = declaration: args: let
      inherit (declaration) domain upstream;
      hostName = registry.domainFor domain;
    in
      assert upstream
      == {
        protocol = "https";
        host = "domain";
        tlsName = "domain";
      }
      || throw "Expected HTTPS with the declared domain for Host and TLS";
      assert builtins.length registry.domains.${domain}
      == 1
      && (httpsOrigin "https://${hostName}").host or null == hostName
      || throw "A verified HTTPS upstream needs one DNS hostname";
        withExtra (args // {inherit hostName;}) {upstreamCaCertificate = systemCa;};

    mkDeclaredServiceProxy = proxy @ {
      accessLog ? true,
      domain,
      errorLog ? true,
      rootRedirect,
      ...
    }: let
      service = declaredServiceArgs (without proxy ["accessLog" "errorLog" "rootRedirect" "upstream"]);
      serverNames = registry.domains.${domain};
      args = withExtra service {
        inherit accessLog errorLog;
        rootRedirect = declaredRootRedirect serverNames rootRedirect;
      };
    in
      assert serverNames != [] || throw "A declared service proxy needs at least one hostname";
        if !(proxy ? upstream)
        then mkServiceProxy args
        else if isProtectedAlias proxy
        then mkProtectedAliasProxy {alias = proxy;}
        else mkHttpsServiceProxy (declaredHttpsArgs proxy args);

    mkDeclaredServiceRoute = route @ {
      domain,
      logout,
      path,
      policy,
      target,
      ...
    }: let
      prefix = lib.removeSuffix "/" path;
      exact = route ? match;
      service = declaredServiceArgs (without route ["logout" "match" "path" "target" "upstream" "upstreamPath"]);
      mount = optional (route ? upstreamPath) {
        stripPath = true;
        prependPath =
          if route.upstreamPath == "/"
          then null
          else lib.removeSuffix "/" route.upstreamPath;
      };
      args =
        if exact
        then withExtra (service // {inherit path;}) {location = "= ${path}";}
        else withExtra (service // {path = prefix;}) mount;
    in
      assert target == "service" && logout == null || throw "Expected a service route without a logout chain";
      assert builtins.length registry.domains.${domain} == 1 || throw "A declared service route needs one hostname";
      assert literalPrefix prefix || throw "Expected a literal non-root service route path";
      assert !(route ? upstreamPath)
      || (!exact && builtins.isString route.upstreamPath && (mount.prependPath == null || literalPrefix mount.prependPath))
      || throw "Expected a literal upstream path on a service prefix route";
      assert !exact
      || route.match
      == {
        kind = "exact";
        pattern = path;
      }
      || throw "Expected an exact match on the declared service route path";
      assert (!exact && policy.auth != "edge") || (prefix != "/oauth2" && !lib.hasPrefix "/oauth2/" prefix) || throw "The renderer owns the OAuth2 callback path";
        if !(route ? upstream)
        then mkServiceRoute args
        else mkHttpsServiceRoute (declaredHttpsArgs route args);

    mkProtectedAliasProxy = {
      alias,
      upstreamCaCertificate ? systemCa,
    }: let
      inherit (alias.upstream) protocol;
      tls = protocol == "https";
      hostName = registry.domainFor alias.domain;
      protectedProxy =
        if alias ? edgeAuthClient
        then (declaredEdgeClient alias.edgeAuthClient).mkEdgeProtectedProxy
        else mkEdgeProtectedProxy;
      proxy = protectedProxy {
        serviceName = alias.service;
        portName = alias.port;
        hostGroup = alias.domain;
        client = alias.client or null;
        extra =
          {
            upstreamHost = hostName;
            upstreamProtocol =
              if tls
              then "https"
              else "http";
          }
          // optional tls {
            upstreamTlsName = hostName;
            inherit upstreamCaCertificate;
          };
      };
      authRequest = proxy.authRequest // {publicOrigin = "https://${hostName}";};
    in
      assert isProtectedAlias alias || throw "Expected a normalized protected service alias";
      assert registry.domains.${alias.domain} == [hostName] || throw "A protected alias needs one hostname";
      assert !tls || validCa upstreamCaCertificate || throw "A protected alias needs an absolute upstream CA bundle path";
        builtins.deepSeq authRequest (proxy // {inherit authRequest;});

    # The route fixes the public identity, not the caller's private admission.
    mkHttpsGatewayProxy = {
      route,
      client,
      serviceName,
      portName ? "https",
      upstreamCaCertificate ? systemCa,
    }: let
      claim = route.claim or null;
      name =
        if builtins.isString claim && !builtins.hasContext claim
        then builtins.match "https:([a-z0-9.-]+)/" claim
        else null;
      hostName = builtins.head name;
      proxy = mkHttpsServiceProxy {
        inherit client serviceName portName hostName;
        hostGroup = null;
        serverNames = [hostName];
        extra = {inherit upstreamCaCertificate;};
      };
    in
      assert (route.kind or null == "https-origin" && route.operation or null == "route" && route ? endpoint.host && route ? endpoint.port)
      || throw "Expected a resolved HTTPS route with a private listener";
      assert (name != null && httpsOrigin "https://${hostName}" != null)
      || throw "Expected a whole-host HTTPS claim";
      assert (builtins.isString client && client != "")
      || throw "An HTTPS gateway needs a named registry client";
      assert validCa upstreamCaCertificate
      || throw "An HTTPS gateway needs an absolute upstream CA bundle path";
      assert proxy.upstreams
      == [(hostPort route.endpoint)]
      || throw "HTTPS route listener differs from the admitted ${serviceName}.${portName} endpoint"; proxy;

    # authRequest already renders the callback namespace on this vhost.
    mkEdgeProtectedHttpsGateway = args: let
      gateway = mkHttpsGatewayProxy args;
      authRequest = mkEdgeAuth null // {publicOrigin = "https://${gateway.upstreamHost}";};
    in
      builtins.deepSeq authRequest {
        proxy = gateway // {inherit authRequest;};
        callback = "${authRequest.publicOrigin}${authRequest.prefix}/callback";
      };

    mkHttpsServiceRoute = args @ {hostName, ...}: let
      routeArgs = {portName = "https";} // without args ["hostName"];
    in
      mkServiceRoute (withExtra routeArgs {
        upstreamProtocol = "https";
        upstreamHost = hostName;
        upstreamTlsName = hostName;
      });

    mkStreamServiceProxy = protocol: args @ {
      serviceName,
      portName,
      hostGroup ? null,
      upstreamPortName ? portName,
      listenPort ? registry.portFor serviceName portName,
      serverNames ?
        if hostGroup == null
        then []
        else registry.domains.${hostGroup},
      binding ? null,
      client ? null,
      upstream ? null,
      tcpTimeout ? registry.limits.tcpTimeouts.default or null,
      extra ? {},
    }: let
      streamTimeout =
        if protocol == "tcp" && tcpTimeout != null
        then {
          proxyConnectTimeout = tcpTimeout.connect;
          proxyTimeout = tcpTimeout.server;
        }
        else {};
      proxy =
        {
          port = listenPort;
          protocols = [protocol];
          openFirewall = true;
          upstreamProtocol = protocol;
          nginxHostNames = serverNames;
        }
        // optional (args ? upstream) {upstreams = [upstream];}
        // streamTimeout
        // extra;
    in
      withServiceUpstreams {
        inherit args binding client serviceName upstreamPortName;
        defaultUpstreams = [(registry.upstreamForService serviceName upstreamPortName)];
      }
      proxy;

    mkTcpServiceProxy = mkStreamServiceProxy "tcp";

    mkUdpServiceProxy = mkStreamServiceProxy "udp";

    mkOauth2ProxyRoute = args:
      assert checkEdgeOverride "upstreams" args;
        mkServiceRoute (withExtra ({
            serviceName = "oauth2-proxy";
            hostGroup = "auth";
            upstreams = [(mkEdgeAuth null).upstream];
            useUpstreamCsp = false;
            rateLimit = rateLimitProfiles.web;
          }
          // args) {
          resolver = (mkEdgeAuth null).resolver;
          stripPath = false;
          proxyCookiePath = "/";
        });

    mkLogoutUrl = {
      hostGroup,
      path ? logoutPath,
      serverName ? registry.domainFor hostGroup,
    }: "https://${serverName}${path}";

    mkOauth2SignOutUrl = {
      hostGroup ? "auth",
      path ? "/oauth2/sign_out",
      serverName ? registry.domainFor hostGroup,
      rd,
    }: "https://${serverName}${path}?rd=${urlEncode rd}";

    mkLogoutChainRoute = args @ {
      serviceName,
      hostGroup,
      nextUrl,
      upstreamPath,
      path ? logoutPath,
      portName ? "http",
      upstreamPortName ? portName,
      serverName ? registry.domainFor hostGroup,
      binding ? null,
      client ? null,
      upstreams ? null,
      upstreamMethod ? "GET",
      upstreamBody ? null,
      requestHeaders ? [],
      upstreamRedirects ? ["~^(/.*)$"],
      continueStatuses ? [],
      rateLimit ? rateLimitProfiles.web,
      extra ? {},
    }:
      mkServiceRoute ({
          inherit
            serviceName
            hostGroup
            path
            portName
            serverName
            client
            rateLimit
            ;
          extra =
            {
              location = "= ${path}";
              proxyCookiePath = "/";
              proxyMethod = upstreamMethod;
              proxyRewritePath = upstreamPath;
              proxyRedirects =
                map (from: {
                  inherit from;
                  to = nextUrl;
                })
                upstreamRedirects;
              errorRedirects =
                map (status: {
                  inherit status;
                  target = nextUrl;
                })
                continueStatuses;
            }
            // optional (upstreamBody != null) {
              proxyPassRequestBody = false;
              proxySetBody = upstreamBody;
            }
            // optional (requestHeaders != []) {inherit requestHeaders;}
            // extra;
        }
        // builtins.intersectAttrs {inherit binding upstreamPortName upstreams;} args);

    logoutHopUrl = hop:
      mkLogoutUrl {
        hostGroup = hop.hostGroup;
        path = hop.path or logoutPath;
        serverName = hop.serverName or (registry.domainFor hop.hostGroup);
      };

    mkLogoutChainRoutes = {
      finalUrl,
      hops,
    }:
      builtins.listToAttrs (
        builtins.genList (
          index: let
            hop = builtins.elemAt hops index;
            nextUrl =
              hop.nextUrl
              or (
                if index + 1 < builtins.length hops
                then logoutHopUrl (builtins.elemAt hops (index + 1))
                else finalUrl
              );
          in {
            name = hop.name;
            value = mkLogoutChainRoute ((without hop ["name"]) // {inherit nextUrl;});
          }
        ) (builtins.length hops)
      );

    mergeServiceAttr = attrName: serviceConfigs:
      builtins.foldl' (acc: service: acc // (service.${attrName} or {})) {} serviceConfigs;

    concatServiceAttr = attrName: serviceConfigs:
      builtins.concatLists (map (service: service.${attrName} or []) serviceConfigs);

    mkIngressModel = {
      serviceConfigs,
      proxies ? {},
      routes ? {},
      redirects ? {},
      staticSites ? {},
      streamProxies ? {},
    }: {
      http = {
        proxies = proxies // mergeServiceAttr "proxyVhosts" serviceConfigs;
        routes = routes // mergeServiceAttr "nginxRoutes" serviceConfigs;
        redirects = redirects // mergeServiceAttr "redirectVhosts" serviceConfigs;
        staticSites = staticSites // mergeServiceAttr "staticSites" serviceConfigs;
      };
      stream.proxies = streamProxies;
    };
  in
    assert edgeAuthEndpoint == null || edgeAuthClient == null || throw "Choose either an edge authentication client or a listener binding"; {
      inherit
        concatServiceAttr
        mergeServiceAttr
        mkIngressModel
        mkCspServiceProxy
        mkDeclaredServiceProxy
        mkDeclaredServiceRoute
        mkEdgeAuth
        mkEdgeProtectedHttpsGateway
        mkEdgeProtectedProxy
        mkEdgeProtectedRoute
        mkHttpsGatewayProxy
        mkHttpsServiceProxy
        mkHttpsServiceRoute
        mkLogoutChainRoute
        mkLogoutChainRoutes
        mkLogoutUrl
        mkOauth2SignOutUrl
        mkOauth2ProxyRoute
        mkProtectedAliasProxy
        mkServiceProxy
        mkServiceRoute
        mkTcpServiceProxy
        mkUdpServiceProxy
        ;
      inherit logoutPath urlEncode withEdgeAuthClient;
      withEdgeAuthBinding = binding: mkIngressComposer (options // {edgeAuthBinding = binding;});
    };
}
