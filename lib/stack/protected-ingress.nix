# Publish each relative hostname on this placement's tunnel with the shared
# OAuth gate. Its exact origin is also registered with the identity provider.
{
  validation,
  domain,
  existingDomains,
  services,
}: let
  inherit (validation) isDnsName toLower;
  inherit (validation.mk "protected ingress") mergeUniqueAttrs require requireOnly uniqueStrings;
  existingHosts = map toLower (builtins.concatLists (builtins.attrValues existingDomains));
  proxiesFor = service: let
    value = services.${service};
    spec =
      if builtins.isList value
      then {hostNames = value;}
      else value;
    labels = uniqueStrings "${service} hostnames" (spec.hostNames or []);
    proxy =
      builtins.removeAttrs spec ["hostNames"]
      // {
        inherit service;
        upstream.host = "domain";
        policy = {
          auth = "edge";
          csp = "upstream";
        };
      };
    bind = label: let
      host = "${label}.${domain}";
    in
      assert require (builtins.match "[a-z0-9-]+" label != null && isDnsName host) "invalid hostname label '${label}'";
      assert require (!(existingDomains ? ${label}) && !builtins.elem (toLower host) existingHosts) "'${label}' conflicts with a registered hostname group"; {
        ${label} = proxy // {domain = label;};
      };
  in
    assert require (builtins.isAttrs spec) "'${service}' needs a hostname list or an attribute set";
    assert requireOnly ["hostNames" "client" "edgeAuthClient" "port"] spec service;
    assert require (labels != []) "'${service}' needs at least one hostname"; map bind labels;
  proxies = assert require (builtins.isAttrs services) "expected a mapping from services to protected hosts";
    mergeUniqueAttrs "hostname labels" (builtins.concatMap proxiesFor (builtins.attrNames services));
in {
  inherit proxies;
  domains = builtins.mapAttrs (label: _: ["${label}.${domain}"]) proxies;
}
