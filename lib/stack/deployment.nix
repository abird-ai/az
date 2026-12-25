# Project provider ownership, private listeners and public routes. No provider I/O.
{
  access,
  validation,
}: let
  inherit (validation) isDnsName toLower;
  inherit (validation.mk "invalid deployment route") require;
  hostname = domain:
    assert require (isDnsName (domain.name or null)) "expected a public domain";
      toLower domain.name;
  httpsClaim = domain: "https:${hostname domain}/";
  cname = domain: let
    name = hostname domain;
    zone = toLower domain.dns.zone;
    suffix = builtins.replaceStrings ["."] ["[.]"] zone;
  in
    assert require (isDnsName zone && builtins.match ".+[.]${suffix}" name != null) "CNAME must be below its zone"; {
      kind = "public-hostname";
      claim = "dns:public:${zone}:${name}:CNAME";
    };

  # A whole-host HTTPS route, not a stream or an arbitrary rewrite.
  httpsRoute = args @ {
    domain,
    origin,
    provider,
    requiredGrant ? null,
    requireEndpoint ? false,
    requirePublicRoot ? false,
    requiredPolicy ? null,
    requiredRoutes ? {},
  }:
    assert require (builtins.isBool requireEndpoint) "requireEndpoint must be a boolean";
    assert require (builtins.isBool requirePublicRoot) "requirePublicRoot must be a boolean";
    assert require (!requirePublicRoot || requiredPolicy == null) "requirePublicRoot conflicts with a named requiredPolicy";
      {
        resource = origin;
        provider = provider;
        kind = "https-origin";
        operation = "route";
        claim = httpsClaim domain;
      }
      # Only omission leaves the grant unconstrained.
      // builtins.intersectAttrs args {inherit requiredGrant;}
      // (
        if requireEndpoint
        then {inherit requireEndpoint;}
        else {}
      )
      // (
        # Absent means unconstrained; explicit null requires a public root.
        if requirePublicRoot || requiredPolicy != null
        then {inherit requiredPolicy;}
        else {}
      )
      // (
        if requiredRoutes == {}
        then {}
        else {inherit requiredRoutes;}
      );

  # The registry caller is independent of the deployment target and identity.
  listenerGrants = {
    serviceRegistry,
    service,
    portName,
    grants,
    requireFabricAccess ? null,
  }: let
    inherit (validation.mk "invalid listener grant") require;
    resolve = target: grant: let
      listener = {
        inherit service portName;
        inherit (grant) client;
      };
      checkedEndpoint = {
        contract,
        protocol,
      }: let
        trace = access.forService (listener // {inherit serviceRegistry contract protocol;});
      in
        assert require (!trace.missingGrant)
        "${target}: no fabric grant from ${grant.client} (${trace.source.fabric}) to ${service}.${portName} (${trace.destination.fabric}) on ${protocol}/${toString trace.port}";
          trace.endpoint;
      endpoint =
        if requireFabricAccess == null
        then serviceRegistry.clientEndpointForService listener
        else checkedEndpoint requireFabricAccess;
    in
      assert require (builtins.isAttrs grant && validation.isNonEmptyString (grant.client or null)) "${target} needs a client service";
      assert require (!(grant ? endpoint)) "${target} cannot override the listener endpoint";
        builtins.seq endpoint (builtins.removeAttrs grant ["client"] // {inherit endpoint;});
  in
    builtins.mapAttrs resolve grants;
in {
  inherit httpsRoute listenerGrants;

  incusMemoryPlan = import ./incus-memory.nix {inherit validation;};

  # Mirror the native for_each keys, not the values (assets, policy, credentials).
  # Workers and buckets may live in different roots or share a logical name.
  cloudflareState = {
    module,
    workers ? {},
    r2_buckets ? {},
  }: let
    inherit (validation.mk "invalid Cloudflare state projection") require uniqueStrings;
    index = resource: key:
      assert require (builtins.isString key && key != "" && !builtins.hasContext key) "expected a stable resource key"; "module.${module}.${resource}[${builtins.toJSON key}]";
    children = owner: kind: resource: entries:
      map (entry: index resource "${owner}/${kind}/${entry.key}") entries;
    worker = name: spec:
      uniqueStrings "Worker ${name}" (
        map (resource: index resource name) [
          "cloudflare_worker.worker"
          "cloudflare_worker_version.version"
          "cloudflare_workers_deployment.deployment"
        ]
        ++ (
          if (spec.cron_triggers or []) == []
          then []
          else [(index "cloudflare_workers_cron_trigger.cron_trigger" name)]
        )
        ++ children name "route" "cloudflare_workers_route.route" (spec.routes or [])
        ++ children name "domain" "cloudflare_workers_custom_domain.domain" (spec.custom_domains or [])
      );
    bucket = name: spec: let
      options = {
        cors = "cloudflare_r2_bucket_cors.cors";
        lifecycle = "cloudflare_r2_bucket_lifecycle.lifecycle";
        lock = "cloudflare_r2_bucket_lock.lock";
        managed_domain = "cloudflare_r2_managed_domain.managed_domain";
        sippy = "cloudflare_r2_bucket_sippy.sippy";
      };
    in
      uniqueStrings "R2 bucket ${name}" (
        [(index "cloudflare_r2_bucket.bucket" name)]
        ++ builtins.concatMap (
          option:
            if spec.${option} or null == null
            then []
            else [(index options.${option} name)]
        ) (builtins.attrNames options)
        ++ children name "custom-domain" "cloudflare_r2_custom_domain.custom_domain" (spec.custom_domains or [])
        ++ children name "event-notification" "cloudflare_r2_bucket_event_notification.event_notification" (spec.event_notifications or [])
      );
  in
    assert require (builtins.isString module && !builtins.hasContext module && builtins.match "[A-Za-z_][A-Za-z0-9_-]*" module != null) "expected a Terraform module name"; {
      workers = builtins.mapAttrs worker workers;
      r2_buckets = builtins.mapAttrs bucket r2_buckets;
    };

  listenerAccess = {
    serviceRegistry,
    service,
    portName,
    grants,
    protocol,
    contract ? null,
  }: let
    inherit (validation.mk "invalid listener access") require;
    resolved = listenerGrants {
      inherit serviceRegistry service portName grants;
      requireFabricAccess =
        if contract == null
        then null
        else {inherit contract protocol;};
    };
    # Even a calls-only lookup must check each grant before merging clients.
    clientFor = target: builtins.seq resolved.${target} grants.${target}.client;
    clients = builtins.attrNames (builtins.groupBy clientFor (builtins.attrNames grants));
  in
    assert require (builtins.elem protocol ["tcp" "udp"]) "protocol must be tcp or udp"; {
      grants = resolved;
      clientCalls = map (client: {inherit client service portName protocol;}) clients;
    };

  # The allocation owns the listener and checks each service's SQL role.
  postgresGrants = {
    allocation,
    database,
    grants,
  }: let
    inherit (validation.mk "invalid PostgreSQL grant") requireOnly;
    resolve = target: grant: let
      postgres = allocation.clientForService {
        inherit database;
        inherit (grant) client role;
      };
    in
      assert requireOnly ["client" "role" "identity" "policy"] grant target;
        builtins.seq postgres {
          inherit (grant) identity policy;
          inherit postgres;
        };
  in
    builtins.mapAttrs resolve grants;

  # The edge can route this canonical website, not remap its trust boundary.
  websiteOrigin = {
    domain,
    origin,
    grants,
  }: let
    # A URL alone makes no claim about access. Never infer it from a mount.
    site =
      if builtins.isString origin
      then {inherit origin;}
      else origin;
  in
    assert require (site.origin or null == "https://${hostname domain}") "website origin must match the public HTTPS host";
      {
        kind = "https-origin";
        requiredClaim = httpsClaim domain;
        operations.route = grants;
      }
      // (
        if site ? policy
        then {sitePolicy = site.policy;}
        else {}
      )
      // (
        if site.routes or {} == {}
        then {}
        else {siteRoutes = builtins.mapAttrs (_: route: {inherit (route) match policy;}) site.routes;}
      );

  # The edge consumes a route grant and offers a separate DNS grant.
  httpsGateway = args @ {
    domain,
    origin,
    provider,
    output ? null,
    requiredGrant ? null,
    requireEndpoint ? false,
    requirePublicRoot ? false,
    requiredPolicy ? null,
    requiredRoutes ? {},
    grants,
  }: let
    alias = cname domain;
  in {
    route = httpsRoute (builtins.intersectAttrs args {
      inherit domain origin provider requiredGrant requireEndpoint requirePublicRoot requiredPolicy requiredRoutes;
    });
    hostname =
      {
        inherit (alias) kind;
        requiredClaim = alias.claim;
        operations.publish = grants;
      }
      // (
        if output == null
        then {}
        else {inherit output;}
      );
  };

  # Public CNAME only. An address or private listener is not a public hostname.
  publicCname = args @ {
    domain,
    edge,
    provider,
    requiredGrant ? null,
  }:
    cname domain
    // builtins.intersectAttrs args {inherit requiredGrant;}
    // {
      resource = edge;
      provider = provider;
      operation = "publish";
    };
}
