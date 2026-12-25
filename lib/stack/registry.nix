{
  ingressDeclarations,
  mkBase,
  validation,
}: let
  inherit (validation) hostPort isDnsName toLower;
  inherit (validation.mk "stack registry") fail mergeUniqueAttrs require requireOnly uniqueStrings;
in rec {
  finalizeStack = import ./finalize.nix {validation = validation;};
  fromCatalog = catalog: {publicDomains, ...}: let
    domain = publicDomains.primary.name;
    subDomain = label: "${label}.${domain}";
    scope = {inherit domain subDomain domains;};
    declarations =
      if builtins.isFunction catalog
      then catalog (builtins.intersectAttrs (builtins.functionArgs catalog) scope)
      else catalog;

    normalizeGroup = expand: group: hosts: let
      normalize = host: let
        name = expand host;
      in
        assert require (builtins.isString host && isDnsName name) "${group} contains an invalid DNS hostname"; toLower name;
    in
      assert require (builtins.isList hosts && hosts != []) "${group} must contain at least one hostname"; map normalize hosts;
    absoluteGroup = normalizeGroup (host: host);
    relativeGroup = normalizeGroup (host:
      if host == "@"
      then domain
      else subDomain host);
    secondary = builtins.mapAttrs (_: record: [record.name]) (builtins.removeAttrs publicDomains ["primary"]);
    groups = mergeUniqueAttrs "hostname groups" [
      (builtins.mapAttrs relativeGroup (declarations.hostnameGroups or {}))
      (builtins.mapAttrs absoluteGroup (declarations.domains or {}))
      (builtins.mapAttrs absoluteGroup secondary)
    ];
    domains = builtins.seq (uniqueStrings "hostnames" (builtins.concatLists (builtins.attrValues groups))) groups;

    selectGroup = hosts: let
      group = absoluteGroup "tunnelDomains" hosts;
    in
      assert require (builtins.elem group (builtins.attrValues domains)) "tunnelDomains expects a registered hostname group: ${builtins.toJSON group}"; group;
    selectedGroups = map selectGroup declarations.tunnelDomains;
  in
    assert requireOnly ["roles" "services" "limits" "hostnameGroups" "domains" "tunnelDomainNames" "tunnelDomains"] declarations "catalog";
    assert require (!(declarations ? tunnelDomains && declarations ? tunnelDomainNames)) "select either tunnelDomains or tunnelDomainNames"; {
      inherit (declarations) roles services limits;
      domains = domains;
      tunnelDomains =
        if declarations ? tunnelDomains
        then
          assert require (builtins.isList declarations.tunnelDomains) "tunnelDomains must be a list of hostname groups";
            builtins.seq (uniqueStrings "tunnelDomains" (map builtins.head selectedGroups)) selectedGroups
        else map (name: domains.${name} or (fail "tunnelDomainNames references unknown hostname group ${name}")) (uniqueStrings "tunnelDomainNames" (declarations.tunnelDomainNames or []));
    };

  mkRoles = roles: builtins.mapAttrs (name: role: role // {inherit name;}) roles;

  mkDomains = domains: builtins.mapAttrs (name: hosts: {inherit name hosts;}) domains;

  hostsByDomain = domains: builtins.mapAttrs (_: domain: domain.hosts) domains;

  resolveExtraServices = extraServiceSpecs: args:
    if builtins.isFunction extraServiceSpecs
    then extraServiceSpecs args
    else extraServiceSpecs;

  mergeRoleServices = services: extraServices:
    builtins.mapAttrs (
      roleName: _:
        (services.${roleName} or {})
        // (extraServices.${roleName} or {})
    ) (services // extraServices);

  normalizeService = role: spec:
    builtins.removeAttrs spec ["domain"]
    // {
      role = role.name;
    }
    // (
      if spec ? domain
      then {
        domain =
          if builtins.isString spec.domain
          then spec.domain
          else spec.domain.name;
      }
      else {}
    );

  normalizeServices = roles: servicesByRole:
    mergeUniqueAttrs "service names" (
      builtins.attrValues (
        builtins.mapAttrs (
          roleName: specs:
            builtins.mapAttrs (_: normalizeService roles.${roleName}) specs
        )
        servicesByRole
      )
    );

  resolveDomainRef = domains: ref:
    if builtins.isString ref
    then domains.${ref} or {hosts = [ref];}
    else if builtins.isList ref
    then {hosts = ref;}
    else ref;

  resolveDomainRefs = domains: refs: map (resolveDomainRef domains) refs;

  tunnelHosts = tunnelDomains: builtins.concatLists (map (domain: domain.hosts) tunnelDomains);

  roleHosts = roles: builtins.mapAttrs (_: role: role.host) roles;

  roleOctets = roles: builtins.mapAttrs (_: role: role.octet) roles;

  roleEndpoints = roles:
    builtins.mapAttrs (_: role: role.endpoint or {}) roles;

  recursiveMerge = base: overrides:
    builtins.mapAttrs (
      name: value:
        if
          builtins.hasAttr name base
          && builtins.hasAttr name overrides
          && builtins.isAttrs base.${name}
          && builtins.isAttrs overrides.${name}
        then recursiveMerge base.${name} overrides.${name}
        else value
    ) (base // overrides);

  mkEndpointGroupStack = {
    stack,
    serviceRegistry,
    includePlacements ? true,
    constructor,
    constructorArgs,
    inactiveOverrides ? _endpointGroup: {},
  }:
    finalizeStack {
      stack = stack;
      placements =
        if includePlacements
        then
          serviceRegistry.mkPlacements {
            activePlacement = stack;
            mkPlacement = overrides:
              constructor (
                constructorArgs
                // overrides
                // {includePlacements = false;}
              );
            inactiveOverrides = inactiveOverrides;
          }
        else null;
    };

  mkStackRegistry = args @ {
    constructor,
    stackName,
    org,
    env,
    activeEndpointGroup,
    localEndpointGroup ? activeEndpointGroup,
    endpointGroups,
    secretNamespace,
    secretScope ? null,
    domain,
    resolvedPublicDomains ? null,
    internalDomain,
    enableExternalConnectors,
    tunnels,
    dnsEndpointGroups ? builtins.attrNames endpointGroups,
    dnsRouteDomains ? ["~${internalDomain}" "~${domain}"],
    includePlacements ? true,
    extraRoles ? {},
    extraDomains ? {},
    extraServiceSpecs ? {},
    extraTunnelDomains ? [],
    ingress ? {},
    roles,
    domains,
    services,
    tunnelDomains,
    limits,
    trustedCidrs,
    splitHorizonRole ? "proxy",
    stackBaseArgs,
    inactiveEndpointGroupOverrides ? _endpointGroup: {},
  }: let
    resolvedRoles = mkRoles (roles // extraRoles);
    domainGroups = domains // extraDomains;
    protected = import ./protected-ingress.nix {
      inherit validation domain;
      existingDomains = domainGroups;
      services = (ingress.protectedServices or {}).${localEndpointGroup} or {};
    };
    resolvedDomains = mkDomains (domainGroups // protected.domains);
    extraServices = resolveExtraServices extraServiceSpecs {
      domains = resolvedDomains;
      roles = resolvedRoles;
    };
    serviceSpecs = normalizeServices resolvedRoles (mergeRoleServices services extraServices);
    resolvedTunnelDomains = resolveDomainRefs resolvedDomains (tunnelDomains ++ extraTunnelDomains ++ builtins.attrNames protected.domains);
    desiredTunnelHosts = tunnelHosts resolvedTunnelDomains;
    edgeTlsDomainNames = ingress.edgeTlsDomainNames or [];
    resolvedIngress = ingressDeclarations {
      inherit serviceRegistry;
      declarations = let
        base = ingress.declarations or {};
      in
        (
          if builtins.isList base
          then base
          else [base]
        )
        ++ [{http.proxies = protected.proxies;}];
    };
    desiredIngress = {
      protectedHosts = builtins.concatLists (builtins.attrValues protected.domains);
      edgeTls.hosts = builtins.concatLists (map (name: resolvedDomains.${name}.hosts) edgeTlsDomainNames);
      internalTls.clientCidrs = serviceRegistry.dns.trustedCidrsByFamily;
      declarations = resolvedIngress;
    };

    serviceRegistry = mkServiceRegistry {
      inherit
        activeEndpointGroup
        endpointGroups
        limits
        localEndpointGroup
        serviceSpecs
        ;
      domains = resolvedDomains;
      tunnelDomains = resolvedTunnelDomains;
      dnsEndpointGroups = dnsEndpointGroups;
      dnsRouteDomains = dnsRouteDomains;
      internalDomain = internalDomain;
      roleHosts = roleHosts resolvedRoles;
      roleOctets = roleOctets resolvedRoles;
      roleEndpoints = roleEndpoints resolvedRoles;
      splitHorizonRole = splitHorizonRole;
      trustedCidrs = trustedCidrs;
    };

    withServiceRoles = roleOverrides: let
      unknownServices = builtins.filter (name: !(builtins.hasAttr name serviceSpecs)) (builtins.attrNames roleOverrides);
      unknownRoles = builtins.filter (role: !(builtins.hasAttr role resolvedRoles)) (builtins.attrValues roleOverrides);
      remappedServices =
        builtins.mapAttrs (
          name: spec:
            spec
            // {
              role = roleOverrides.${name} or spec.role;
            }
        )
        serviceSpecs;
      servicesByRole =
        builtins.mapAttrs (
          role: _:
            builtins.listToAttrs (
              map (
                name: {
                  inherit name;
                  value = builtins.removeAttrs remappedServices.${name} ["role"];
                }
              ) (builtins.filter (name: remappedServices.${name}.role == role) (builtins.attrNames remappedServices))
            )
        )
        resolvedRoles;
    in
      if unknownServices != []
      then throw "Unknown service role override(s): ${builtins.concatStringsSep ", " unknownServices}"
      else if unknownRoles != []
      then throw "Unknown target service role(s): ${builtins.concatStringsSep ", " unknownRoles}"
      else constructor {services = servicesByRole;};

    base = mkBase (stackBaseArgs
      // {
        stackName = stackName;
        org = org;
        env = env;
        defaultMailDomain = stackBaseArgs.defaultMailDomain or domain;
        publicDomain = domain;
        internalDomain = internalDomain;
        secretNamespace = secretNamespace;
        secretScope = secretScope;
      });

    stack =
      base
      // {
        inherit serviceRegistry withServiceRoles;
        publicDomains =
          if resolvedPublicDomains == null
          then base.publicDomains
          else assert resolvedPublicDomains.primary.name or null == domain || throw "resolved primary public domain must match the stack domain"; resolvedPublicDomains;
        network.externalConnectors = enableExternalConnectors;
        ingress = desiredIngress;
        tunnels = tunnels // {hosts = desiredTunnelHosts;};
      };
    registryOnlyArgs = [
      "constructor"
      "roles"
      "domains"
      "services"
      "tunnelDomains"
      "limits"
      "trustedCidrs"
      "splitHorizonRole"
      "stackBaseArgs"
      "inactiveEndpointGroupOverrides"
      "org"
    ];
    constructorArgs = builtins.removeAttrs args registryOnlyArgs;
  in
    mkEndpointGroupStack {
      stack = stack;
      serviceRegistry = serviceRegistry;
      includePlacements = includePlacements;
      constructor = constructor;
      constructorArgs = constructorArgs;
      inactiveOverrides = endpointGroup: let
        endpointGroupData = endpointGroups.${endpointGroup};
      in
        {
          activeEndpointGroup = endpointGroupData.activeEndpointGroup or activeEndpointGroup;
          enableExternalConnectors = endpointGroupData.enableExternalConnectors or false;
          tunnels = recursiveMerge tunnels (endpointGroupData.tunnels or {});
        }
        // (inactiveEndpointGroupOverrides endpointGroup);
    };

  mkServiceRegistry = {
    endpointGroups,
    activeEndpointGroup ? "live",
    localEndpointGroup ? activeEndpointGroup,
    dnsEndpointGroups ? builtins.attrNames endpointGroups,
    dnsRouteDomains,
    internalDomain,
    limits ? {},
    loopbackCidrs ? ["127.0.0.0/8" "::1/128"],
    domains ? {},
    tunnelDomains ? builtins.attrValues domains,
    roleHosts,
    roleOctets,
    roleEndpoints ? {},
    serviceSpecs ? {},
    splitHorizonRole ? "proxy",
    trustedCidrs ? [],
  }: let
    isIpv6 = address: builtins.match ".*:.*" address != null;
    cidrsByFamily = cidrs: {
      ipv4 = builtins.filter (cidr: !isIpv6 cidr) cidrs;
      ipv6 = builtins.filter isIpv6 cidrs;
    };
    loopbackCidrsByFamily = cidrsByFamily loopbackCidrs;
    trustedCidrsByFamily = cidrsByFamily trustedCidrs;
    trustedCidrsWithLoopback = loopbackCidrs ++ trustedCidrs;
    trustedCidrsWithLoopbackByFamily = cidrsByFamily trustedCidrsWithLoopback;
    filterAttrs = predicate: attrs:
      builtins.listToAttrs (
        builtins.concatMap (
          name:
            if predicate name attrs.${name}
            then [
              {
                inherit name;
                value = attrs.${name};
              }
            ]
            else []
        ) (builtins.attrNames attrs)
      );
    hostMap = hostsByDomain domains;
    resolvedTunnelHosts = tunnelHosts tunnelDomains;
    endpointGroupFor = group: builtins.removeAttrs endpointGroups.${group} ["activeEndpointGroup" "enableExternalConnectors" "memberRoles" "reservations" "roles" "tunnels"];
    hasExplicitRoleEndpoint = role:
      builtins.hasAttr role roleEndpoints
      && builtins.attrNames roleEndpoints.${role} != [];
    roleBelongsToGroup = role: group:
      hasExplicitRoleEndpoint role
      || !(endpointGroups.${group} ? memberRoles)
      || builtins.hasAttr role endpointGroups.${group}.roles;
    endpointSpecFor = role: group: let
      member = endpointGroups.${group}.roles.${role} or {};
      overrides = roleEndpoints.${role} or {};
    in
      assert !(member ? fabric)
      || builtins.intersectAttrs member overrides == builtins.intersectAttrs overrides member
      || throw "Endpoint ${role} conflicts with its assignment on ${member.fabric}";
        endpointGroupFor group // member // overrides;

    mkEndpoint = group: spec: {
      project = spec.project;
      host = spec.host or roleHosts.${spec.role};
      address = spec.address or "10.10.${toString spec.subnetOctet}.${toString roleOctets.${spec.role}}";
      weight = spec.weight;
      nodeLabel = spec.nodeLabel or group;
    };

    mkRole = role: {
      host = roleHosts.${role};
      internalName = "${role}.${internalDomain}";
      endpoints =
        builtins.mapAttrs
        (
          group: _spec: [
            (mkEndpoint group ((endpointSpecFor role group) // {role = role;}))
          ]
        )
        (filterAttrs (group: _spec: roleBelongsToGroup role group) endpointGroups);
    };

    roles = builtins.mapAttrs (role: _host: mkRole role) roleHosts;
    endpointForGroup = role: group: builtins.head roles.${role}.endpoints.${group};
    activeEndpoint = role: endpointForGroup role activeEndpointGroup;
    localEndpoint = role: endpointForGroup role localEndpointGroup;
    roleNames = builtins.attrNames roleHosts;
    roleDnsRecords =
      map
      (role: {
        name = roles.${role}.internalName;
        address = (activeEndpoint role).address;
        kind = "service";
      })
      roleNames;
    endpointDnsRecords =
      builtins.concatLists
      (map
        (
          role:
            builtins.concatLists
            (map
              (
                group:
                  map
                  (endpoint: {
                    name = "${endpoint.host}.${endpoint.nodeLabel}.${internalDomain}";
                    address = endpoint.address;
                    kind = "node";
                    role = role;
                    endpointGroup = group;
                  })
                  roles.${role}.endpoints.${group}
              )
              (builtins.filter (
                  group: builtins.hasAttr group roles.${role}.endpoints
                )
                dnsEndpointGroups))
        )
        roleNames);
    tunnelDnsRecords =
      map
      (name: {
        name = name;
        address = (activeEndpoint splitHorizonRole).address;
        kind = "split-horizon-domain";
      })
      resolvedTunnelHosts;
    dnsRecords = roleDnsRecords ++ endpointDnsRecords ++ tunnelDnsRecords;
    dnsHostsLines = map (record: "${record.address} ${record.name}") dnsRecords;
    activeResolverAddress = (activeEndpoint splitHorizonRole).address;
    localResolverAddress = (localEndpoint splitHorizonRole).address;
    localContainer = client: service:
      serviceRegistry.servicesShareHost client service && (serviceRegistry.serviceFor client) ? podmanSubnet;
    requireClient = {
      client,
      service,
      portName,
    }:
      builtins.elem client (serviceRegistry.allowedClientsFor service portName)
      || throw "Service '${client}' is not allowed to call '${service}.${portName}'";
    sourceCidr = client: service: let
      address = serviceRegistry.ipForService client;
    in
      if localContainer client service
      then (serviceRegistry.serviceFor client).podmanSubnet
      else if isIpv6 address
      then "${address}/128"
      else "${address}/32";
    clientCidrs = {
      service,
      portName,
      clients ? serviceRegistry.allowedClientsFor service portName,
      ipv4Only ? false,
    }:
      builtins.foldl' (cidrs: client: let
        cidr = sourceCidr client service;
      in
        if ipv4Only && isIpv6 cidr
        then throw "Service '${service}.${portName}' requires an IPv4 source for '${client}'"
        else if builtins.elem cidr cidrs
        then cidrs
        else cidrs ++ [cidr]) []
      clients;
    serviceRegistry = {
      roles = roles;
      endpointGroups = endpointGroups;
      activeEndpointGroup = activeEndpointGroup;
      localEndpointGroup = localEndpointGroup;
      services = serviceSpecs;
      limits = limits;
      domains = hostMap;
      domainFor = group: builtins.head hostMap.${group};
      addressFor = role: (activeEndpoint role).address;
      endpointFor = activeEndpoint;
      localEndpointFor = localEndpoint;
      endpointForGroup = endpointForGroup;
      # Placement authority sees role/group identity, never a client address.
      hostIdentityForGroup = role: group: let
        spec = endpointSpecFor role group;
      in
        assert require (roleBelongsToGroup role group) "role ${role} is not in placement ${group}"; {
          host = spec.host or roleHosts.${role};
          fabric = spec.fabric or null;
          inherit role group;
        };
      mkPlacements = {
        activePlacement,
        mkPlacement,
        inactiveOverrides ? _endpointGroup: {},
      }:
        builtins.mapAttrs (
          endpointGroup: _endpointSpec:
            if endpointGroup == activeEndpointGroup
            then activePlacement
            else
              mkPlacement (
                (inactiveOverrides endpointGroup)
                // {localEndpointGroup = endpointGroup;}
              )
        )
        endpointGroups;
      upstreamFor = role: port: hostPort (serviceRegistry.addressFor role) port;
      upstreamsFor = role: port: [(serviceRegistry.upstreamFor role port)];
      serviceFor = service: serviceRegistry.services.${service};
      roleForService = service: (serviceRegistry.serviceFor service).role;
      placementForService = service: (serviceRegistry.serviceFor service).placement or activeEndpointGroup;
      endpointForService = service: let
        spec = serviceRegistry.serviceFor service;
      in
        endpointForGroup spec.role (spec.placement or activeEndpointGroup);
      ipForService = service: (serviceRegistry.endpointForService service).address;
      servicesShareHost = client: service: let
        caller = serviceRegistry.endpointForService client;
        target = serviceRegistry.endpointForService service;
      in
        caller.project
        == target.project
        && caller.host == target.host
        && caller.address == target.address;
      # Named-port access policy owns both client routing and firewall sources.
      allowedClientsFor = service: portName: let
        clients = (serviceRegistry.portSpecFor service portName).allowedServices or [];
        unknown = builtins.filter (client: !(builtins.hasAttr client serviceSpecs)) clients;
      in
        if unknown != []
        then throw "Unknown client(s) for '${service}.${portName}': ${builtins.concatStringsSep ", " unknown}"
        else clients;
      clientEndpointForService = args @ {
        client,
        service,
        portName,
      }:
        assert requireClient args; {
          host =
            if localContainer client service
            then "host.containers.internal"
            else serviceRegistry.ipForService service;
          port = serviceRegistry.portFor service portName;
        };
      clientSourceCidrForService = args:
        assert requireClient args; sourceCidr args.client args.service;
      clientSourcesForCalls = let
        # Check every caller before grouping by listener or merging addresses.
        checkedService = {
          client,
          service,
          portName,
          protocol,
        }:
          assert requireClient {inherit client service portName;};
          assert require (builtins.elem protocol ["tcp" "udp"]) "call to ${service}.${portName} requires tcp or udp"; service;
        group = key: project: calls: builtins.mapAttrs project (builtins.groupBy key calls);
        sources = service: portName: _: calls: let
          cidrs = clientCidrs {
            inherit service portName;
            clients = builtins.catAttrs "client" calls;
          };
        in
          cidrsByFamily cidrs // {port = serviceRegistry.portFor service portName;};
      in
        group checkedService (service:
          group (call: call.portName) (portName:
            group (call: call.protocol) (sources service portName)));
      allowedClientCidrsFor = service: portName: let
        cidrs = clientCidrs {inherit service portName;};
      in
        builtins.seq cidrs (cidrsByFamily cidrs);
      allowedClientIpv4CidrsFor = service: portName:
        clientCidrs {
          inherit service portName;
          ipv4Only = true;
        };
      portSpecFor = service: portName: (serviceRegistry.serviceFor service).ports.${portName};
      portFor = service: portName: (serviceRegistry.portSpecFor service portName).port;
      upstreamForService = service: portName: hostPort (serviceRegistry.ipForService service) (serviceRegistry.portFor service portName);
      upstreamsForService = service: portName: [(serviceRegistry.upstreamForService service portName)];
      upstreamForClient = args: let
        endpoint = serviceRegistry.clientEndpointForService args;
      in
        hostPort endpoint.host endpoint.port;
      # Private URLs follow the service placement and named host port.
      urlPrivateFor = scheme: service: portName: "${scheme}://${serviceRegistry.upstreamForService service portName}";
      urlPrivateForClient = scheme: args: "${scheme}://${serviceRegistry.upstreamForClient args}";
      # Public URLs target the service's external domain and the default HTTPS port.
      urlPublicFor = service: "https://${serviceRegistry.domainFor (serviceRegistry.serviceFor service).domain}";
      dns = {
        inherit activeResolverAddress localResolverAddress;
        resolverAddress = activeResolverAddress;
        routeDomains = dnsRouteDomains;
        loopbackCidrs = loopbackCidrs;
        trustedCidrs = trustedCidrs;
        inherit loopbackCidrsByFamily trustedCidrsByFamily trustedCidrsWithLoopback trustedCidrsWithLoopbackByFamily;
        records = dnsRecords;
        hostsLines = dnsHostsLines;
        hostsText = builtins.concatStringsSep "\n" dnsHostsLines;
      };
    };
  in
    serviceRegistry;
}
