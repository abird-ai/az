{pkgs}: let
  stackComponent = import ../. {core = import ../../core;};
  mkContract = stackComponent.fabric.contract;
  mkFabricStack = stackComponent.fabric.mk;
  minimalContract = {
    addressSpaces = {
      ipv4 = "10.20.0.0/16";
      ipv6 = "fd42:20::/48";
    };
    enabledFamilies = ["ipv4" "ipv6"];
    preferredServiceFamily = "ipv4";
    roles.app = {
      addressId = "20";
      host = "app";
    };
    fabrics.app = {
      kind = "bridge";
      project = "app";
      prefixes = {
        ipv4 = "10.20.1.0/24";
        ipv6 = "fd42:20:0:1::/64";
      };
      memberRoles = ["app"];
      reservations = {};
    };
  };
  invalidFamilies = builtins.tryEval (mkContract (
    minimalContract
    // {addressSpaces.ipv6 = null;}
  ));
  duplicatePrefixes = builtins.tryEval (mkContract (
    minimalContract
    // {
      fabrics = minimalContract.fabrics // {copy = minimalContract.fabrics.app // {project = "copy";};};
    }
  ));
  conflictingReservationRole = builtins.tryEval (mkContract (
    minimalContract
    // {
      fabrics.app =
        minimalContract.fabrics.app
        // {
          reservations.duplicate = {
            addressId = "21";
            host = "other-app";
            role = "app";
          };
        };
    }
  ));
  minimalDefinitions.app = {
    stackName = "app";
    activeEndpointGroup = "live";
    network.subnetId = 1;
    instances.app = {};
    endpointGroups.live = {};
  };
  minimalRegistryFor = _definition: {
    roles.app = {
      host = "app";
      octet = 20;
    };
  };
  invalidMemberExclusion =
    builtins.tryEval
    (mkFabricStack {
      addressBases = {
        ipv4 = "10.20";
        ipv6 = "fd42:20:20";
      };
      definitions.app =
        minimalDefinitions.app
        // {
          network = minimalDefinitions.app.network // {members.exclude = ["missing"];};
        };
      registryFor = minimalRegistryFor;
    }).contract.validation;
  duplicateFabricName =
    builtins.tryEval
    (mkFabricStack {
      addressBases = {
        ipv4 = "10.20";
        ipv6 = "fd42:20:20";
      };
      definitions =
        minimalDefinitions
        // {
          copy =
            minimalDefinitions.app
            // {
              stackName = "copy";
              network = {
                name = "app";
                subnetId = 2;
              };
            };
        };
      registryFor = minimalRegistryFor;
    }).contract.validation;
  invalidAddressBase =
    builtins.tryEval
    (mkFabricStack {
      addressBases = {
        ipv4 = "10.999";
        ipv6 = "fd42:20:20";
      };
      definitions = minimalDefinitions;
      registryFor = minimalRegistryFor;
    }).contract.validation;
  invalidAccessPort = builtins.tryEval (mkContract (
    minimalContract
    // {
      access = [
        {
          id = "invalid-port";
          from.fabrics = ["app"];
          to.fabric = "app";
          tcp = [0];
        }
      ];
    }
  ));
  definitions = {
    app = {
      stackName = "app";
      activeEndpointGroup = "live";
      network = {
        subnetId = 1;
        priority = 10;
      };
      instances.app = {};
      endpointGroups = {
        live = {weight = 100;};
        cold = {
          weight = 0;
          network = {
            subnetId = 2;
            kind = "routed";
            routerHost = "test-router";
            members.exclude = ["app"];
            reservations.spare = {
              addressId = 21;
              role = "app";
              host = "spare-app";
            };
          };
        };
      };
      dependencies = {};
      access.self = {
        from = {
          endpointGroups = ["live" "cold"];
          role = "app";
        };
        to = {
          stack = "app";
          role = "app";
        };
        tcp = [443];
      };
      access.whole = {
        from.role = "app";
        to = {
          stack = "app";
          endpointGroup = "cold";
        };
        tcp = [22];
      };
    };
  };
  fabricStack = mkFabricStack {
    addressBases = {
      ipv4 = "10.20";
      ipv6 = "fd42:20:20";
    };
    inherit definitions;
    registryFor = _definition: {
      roles =
        (minimalRegistryFor {}).roles
        // {
          unassigned = {
            host = "unassigned";
            octet = 30;
          };
        };
    };
  };
  splitDefinition = pkgs.lib.recursiveUpdate definitions.app {
    endpointGroups.cold.network.reservations.metrics.addressId = 22;
    access.self.udp = [8443];
    # An unused segment can be routed before placing any member on it.
    network.segments.west.subnetId = 4;
    access.admin = {
      from = {};
      to = {
        stack = "app";
        segment = "east";
      };
      tcp = [8443];
    };
    network.segments.east = {
      subnetId = 3;
      project = "prod";
      roles = ["app"];
    };
  };
  splitArgs = {
    addressBases = {
      ipv4 = "10.20";
      ipv6 = "fd42:20:20";
    };
    definitions.app = splitDefinition;
    registryFor = minimalRegistryFor;
  };
  split = mkFabricStack splitArgs;
  splitGroups = split.endpointGroupsFor splitDefinition;
  splitApp = splitGroups.live.roles.app;
  serviceRegistry = stackComponent.registry.mkServiceRegistry {
    endpointGroups = splitGroups;
    dnsRouteDomains = [];
    internalDomain = "app.test";
    roleHosts.app = "app";
    roleOctets.app = 20;
    serviceSpecs = {
      standby = {
        role = "app";
        placement = "cold";
        ports.ssh = {
          port = 22;
          allowedServices = ["web"];
        };
      };
      web = {
        role = "app";
        ports.https = {
          port = 443;
          allowedServices = ["standby" "web"];
        };
      };
    };
  };
  trace = client: service: portName: protocol:
    stackComponent.fabric.access.forService {
      inherit (split) contract;
      inherit serviceRegistry client service portName protocol;
    };
  webListener = protocol: {
    inherit serviceRegistry protocol;
    service = "web";
    portName = "https";
  };
  webAccess = protocol: stackComponent.fabric.access.forListener (webListener protocol // {inherit (split) contract;});
  https = webAccess "tcp";
  caller = {
    identity = "probe";
    policy = "private";
  };
  checkedGrant = client: service: portName: protocol:
    (stackComponent.deployment.listenerGrants {
      inherit serviceRegistry service portName;
      requireFabricAccess = {
        inherit (split) contract;
        inherit protocol;
      };
      grants."app/probe" = caller // {inherit client;};
    })."app/probe";
  v6Args = splitArgs // {addressBases = {inherit (splitArgs.addressBases) ipv6;};};
  v6Only = mkFabricStack v6Args;
  splitDependency = endpoint:
    split.resolveDependencyEndpoint {
      name = "app";
      definition = splitDefinition;
      declaration = {
        stack = "app";
        inherit endpoint;
      };
    };
  incus = import ../../runtime/incus/lib.nix {inherit (pkgs) lib;};
  app = {
    member = "app";
    machine = {};
    host = {};
  };
  primary = fabric: {
    inherit fabric;
    controller = "original";
    manager = "original-parent";
  };
  v6Host = overrides:
    (incus.projectFleet {
      targets.east = primary v6Only.contract.fabrics.east // overrides;
      instances = {inherit app;};
    }).hosts.app.target;
  targets = {
    base = primary split.contract.fabrics.app;
    east = {
      controller = "controller";
      manager = "parent";
      fabric = split.contract.fabrics.east;
    };
    cold = primary split.contract.fabrics.app-cold;
  };
  fleet = incus.projectFleet {
    inherit targets;
    instances = {
      inherit app;
      monitor = {
        reservation = "metrics";
        machine = {};
      };
      spare = {
        reservation = "spare";
        machine = {};
      };
    };
  };
  mirrored = addresses:
    targets
    // {
      mirror = primary (pkgs.lib.recursiveUpdate targets.east.fabric {
        members.app.addresses = addresses;
      });
    };
  mirrorConflict = addresses:
    !(builtins.tryEval (incus.projectFleet {
      targets = mirrored addresses;
      instances = {
        app = app // {target = "east";};
        other = app // {target = "mirror";};
      };
    })).success;
  policy = stackComponent.fabric.incus {inherit (pkgs) lib;};
  router = {
    contract = split.contract;
    defaultFabric = "app";
    routed = {
      east = "app";
      west = "app";
    };
  };
  attachments = policy.projectManagedFabrics router;
  routerPlan = policy.planManagedFabrics router;
  webOn = selected: protocol: webListener protocol // {router = selected;};
  planWeb = selected: protocol: policy.planListenerAccess (webOn selected protocol);
  webRules = selected: protocol: policy.forwardRulesForListener (webOn selected protocol);
  webPlan = planWeb router "tcp";
  withCold = pkgs.lib.recursiveUpdate router {routed.app-cold = "app";};
  webCall = client: builtins.removeAttrs (webListener "tcp") ["serviceRegistry"] // {inherit client;};
  standbyCall = webCall "standby";
  standbyAccess = protocol: contract:
    stackComponent.deployment.listenerAccess (webListener protocol
      // {
        inherit contract;
        grants."app/probe" = caller // {client = "standby";};
        grants."app/jobs" = caller // {client = "standby";};
      });
  standbyTcp = standbyAccess "tcp" split.contract;
  webTcpCalls = [standbyCall (webCall "web") standbyCall];
  webCalls = webTcpCalls ++ (standbyAccess "udp" null).clientCalls;
  callPlan = selected:
    policy.planCallAccess {
      inherit serviceRegistry;
      router = selected;
      calls = webCalls;
    };
  callRules = calls:
    policy.forwardRulesForCalls {
      router = withCold;
      inherit serviceRegistry calls;
    };
  routers = {
    core = builtins.removeAttrs router ["contract"];
    cold = builtins.removeAttrs withCold ["contract"];
  };
  route = args:
    policy.routeCalls ({
        inherit (split) contract;
        inherit serviceRegistry routers;
        calls = standbyTcp.clientCalls;
      }
      // args);
  across = route {calls = webCalls;};
  redundant = routers // {mirror = routers.cold;};
  ambiguousRoute = route {routers = redundant;};
  chosenRoute = route {
    routers = redundant;
    via.app-cold.east = "mirror";
  };
  mirrorPolicy = policy.mkManagedFabricPolicy chosenRoute.inputs.mirror;
  sshListener = {
    service = "standby";
    portName = "ssh";
    protocol = "tcp";
  };
  listeners = (route {calls = webTcpCalls ++ [(sshListener // {client = "web";})];}).listenerInputs;
  sshOnly = policy.mkManagedFabricPolicy ((policy.projectManagedFabrics withCold)
    // {
      forwardRules = policy.forwardRulesForListener (sshListener
        // {
          router = withCold;
          inherit serviceRegistry;
        });
    });
  sshRules = sshOnly.nftablesTable.incusManagedFabricPolicy.content;
  coverage = policy.guestsForAccess {
    inherit (split) contract;
    inherit (fleet) assignments;
  };
  admin = builtins.head routerPlan.access;
  detached = policy.planManagedFabrics (router // {routed = {};});
  managed = policy.mkManagedFabricPolicy attachments;
  disabledFamily = policy.mkManagedFabricPolicy (attachments // {enabledFamilies = ["ipv4"];});
  misspelled = policy.mkManagedFabricPolicy (attachments
    // {
      forwardRules = map (rule: (builtins.removeAttrs rule ["destination"]) // {destinaton = rule.destination;}) attachments.forwardRules;
    });
  malformedSubnet = policy.mkManagedFabricPolicy (pkgs.lib.recursiveUpdate attachments {
    routedFabrics.east.subnets.ipv6 = "fd42::1::20/64";
  });
  rules = managed.nftablesTable.incusManagedFabricPolicy.content;
  contract = fabricStack.contract;
  endpoints = fabricStack.endpointGroupsFor definitions.app;
  dependency = fabricStack.resolveDependencyEndpoint {
    declaration = {
      stack = "app";
      endpointGroup = "cold";
    };
    name = "app";
    definition = definitions.app;
  };
  projection = fabricStack.mkProjection {
    dependencyRoles = {};
    ownedRoles.app = {host = "app";};
    definition = definitions.app;
  };
  withAccess = rules:
    (mkFabricStack {
      addressBases = {
        ipv4 = "10.20";
        ipv6 = "fd42:20:20";
      };
      definitions.app = definitions.app // {access = rules;};
      registryFor = minimalRegistryFor;
    }).contract;
  groupedRule = {
    from = [
      {
        endpointGroup = "live";
        role = "app";
      }
      {
        endpointGroup = "cold";
        role = "app";
      }
    ];
    to = [
      {
        stack = "app";
        endpointGroups = ["live" "cold"];
      }
    ];
    tcp = [22];
    udp = [53];
  };
  grouped = withAccess {grouped = groupedRule;};
  explicit = withAccess (builtins.listToAttrs (builtins.concatMap (source:
    map (destination: {
      name = "${source}-${destination}";
      value = {
        from = {
          endpointGroups = [source];
          role = "app";
        };
        to = {
          stack = "app";
          endpointGroup = destination;
        };
        tcp = [22];
        udp = [53];
      };
    }) ["live" "cold"]) ["live" "cold"]));
  flows = c: builtins.sort builtins.lessThan (map (edge: builtins.toJSON (builtins.removeAttrs edge ["id" "logicalEdge"])) c.access);
  ids = c: builtins.sort builtins.lessThan (map (edge: edge.id) c.access);
  reordered = withAccess {
    grouped =
      groupedRule
      // {
        from = pkgs.lib.reverseList groupedRule.from;
        to = [
          {
            stack = "app";
            endpointGroups = ["cold" "live"];
          }
        ];
      };
  };
  rejectsRule = rule: !(builtins.tryEval (builtins.deepSeq (withAccess {bad = rule;}) true)).success;
in
  assert split.contract.fabrics.app.members == {};
  assert (incus.projectFleet {
    targets.base = primary contract.fabrics.app;
    instances = {inherit app;};
  }).assignments.app.target
  == "base";
  assert fleet.assignments.app.target == "east";
  assert fleet.assignments.spare.target == "cold";
  assert !(builtins.tryEval (incus.projectFleet {
    targets = mirrored {};
    instances = {inherit app;};
  })).success;
  # Either address can collide, regardless of the inventory family.
  assert mirrorConflict {ipv6 = "fd42:20:20:3::21";};
  assert mirrorConflict {
    ipv4 = "10.20.3.21";
    ipv6 = "FD42:0020:0020:0003:0000:0000:0000:0020";
  };
  assert splitApp.address == "10.20.3.20" && fleet.hosts.app.target == splitApp.address;
  assert (v6Only.endpointGroupsFor splitDefinition).live.roles.app.address == splitApp.addresses.ipv6;
  assert !(builtins.tryEval (mkFabricStack (v6Args // {preferredServiceFamily = "ipv4";})).contract).success;
  assert v6Host {} == splitApp.addresses.ipv6;
  assert !(builtins.tryEval (v6Host {family = "ipv4";})).success;
  assert fleet.managers.parent.prod.instances.app.network.ipv6
  == {
    address = "fd42:20:20:3::20";
    filtering = true;
  };
  assert fleet.hosts.app.resourceId == "prod.app";
  assert (splitDependency {}).addresses == splitApp.addresses;
  assert !(builtins.tryEval (splitDependency {address = "10.20.1.20";})).success;
  assert (builtins.head (builtins.filter (edge: edge.logicalEdge == "self") split.contract.access)).destination.addresses == splitApp.addresses;
  assert split.trustedPrefixes == fabricStack.trustedPrefixes;
  assert pkgs.lib.all (check: check.assertion) managed.assertions;
  assert pkgs.lib.any (check: !check.assertion) disabledFamily.assertions;
  assert pkgs.lib.any (check: !check.assertion && pkgs.lib.hasInfix "destinaton" check.message) misspelled.assertions;
  assert !(pkgs.lib.hasInfix "tcp dport 8443 accept" misspelled.nftablesTable.incusManagedFabricPolicy.content);
  assert pkgs.lib.any (check: !check.assertion) malformedSubnet.assertions;
  assert https.missing == [] && https.clients.web.sameFabric;
  assert map (edge: edge.id) https.clients.standby.grants == ["self:app-cold"];
  assert (webAccess "udp").missing == ["standby"];
  assert webPlan.web.status == "same-fabric";
  assert webPlan.standby.status == "missing-attachment" && webPlan.standby.missingFabrics == ["app-cold"];
  assert (planWeb withCold "tcp").standby.status == "projected";
  assert (planWeb withCold "udp").standby.status == "missing-grant";
  assert builtins.length (webRules withCold "tcp") == 2;
  assert callRules [(webCall "web")] == [];
  assert callRules [standbyCall standbyCall] == webRules withCold "tcp";
  assert standbyTcp.grants."app/probe" == checkedGrant "standby" "web" "https" "tcp";
  assert standbyTcp.clientCalls == [standbyCall];
  assert !(builtins.tryEval (standbyAccess "udp" split.contract).clientCalls).success;
  assert map (row: row.status) (callPlan router) == ["missing-attachment" "same-fabric" "missing-grant"];
  assert builtins.head (callPlan withCold) == standbyCall // {port = 443;} // (planWeb withCold "tcp").standby;
  assert !(builtins.tryEval (callRules webCalls)).success;
  assert map (row: [row.status row.routers]) across.plan
  == [
    ["projected" ["cold"]]
    ["same-fabric" []]
    ["missing-grant" ["cold"]]
  ];
  assert map (row: builtins.catAttrs "client" row.calls) across.grantUsage == [[] ["web"] ["standby"] []];
  assert map (row: row.unmatchedTcpPorts) across.grantUsage == [[8443] [] [] [22]];
  assert (builtins.elemAt across.grantUsage 2).unmatchedUdpPorts == [8443];
  assert !(builtins.tryEval across.forwardRules.core).success;
  assert !(builtins.tryEval across.inputs.core.defaultPolicy).success;
  assert !(builtins.tryEval across.listenerInputs).success;
  assert listeners.east.app.services == ["web"];
  assert pkgs.lib.splitString "\n" listeners.east.app.extraInputRules
  == [
    "ip saddr 10.20.2.21/32 tcp dport 443 accept"
    "ip saddr 10.20.3.20/32 tcp dport 443 accept"
  ];
  assert listeners.app-cold.spare-app.extraInputRules == "ip saddr 10.20.3.20/32 tcp dport 22 accept";
  assert (route {calls = webTcpCalls;}).forwardRules
  == {
    core = [];
    cold = callRules [standbyCall];
  };
  assert (builtins.head (route {routers = {inherit (routers) core;};}).plan).status == "missing-attachment";
  assert (builtins.head ambiguousRoute.plan).status == "ambiguous-router";
  assert !(builtins.tryEval ambiguousRoute.forwardRules).success;
  assert (builtins.head chosenRoute.plan).routers == ["cold" "mirror"] && (builtins.head chosenRoute.plan).router == "mirror";
  assert chosenRoute.forwardRules
  == {
    core = [];
    cold = [];
    mirror = callRules [standbyCall];
  };
  assert builtins.mapAttrs (_: inputs: inputs.forwardRules) chosenRoute.inputs == chosenRoute.forwardRules;
  assert pkgs.lib.all (check: check.assertion) mirrorPolicy.assertions;
  assert pkgs.lib.hasInfix "ip saddr 10.20.2.21 ip daddr 10.20.3.20 tcp dport 443 accept" mirrorPolicy.nftablesTable.incusManagedFabricPolicy.content;
  assert !(builtins.tryEval (route {via.app-cold.east = "core";}).forwardRules).success;
  assert !(builtins.tryEval (callRules [(sshListener // {client = "standby";})])).success;
  assert !(builtins.tryEval (webRules router "tcp")).success;
  assert !(builtins.tryEval (webRules withCold "udp")).success;
  assert map (edge: edge.logicalEdge) (trace "web" "standby" "ssh" "tcp").grants == ["whole"];
  assert pkgs.lib.all (check: check.assertion) sshOnly.assertions;
  assert pkgs.lib.hasInfix "ip saddr 10.20.3.20 ip daddr 10.20.2.21 tcp dport 22 accept" sshRules;
  assert pkgs.lib.hasInfix "ip6 saddr fd42:20:20:3::20 ip6 daddr fd42:20:20:2::21 tcp dport 22 accept" sshRules;
  assert !(builtins.tryEval (trace "standby" "standby" "ssh" "tcp")).success;
  assert checkedGrant "standby" "web" "https" "tcp"
  == caller
  // {
    endpoint = {
      host = splitApp.address;
      port = 443;
    };
  };
  assert !(builtins.tryEval (checkedGrant "standby" "web" "https" "udp")).success;
  assert (checkedGrant "web" "web" "https" "udp").endpoint.host == splitApp.address;
  assert !(builtins.tryEval (checkedGrant "standby" "standby" "ssh" "tcp")).success;
  assert map (edge: [edge.logicalEdge edge.sourceGuests edge.destinationGuests]) coverage
  == [
    ["admin" [] ["app"]]
    ["self" ["app"] ["app"]]
    ["self" ["spare"] ["app"]]
    ["whole" ["app"] ["monitor" "spare"]]
  ];
  assert builtins.length attachments.forwardRules == 2;
  assert admin.logicalEdge == "admin" && admin.sourceFabric == "app" && admin.destinationFabric == "east";
  assert admin.status == "projected" && admin.forwardRules == attachments.forwardRules;
  assert builtins.any (edge: edge.logicalEdge == "self" && edge.status == "same-fabric") routerPlan.access;
  assert (builtins.head detached.access).status == "missing-attachment";
  assert (builtins.head detached.access).missingFabrics == ["east"] && detached.inputs.forwardRules == [];
  assert pkgs.lib.hasInfix "ip saddr 10.20.1.0/24 ip daddr 10.20.3.0/24 tcp dport 8443 accept" rules;
  assert pkgs.lib.hasInfix "ip6 saddr fd42:20:20:1::/64 ip6 daddr fd42:20:20:3::/64 tcp dport 8443 accept" rules;
  assert pkgs.lib.hasInfix "deny west -> east" rules;
  assert flows grouped == flows explicit;
  assert builtins.length grouped.access == 4;
  assert ids grouped == ids reordered;
  assert (builtins.head contract.access).id == "self:app";
  assert rejectsRule (groupedRule // {from = [];});
  assert rejectsRule (groupedRule // {to = [];});
  assert rejectsRule (groupedRule // {to = [{stack = "missing";}];});
  assert rejectsRule (groupedRule // {to = [{stack = [];}];});
  assert rejectsRule (groupedRule // {from = [1];});
  assert rejectsRule (groupedRule // {from = [{endpointGroups = [];}];});
  assert rejectsRule (groupedRule // {from = [{endpointGroups = ["live" "live"];}];});
  assert rejectsRule (groupedRule
    // {
      from = [
        {
          endpointGroup = "live";
          endpointGroups = ["cold"];
        }
      ];
    });
  assert rejectsRule (groupedRule
    // {
      to = [
        {
          stack = "app";
          endpointGroups = ["missing"];
        }
      ];
    });
  assert rejectsRule (groupedRule
    // {
      to = [
        {
          stack = "app";
          endpointGroup = "live";
          endpointGroups = ["cold"];
        }
      ];
    });
  assert rejectsRule (groupedRule // {from = [{role = "missing";}];});
  assert rejectsRule (groupedRule
    // {
      from = [
        {
          role = "app";
          typo = true;
        }
      ];
    });
  assert rejectsRule (groupedRule // {from = groupedRule.from ++ groupedRule.from;});
  assert rejectsRule (groupedRule // {to = groupedRule.to ++ groupedRule.to;});
  assert builtins.all (value: value) (builtins.attrValues contract.validation);
  assert !invalidFamilies.success;
  assert !duplicatePrefixes.success;
  assert !conflictingReservationRole.success;
  assert !invalidMemberExclusion.success;
  assert !duplicateFabricName.success;
  assert !invalidAddressBase.success;
  assert !invalidAccessPort.success;
  assert contract.addressSpaces
  == {
    ipv4 = "10.20.0.0/16";
    ipv6 = "fd42:20:20::/48";
  };
  assert contract.fabrics.app.members.app.addresses.ipv6 == "fd42:20:20:1::20";
  assert contract.fabrics.app-cold.members == {};
  assert contract.fabrics.app-cold.reservations.spare.addresses.ipv4 == "10.20.2.21";
  assert endpoints.cold.roles.app.host == "spare-app";
  assert endpoints.cold.roles.app.address == "10.20.2.21";
  assert contract.fabrics.app-cold.kind == "routed";
  assert contract.fabrics.app-cold.routerHost == "test-router";
  assert !(builtins.tryEval (contract.addressFor {
    fabric = "app-cold";
    family = "ipv6";
    role = "unassigned";
  })).success;
  assert builtins.length contract.access == 3;
  assert (builtins.elemAt contract.access 2).destination.role == null;
  assert (builtins.elemAt contract.access 2).destination.addresses
  == {
    ipv4 = "10.20.2.0/24";
    ipv6 = "fd42:20:20:2::/64";
  };
  assert builtins.all (
    access:
      builtins.attrNames access.source.addresses
      == contract.enabledFamilies
      && builtins.attrNames access.destination.addresses == contract.enabledFamilies
  )
  contract.access;
  assert (builtins.elemAt contract.access 1).source.addresses.ipv6 == "fd42:20:20:2::21";
  assert (builtins.head contract.access).destination.addresses.ipv4 == "10.20.1.20";
  assert dependency.address == "10.20.2.21";
  assert dependency.prefixes.ipv6 == "fd42:20:20:2::/64";
  assert projection.topology.instances.app.address == "10.20.1.20";
  assert projection.topology.instances.app.addresses.ipv6 == "fd42:20:20:1::20";
  assert projection.topology.instances.app.resourceId == "app.app";
  assert projection.infra.incus == {stateVolumeSize = null;};
  assert projection.network.priority == 10;
  assert projection.network.enabledFamilies == ["ipv4" "ipv6"];
  assert projection.network.preferredServiceFamily == "ipv4";
  assert builtins.length projection.network.access == 2;
    pkgs.runCommand "lib-flake-fabric-contract-test" {} ''
      touch "$out"
    ''
