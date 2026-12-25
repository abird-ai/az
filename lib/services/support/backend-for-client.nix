# The registry owns caller admission and placement, not HTTP policy.
{
  serviceRegistry,
  client,
  service,
  portName,
  backend,
}: let
  endpoint = serviceRegistry.clientEndpointForService {inherit client service portName;};
  host =
    if builtins.match ".*:.*" endpoint.host != null
    then "[${endpoint.host}]"
    else endpoint.host;
in
  builtins.seq endpoint (backend // {upstreams = ["${host}:${toString endpoint.port}"];})
