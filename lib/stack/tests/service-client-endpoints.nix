{
  ab,
  pkgs,
}: let
  inherit ((ab.forPkgs {inherit pkgs;}).services) nginx websites;
  inherit (nginx) ingressComposerFor;
  fixtureArgs = {
    endpointGroups = {
      live = {
        project = "prod";
        subnetOctet = 30;
        weight = 100;
      };
      cold = {
        project = "stage";
        subnetOctet = 31;
        weight = 0;
      };
    };
    limits = {
      httpReqBodyLimits = {
        message = "2m";
        upload = "16m";
      };
      tcpTimeouts.submission = {
        connect = "5s";
        server = "2m";
      };
      timeouts = {
        mail = "30s";
        inbox = {
          read = "90s";
          send = "10s";
        };
      };
    };
    dnsRouteDomains = [];
    domains = ab.stack.registry.mkDomains {
      mail = ["mail.example.test"];
      legacy = ["old.example.test"];
    };
    internalDomain = "example.internal";
    roleHosts = {
      proxy = "server";
      client = "caller";
    };
    roleOctets = {
      proxy = 60;
      client = 62;
    };
    serviceSpecs = {
      mail = {
        role = "proxy";
        domain = "mail";
        ports = {
          smtp = {
            port = 10026;
            allowedServices = ["app" "native" "app"];
          };
          https.port = 443;
          web = {
            port = 8443;
            allowedServices = ["app"];
          };
        };
      };
      app = {
        role = "client";
        podmanSubnet = "10.89.3.0/24";
      };
      inference = {
        role = "client";
        ports.http = {
          port = 11434;
          allowedServices = ["app" "native"];
        };
        ports.gpu = {
          port = 11436;
          allowedServices = ["native"];
        };
      };
      oauth2-proxy = {
        role = "client";
        ports.http = {
          port = 4180;
          allowedServices = ["native"];
        };
      };
      native = {role = "client";};
      denied = {role = "client";};
    };
  };
  fixture = overrides: ab.stack.registry.mkServiceRegistry (fixtureArgs // overrides);
  base = fixture {};
  smtpListener = {
    service = "mail";
    portName = "smtp";
  };
  smtpClient = client: smtpListener // {inherit client;};
  endpoint = registry: client: registry.clientEndpointForService (smtpClient client);
  cidrs = registry: registry.allowedClientIpv4CidrsFor "mail" "smtp";
  fails = value: !(builtins.tryEval (builtins.deepSeq value true)).success;
  colocated = fixture {
    roleHosts = fixtureArgs.roleHosts // {client = "server";};
    roleOctets = fixtureArgs.roleOctets // {client = 60;};
  };
  submit = {
    identity = "mailer";
    policy = "submit";
  };
  smtpGrants = batch:
    ab.stack.deployment.listenerGrants (smtpListener
      // {
        serviceRegistry = colocated;
        grants."prod/web" = submit // {client = "app";};
        grants."prod/batch" = batch;
      });
  batchGrant = {
    client = "native";
    identity = "reports";
    policy = "relay";
  };
  grants = smtpGrants batchGrant;
  ai = ab.services.ai.projection.mkProjection {
    apiServices.ollama = "inference";
    apiServices.gpu = {
      service = "inference";
      portName = "gpu";
      scheme = "https";
      device = "rocm";
      modelIds = ["embed:v2" "chat"];
    };
  };
  api = registry: client: ai.mkApiForClient {inherit registry client;};
  streams = ingressComposerFor (builtins.removeAttrs colocated ["upstreamsForService"]);
  relay = {
    serviceName = "mail";
    portName = "submission";
    listenPort = 587;
    upstreamPortName = "smtp";
  };
  smtp = streams.mkTcpServiceProxy relay;
  mail = {
    client = "app";
    domain = "mail";
    service = "mail";
    port = "web";
  };
  declare = declarations:
    ab.stack.ingress.declarations {
      serviceRegistry = base;
      inherit declarations;
    };
  protectedMail =
    mail
    // {
      policy.auth = "edge";
      policy.csp = "upstream";
      edgeAuthClient = "native";
    };
  auth = {
    target = "edge-auth";
    domain = "mail";
    path = "/oauth2";
    edgeAuthClient = "native";
  };
  mailOrigin = {
    scheme = "https";
    domain = "mail";
  };
  inboxRoute = pkgs.lib.recursiveUpdate protectedMail {
    path = "/inbox";
    upstream = {
      protocol = "https";
      host = "domain";
      tlsName = "domain";
    };
    upstreamRedirects = [
      {
        source.kind = "path";
        to = mailOrigin // {path = "/inbox/";};
      }
    ];
    requestBody.maxSize = "upload";
    response.buffering = "stream";
    responseHeaderBufferSize = "8k";
    timeout = "inbox";
    policy.authCache = "no-cache";
    policy.referrer = "upstream";
  };
  declared = declare {
    http = {
      proxies.mail = protectedMail // {upstream.host = "domain";};
      staticSites.help = {
        edgeAuthClient = "native";
        hostNames = ["help.example.test"];
        index = "start.html";
        singlePageApp = true;
        file = {
          path = "start.html";
          content = "Mail help";
        };
        routes = map (path: {
          domain = "mail";
          inherit path;
        }) ["/help" "/help.v1" "/help_v1"];
      };
      redirects.legacy = {
        domain = "legacy";
        status = 308;
        to = {
          service = "mail";
          path = "/inbox/";
        };
      };
      routes = {
        inherit auth;
        inbox = inboxRoute;
      };
    };
    stream.proxies = let
      submission = {
        inherit (mail) client service;
        port = "smtp";
        listenPort = 587;
        timeout = "submission";
      };
    in {
      relay = submission // {inherit (mail) domain;};
      unnamed = submission // {portOnly = true;};
      datagram =
        mail
        // {
          port = "smtp";
          protocol = "udp";
        };
    };
  };
  gateway = nginx.ingressFromDeclarations ipv6 (declared
    // {
      http = declared.http // {routes = {};};
    });
  inherit (gateway.http) staticSites;
  mounted = declare {
    http.staticSites.help = {
      inherit (declared.http.staticSites.help) edgeAuthClient index routes singlePageApp;
      root = staticSites.help.rootPath;
    };
  };
  mountedSites = nginx.staticSitesFromDeclarations ipv6 mounted.http.staticSites;
  mountedConfig = nginx.renderServers {staticSites = mountedSites;};
  staticCalls = ab.stack.ingress.clientCalls mounted;
  helpWithLogin = client: {
    inherit (declared.http.staticSites.help) file hostNames;
    routes = [
      {
        domain = "mail";
        path = "/help";
        edgeAuthClient = client;
      }
      {
        domain = "legacy";
        path = "/help";
      }
    ];
  };
  selective = declare {http.staticSites.help = helpWithLogin "native";};
  selectiveSplit = ab.stack.ingress.splitByServerNames base.domains.mail {
    http.staticSites = nginx.staticSitesFromDeclarations ipv6 selective.http.staticSites;
  };
  loginConfig = nginx.renderer.http {ingress = selectiveSplit.matched;};
  loginSite = selectiveSplit.matched.http.staticSites.help;
  publicMount = {
    serverName = "mail.example.test";
    path = "/help/";
  };
  helpKey = "s795e504844c4bb"; # help, mail.example.test, /help
  split = ab.stack.ingress.splitByServerNames base.domains.mail gateway;
  helpSplit = nginx.splitByServerNames staticSites.help.serverNames {
    proxyVhosts = {};
    inherit staticSites;
  };
  httpConfig = nginx.renderer.http {ingress = split.rest;};
  mailConfig = nginx.renderer.http {ingress = split.matched;};
  calls = ab.stack.ingress.clientCalls declared;
  smtpCall = client: smtpClient client // {protocol = "tcp";};
  listenerCalls = calls ++ [(smtpCall "native")];
  sources = mixedSources.clientSourcesForCalls listenerCalls;
  incus = ab.stack.fabric.incus {inherit (pkgs) lib;};
  inputRules = service:
    incus.listenerInputRulesForCalls {
      inherit service;
      serviceRegistry = mixedSources;
      calls = listenerCalls;
    };
  declaredStreams = nginx.streamProxiesFromDeclarations colocated declared.stream.proxies;
  streamConfig = nginx.renderer.stream split.rest;
  dedicated = nginx.renderStreamProxies {inherit (declaredStreams) unnamed;};
  webmail = let
    listener = declared.http.proxies.mail;
  in {
    inherit (listener) client;
    serviceName = listener.service;
    hostGroup = listener.domain;
    hostName = base.domainFor listener.domain;
    upstreamPortName = listener.port;
  };
  proxy = (ingressComposerFor base).mkHttpsServiceProxy (webmail // {serverNames = [webmail.hostName];});
  route = overrides:
    (ingressComposerFor colocated).mkHttpsServiceRoute (webmail
      // {
        serverName = webmail.hostName;
        path = "/inbox";
      }
      // overrides);
  logout = overrides:
    (ingressComposerFor colocated).mkLogoutChainRoutes {
      finalUrl = "https://mail.example.test/signed-out";
      hops = [
        ({
            inherit (webmail) client serviceName hostGroup upstreamPortName;
            name = "mail";
            serverName = webmail.hostName;
            portName = "https";
            upstreamPath = "/session/end";
            continueStatuses = [401];
            extra.upstreamProtocol = "https";
          }
          // overrides)
      ];
    };
  published = {
    upstreams = ["127.0.0.1:8443"];
    origin = "https://${webmail.hostName}";
    requiredPolicy = "staff";
    upstreamProtocol = "https";
    upstreamTlsName = webmail.hostName;
    resolver = "127.0.0.53";
  };
  backend = client:
    websites.backendForClient {
      inherit client;
      serviceRegistry = base;
      service = webmail.serviceName;
      portName = webmail.upstreamPortName;
      backend = published;
    };
  differentAddress = fixture {roleHosts = fixtureArgs.roleHosts // {client = "server";};};
  differentProject = fixture {
    roleHosts = fixtureArgs.roleHosts // {client = "server";};
    roleEndpoints.client = {
      project = "other";
      address = "10.10.30.60";
    };
  };
  coldClient = fixture {serviceSpecs = fixtureArgs.serviceSpecs // {app = fixtureArgs.serviceSpecs.app // {placement = "cold";};};};
  ipv6 = fixture {roleEndpoints.client.address = "fd42::62";};
  nativeApis = api ipv6 "native";
  consumers =
    (ab.services.ai.projection.mkConsumers {
      ollamaEndpoints = [nativeApis.ollama nativeApis.gpu];
    }).ollama;
  composer = ingressComposerFor ipv6;
  mailProxy = gateway.http.proxies.mail;
  inherit (declared.http) routes;
  declaredMail = redirect:
    nginx.ingressFromDeclarations ipv6 (declare {
      http.routes = {
        inbox = inboxRoute // {upstreamPath = "/v2/";};
        status =
          mail
          // {
            path = "/status/";
            match = {
              kind = "exact";
              pattern = "/status/";
            };
          };
      };
      http.proxies.mail =
        protectedMail
        // {
          inherit (inboxRoute) upstream;
          policy = routes.inbox.policy // {authBodyLimit = "upload";};
          requestBody = {
            maxSize = "message";
            buffering = "stream";
          };
          upstreamRedirects = [
            {
              source = {
                kind = "url";
                scheme = "http";
                domain = "legacy";
              };
              to = mailOrigin // {path = "/";};
              preservePath = true;
            }
          ];
          timeout = "mail";
          accessLog = false;
          errorLog = false;
          rootRedirect = redirect // {status = 308;};
        };
    });
  inboxIngress = declaredMail {path = "/inbox/";};
  rootTo = domain:
    declaredMail {
      to = {
        inherit domain;
        scheme = "https";
        path = "/";
      };
    };
  declaredInbox = inboxIngress.http.routes.inbox;
  inboxProxy = inboxIngress.http.proxies.mail;
  inboxConfig = nginx.renderer.http {ingress = inboxIngress;};
  publicStatus = inboxIngress.http.routes.status;
  edge = composer.withEdgeAuthClient routes.inbox.edgeAuthClient;
  inbox = {
    inherit (routes.inbox) client path;
    serviceName = routes.inbox.service;
    hostGroup = routes.inbox.domain;
    portName = routes.inbox.port;
    clientMaxBodySize = "2m";
  };
  protected = edge.mkEdgeProtectedRoute inbox;
  callback = {
    hostGroup = routes.auth.domain;
    inherit (routes.auth) path;
  };
  nginxDefaults.defaultHost = ipv6.ipForService "inference";
  instances.inference.exposedPorts.gpu = {
    port = ipv6.portFor "inference" "gpu";
    nginxHostNames = ["inference.example.test"];
    nginxRoutes = [
      {
        serverName = "app.example.test";
        path = "/inference";
      }
    ];
  };
  gpuProxy = (nginx.proxyVhostsFromInstances nginxDefaults instances).inference-gpu;
  gpuRoute = builtins.head (builtins.attrValues (nginx.routesFromInstances nginxDefaults instances));
  mixedSources = fixture {
    serviceSpecs =
      fixtureArgs.serviceSpecs
      // {
        app =
          fixtureArgs.serviceSpecs.app
          // {
            role = "proxy";
            podmanSubnet = "fd42::/64";
          };
      };
  };
  noPolicy = fixture {
    serviceSpecs =
      fixtureArgs.serviceSpecs
      // {
        mail = {
          role = "proxy";
          ports.smtp.port = 10026;
        };
      };
  };
  unknownClient = fixture {
    serviceSpecs =
      fixtureArgs.serviceSpecs
      // {
        mail = {
          role = "proxy";
          ports.smtp = {
            port = 10026;
            allowedServices = ["missing"];
          };
        };
      };
  };
