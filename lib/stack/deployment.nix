# Bind only the supported public HTTPS and DNS contracts. No provider I/O.
{validation}: let
  inherit (validation) isDnsName toLower;
  inherit (validation.mk "invalid deployment route") require;
  hostname = domain:
    assert require (isDnsName (domain.name or null)) "expected a public domain";
      toLower domain.name;
  httpsClaim = domain: "https:${hostname domain}/";
in {
  # The edge can route this canonical website, not remap its trust boundary.
  websiteOrigin = {
    domain,
    origin,
    grants,
  }:
    assert require (origin == "https://${hostname domain}") "website origin must match the public HTTPS host"; {
      kind = "https-origin";
      requiredClaim = httpsClaim domain;
      operations.route = grants;
    };

  # A whole-host HTTPS route, not a stream or an arbitrary rewrite.
  httpsRoute = {
    domain,
    origin,
    provider,
  }: {
    resource = origin;
    provider = provider;
    kind = "https-origin";
    operation = "route";
    claim = httpsClaim domain;
  };

  # Public CNAME only. An address or private listener is not a public hostname.
  publicCname = {
    domain,
    edge,
    provider,
  }: let
    name = hostname domain;
    zone = toLower domain.dns.zone;
    suffix = builtins.replaceStrings ["."] ["[.]"] zone;
  in
    assert require (isDnsName zone && builtins.match ".+[.]${suffix}" name != null) "CNAME must be below its zone"; {
      resource = edge;
      provider = provider;
      kind = "public-hostname";
      operation = "publish";
      claim = "dns:public:${zone}:${name}:CNAME";
    };
}