in
  assert (endpoint base "app")
  == {
    host = "10.10.30.60";
    port = 10026;
  };
  assert cidrs base == ["10.10.30.62/32"];
  assert colocated.upstreamForClient (smtpClient "app") == "host.containers.internal:10026";
  assert grants."prod/web" == submit // {endpoint = endpoint colocated "app";};
  assert grants."prod/batch".endpoint.host == "10.10.30.60";
  assert fails (smtpGrants (batchGrant // {client = "denied";}));
  assert fails (smtpGrants (batchGrant // {endpoint = endpoint colocated "app";}));
  assert cidrs colocated == ["10.89.3.0/24" "10.10.30.60/32"];
  assert colocated.clientSourceCidrForService (smtpClient "app") == "10.89.3.0/24";
  assert (api base "app").ollama
  == {
    port = 11434;
    baseUrl = "http://host.containers.internal:11434";
    openAiBaseUrl = "http://host.containers.internal:11434/v1";
  };
  assert nativeApis.ollama.openAiBaseUrl == "http://[fd42::62]:11434/v1";
  assert (ai.mkApi ipv6).gpu == nativeApis.gpu;
  assert nativeApis.gpu.modelIds == ["embed:v2" "chat"];
  assert consumers.openaiByModel.chat == ["https://[fd42::62]:11436/v1"];
  assert consumers.byDevice.rocm == [nativeApis.gpu.baseUrl];
  assert consumers.openaiByDevice.rocm == consumers.openaiByModel.chat;
  assert ipv6.upstreamsFor "client" 11436 == ["[fd42::62]:11436"];
  assert gpuProxy.upstreams == ["[fd42::62]:11436"] && gpuRoute.upstreams == gpuProxy.upstreams;
  assert ipv6.urlPrivateForClient "http" {
    client = "native";
    service = "inference";
    portName = "gpu";
  }
  == "http://[fd42::62]:11436";
  assert fails (colocated.urlPrivateForClient "smtp" (smtpClient "denied"));
  assert fails (api base "denied").ollama;
  assert fails (api base "app").gpu.modelIds;
  assert fails (api base "app").gpu.device;
  assert (api base "native").gpu == (ai.mkApi base).gpu;
  assert (ai.mkApi base).gpu.openAiBaseUrl == "https://10.10.30.62:11436/v1";
  assert smtp.upstreams == ["10.10.30.60:10026"];
  assert streams.mkTcpServiceProxy (relay // {client = "app";}) == smtp // {upstreams = ["host.containers.internal:10026"];};
  assert fails (streams.mkUdpServiceProxy (relay
    // {
      client = "app";
      extra.upstreams = ["other:10026"];
    }));
  assert routes.inbox.client == "app" && declared.stream.proxies.relay.client == "app";
  assert declaredStreams.relay.upstreams == ["host.containers.internal:10026"];
  assert nginx.streamPortMappings declaredStreams == ["587:587" "10026:10026/udp"];
  assert split.matched.stream.proxies == {};
  assert pkgs.lib.hasInfix "listen 587;" streamConfig;
  assert pkgs.lib.hasInfix "mail.example.test stream_relay;" streamConfig;
  assert pkgs.lib.hasInfix "default stream_unnamed;" streamConfig;
  assert pkgs.lib.hasInfix "proxy_connect_timeout 5s;" streamConfig && pkgs.lib.hasInfix "proxy_timeout 2m;" dedicated;
  assert fails (nginx.renderStreamProxies (pkgs.lib.recursiveUpdate declaredStreams {unnamed.proxyTimeout = "30s";}));
  assert pkgs.lib.hasInfix "proxy_pass stream_unnamed;" dedicated && !(pkgs.lib.hasInfix "ssl_preread" dedicated);
  assert fails (nginx.renderStreamProxies (declaredStreams // {another = declaredStreams.unnamed;}));
  assert pkgs.lib.hasInfix "listen 10026 udp;" streamConfig;
  assert pkgs.lib.hasInfix "server_name old.example.test;" httpConfig;
  assert pkgs.lib.hasInfix "return 308 https://mail.example.test/inbox/$is_args$args;" httpConfig;
  assert pkgs.lib.hasInfix "server_name help.example.test;" httpConfig && pkgs.lib.hasInfix "root /srv/help;" httpConfig;
  assert pkgs.lib.hasInfix "server_name mail.example.test;" mailConfig;
  assert builtins.all (mount: pkgs.lib.hasInfix "location ^~ ${mount.path}/" mailConfig) declared.http.staticSites.help.routes;
  assert pkgs.lib.hasInfix "alias /srv/help/;" mailConfig && !(pkgs.lib.hasInfix "root /srv/help;" mailConfig);
  assert !(pkgs.lib.hasInfix "alias /srv/help/;" httpConfig);
  assert helpSplit.rest.staticSites == split.matched.http.staticSites && helpSplit.matched.staticSites == split.rest.http.staticSites;
  assert pkgs.lib.hasInfix ":/srv/help:ro" (nginx.staticSiteComposeOverride staticSites);
  assert staticCalls
  == [
    {
      client = "native";
      service = "oauth2-proxy";
      portName = "http";
      protocol = "tcp";
    }
  ];
  assert fails (declare {http.staticSites.help = declared.http.staticSites.help // {edgeAuthClient = "denied";};});
  assert ab.stack.ingress.clientCalls selective == staticCalls;
  assert (builtins.head (ab.stack.ingress.explainCalls selective staticCalls)).ingressPaths
  == [["http" "staticSites" "help" "routes" 0 "edgeAuthClient"]];
  assert pkgs.lib.hasInfix "auth_request /oauth2/auth;" loginConfig && pkgs.lib.hasInfix "proxy_set_header Host mail.example.test;" loginConfig;
  assert !(pkgs.lib.hasInfix "auth_request /oauth2/auth;" (nginx.renderer.http {ingress = selectiveSplit.rest;}));
  assert fails (declare {http.staticSites.help = helpWithLogin "denied";});
  assert fails (declare {http.staticSites.help = helpWithLogin "native" // {edgeAuthClient = "native";};});
  assert fails (nginx.staticSitesFromDeclarations ipv6 {
    help =
      selective.http.staticSites.help
      // {
        routes = declared.http.staticSites.help.routes ++ selective.http.staticSites.help.routes;
      };
  });
  assert pkgs.lib.hasInfix "auth_request /oauth2/auth;" httpConfig && pkgs.lib.hasInfix "proxy_set_header Host help.example.test;" httpConfig;
  assert mountedConfig == nginx.renderServers {staticSites = helpSplit.rest.staticSites;};
  assert pkgs.lib.hasInfix "limit_req zone=proxy_${helpKey}_rate_limit " mountedConfig;
  assert fails (nginx.renderServers {
    staticSites.help = loginSite // {routes = [publicMount] ++ loginSite.routes;};
  });
  assert fails (nginx.renderServers {
    staticSites.help = loginSite;
    staticSites.other = loginSite // {routes = [publicMount];};
  });
  assert fails (nginx.renderServers {
    staticSites = mountedSites;
    nginxRoutes.${helpKey} = publicStatus;
  });
  assert fails (nginx.renderServers {
    staticSites = mountedSites;
    proxyVhosts.${helpKey} = mailProxy;
  });
  assert fails (nginx.renderServers {
    staticSites.help = loginSite;
    staticSites.${helpKey} = split.rest.http.staticSites.help;
  });
  assert pkgs.lib.hasInfix "auth_request /oauth2/auth;" mountedConfig;
  assert pkgs.lib.hasInfix "try_files $uri $uri/ /start.html;" httpConfig;
  assert pkgs.lib.hasInfix "try_files $uri $uri/ /help/start.html;" mountedConfig;
  assert pkgs.lib.hasInfix "try_files $uri =404;" mountedConfig;
  assert fails (declare {http.staticSites.help = declared.http.staticSites.help // {index = "$uri";};});
  assert nginx.staticSiteComposeOverride mountedSites == nginx.staticSiteComposeOverride staticSites;
  assert builtins.hasContext (nginx.staticSiteComposeOverride mountedSites);
  assert fails (declare {
    http.staticSites.help = {
      domain = "mail";
      root = "/srv/help";
    };
  });
  assert fails (declare {http.staticSites.help = declared.http.staticSites.help // {root = staticSites.help.rootPath;};});
  assert fails (declare {http.staticSites.help = {inherit (declared.http.staticSites.help) file;};});
  assert pkgs.lib.hasInfix "proxy_set_header X-Forwarded-Host mail.example.test;" mailConfig;
  assert builtins.all (pkgs.lib.hasInfix "proxy_pass http://[fd42::62]:4180;") [httpConfig mailConfig];
  assert fails (nginx.redirectVhostsFromDeclarations base (pkgs.lib.recursiveUpdate declared.http.redirects {legacy.to.path = "/$host";}));
  assert declared.http.proxies.mail.edgeAuthClient == routes.inbox.edgeAuthClient;
  assert mailProxy.upstreamProtocol == "http" && mailProxy.useUpstreamCsp && mailProxy.upstreams == proxy.upstreams;
  assert mailProxy.authRequest.upstream == "[fd42::62]:4180" && mailProxy.authRequest.publicOrigin == "https://mail.example.test";
  assert map (call: [call.client call.service call.portName call.protocol]) (pkgs.lib.unique calls)
  == [
    ["app" "mail" "web" "tcp"]
    ["app" "mail" "smtp" "udp"]
    ["app" "mail" "smtp" "tcp"]
    ["native" "oauth2-proxy" "http" "tcp"]
  ];
  assert map (row: map (path: builtins.elemAt path 2) row.ingressPaths)
  (ab.stack.ingress.explainCalls declared (pkgs.lib.unique listenerCalls))
  == [
    ["mail" "inbox"]
    ["datagram"]
    ["relay" "unnamed"]
    ["mail" "auth" "inbox" "help"]
    []
  ];
  assert sources.mail.smtp.tcp == mixedSources.allowedClientCidrsFor "mail" "smtp" // {port = 10026;};
  assert sources.mail.smtp.udp
  == {
    port = 10026;
    ipv4 = [];
    ipv6 = ["fd42::/64"];
  };
  assert pkgs.lib.splitString "\n" (inputRules "mail")
  == [
    "ip saddr 10.10.30.62/32 tcp dport 10026 accept"
    "ip6 saddr fd42::/64 tcp dport 10026 accept"
    "ip6 saddr fd42::/64 udp dport 10026 accept"
    "ip6 saddr fd42::/64 tcp dport 8443 accept"
  ];
  assert inputRules "native" == "";
  assert fails (base.clientSourcesForCalls (calls ++ [(smtpCall "denied")]));
  assert fails (declare {http.proxies.mail = mail // {upstream.role = "proxy";};});
  assert fails (declare {http.routes.auth = auth // {client = "app";};});
  assert fails (declare {http.proxies.mail = mail // {edgeAuthClient = "native";};});
  assert fails (declare {http.proxies.mail = protectedMail // {edgeAuthClient = "app";};});
  assert fails (declare {stream.proxies.relay = mail // {client = "native";};});
  assert fails (declare {stream.proxies.relay = mail // {listenPort = 0;};});
  assert fails (declare {stream.proxies.relay = mail // {portOnly = true;};});
  assert fails (declare {
    stream.proxies.datagram =
      mail
      // {
        protocol = "udp";
        timeout = "submission";
      };
  });
  assert proxy.upstreams == ["10.10.30.60:8443"] && proxy.port == 443;
  assert (route {}).upstreams == ["host.containers.internal:8443"] && (route {}).upstreamTlsName == webmail.hostName;
  assert (route {client = null;}).upstreams == proxy.upstreams;
  assert fails (route {client = "denied";});
  assert fails (route {extra.upstreams = ["other:8443"];});
  assert (composer.mkEdgeAuth null).upstream == "host.containers.internal:4180";
  assert protected.upstreams == proxy.upstreams && protected.authRequest.clientMaxBodySize == "2m";
  assert protected.authRequest.upstream == "[fd42::62]:4180";
  assert declaredInbox.useUpstreamCsp && declaredInbox.useUpstreamReferrer && declaredInbox.rateLimit == nginx.rateLimitProfiles.web;
  assert pkgs.lib.hasInfix "location ^~ /inbox/" inboxConfig && pkgs.lib.hasInfix "server 10.10.30.60:8443;" inboxConfig;
  assert inboxProxy.upstreams == declaredInbox.upstreams && inboxProxy.upstreamCaCertificate == declaredInbox.upstreamCaCertificate;
  assert builtins.all (directive: pkgs.lib.hasInfix directive inboxConfig) [
    "proxy_pass https://mail;"
    "proxy_pass https://inbox;"
    "return 307 /inbox/$is_args$args;"
    "rewrite ^/inbox/(.*)$ /v2/$1 break;"
    "proxy_redirect ~^http://old[.]example[.]test([/?#].*)?$ https://mail.example.test$1;"
    "proxy_redirect ~^(/(?!/).*)$ https://mail.example.test/inbox/;"
    "proxy_set_header Host mail.example.test;"
    "proxy_ssl_name mail.example.test;"
    "proxy_ssl_verify on;"
    "proxy_ssl_trusted_certificate /etc/ssl/certs/ca-certificates.crt;"
  ];
  assert (composer.mkDeclaredServiceRoute (routes.inbox // {upstreamPath = "/";})).prependPath == null;
  assert fails (composer.mkDeclaredServiceRoute (routes.inbox // {upstreamPath = "/v2/../$host";}));
  assert fails (composer.mkDeclaredServiceRoute (pkgs.lib.recursiveUpdate routes.inbox {upstream.tlsName = null;}));
  assert pkgs.lib.hasInfix "auth_request /oauth2/auth;" inboxConfig && pkgs.lib.hasInfix "proxy_pass http://[fd42::62]:4180;" inboxConfig;
  assert pkgs.lib.hasInfix "no-cache, private" inboxConfig && inboxProxy.responseHeaders == declaredInbox.responseHeaders;
  assert inboxProxy.authRequest.clientMaxBodySize == "16m" && declaredInbox.authRequest == inboxProxy.authRequest;
  assert pkgs.lib.hasInfix "client_max_body_size 2m;" inboxConfig && pkgs.lib.hasInfix "client_max_body_size 16m;" inboxConfig;
  assert pkgs.lib.hasInfix "proxy_request_buffering off;" inboxConfig && pkgs.lib.hasInfix "proxy_buffering off;" inboxConfig;
  assert !(inboxProxy ? proxyBuffering) && !(declaredInbox ? proxyRequestBuffering);
  assert inboxProxy.proxyReadTimeout == "30s" && inboxProxy.proxySendTimeout == "30s";
  assert pkgs.lib.hasInfix "proxy_read_timeout 90s;" inboxConfig && pkgs.lib.hasInfix "proxy_send_timeout 10s;" inboxConfig;
  assert pkgs.lib.hasInfix "proxy_buffer_size 8k;" inboxConfig;
  assert fails (composer.mkDeclaredServiceRoute (routes.inbox // {responseHeaderBufferSize = "$host";}));
  assert pkgs.lib.hasInfix "return 308 /inbox/$is_args$args;" inboxConfig;
  assert pkgs.lib.hasInfix "access_log off;" inboxConfig && pkgs.lib.hasInfix "error_log /dev/null;" inboxConfig;
  assert pkgs.lib.hasInfix "return 308 https://old.example.test/$is_args$args;" (nginx.renderer.http {ingress = rootTo "legacy";});
  assert fails (rootTo "mail");
  assert fails (declaredMail {path = "//outside.example.test";});
  # An explicit callback isn't a service route.
  assert fails (nginx.ingressFromDeclarations ipv6 declared);
  assert fails (nginx.ingressFromDeclarations ipv6 (declare {
    http.proxies.mail = protectedMail;
    http.routes.mail = inboxRoute;
  }));
  assert publicStatus.upstreams == declaredInbox.upstreams && !(publicStatus ? authRequest);
  assert pkgs.lib.hasInfix "location = /status/ {" inboxConfig && !pkgs.lib.hasInfix "location ^~ /status/" inboxConfig;
  assert fails (composer.mkDeclaredServiceRoute (routes.inbox
    // {
      match = {
        kind = "exact";
        pattern = "/status/";
      };
    }));
  assert fails (composer.mkDeclaredServiceRoute (routes.inbox // {logout = {};}));
  assert fails ((composer.withEdgeAuthClient "app").mkDeclaredServiceRoute routes.inbox);
  assert ((composer.withEdgeAuthClient routes.auth.edgeAuthClient).mkOauth2ProxyRoute callback).upstreams == [protected.authRequest.upstream];
  assert fails ((composer.withEdgeAuthClient "app").mkEdgeAuth null);
  assert fails (edge.mkEdgeProtectedRoute (inbox // {timeout.authRequest = null;}));
  assert fails (edge.mkOauth2ProxyRoute (callback // {extra.upstreams = ["other:4180"];}));
  assert (logout {}).mail.upstreams == ["host.containers.internal:8443"];
  assert (logout {}).mail.errorRedirects
  == [
    {
      status = 401;
      target = "https://mail.example.test/signed-out";
    }
  ];
  assert fails (logout {client = "denied";});
  assert fails (logout {upstreams = ["other:8443"];});
  assert backend "app" == published // {inherit (proxy) upstreams;};
  assert fails (backend "denied");
  assert (endpoint differentAddress "app").host == "10.10.30.60";
  assert cidrs differentAddress == ["10.10.30.62/32"];
  assert (endpoint differentProject "app").host == "10.10.30.60";
  assert cidrs differentProject == ["10.10.30.60/32"];
  assert (endpoint coldClient "app").host == "10.10.30.60";
  assert cidrs coldClient == ["10.10.31.62/32" "10.10.30.62/32"];
  assert fails (endpoint base "denied");
  assert fails (base.clientSourceCidrForService (smtpClient "denied"));
  assert fails (endpoint noPolicy "app");
  assert cidrs noPolicy == [];
  assert fails (cidrs unknownClient);
  assert fails (cidrs ipv6);
  assert fails (cidrs mixedSources);
  assert ipv6.clientSourceCidrForService (smtpClient "app") == "fd42::62/128";
  assert ipv6.allowedClientCidrsFor "mail" "smtp"
  == {
    ipv4 = [];
    ipv6 = ["fd42::62/128"];
  };
  assert mixedSources.allowedClientCidrsFor "mail" "smtp"
  == {
    ipv4 = ["10.10.30.62/32"];
    ipv6 = ["fd42::/64"];
  };
    pkgs.runCommand "service-client-endpoints-test" {} ''
      touch "$out"
    ''
