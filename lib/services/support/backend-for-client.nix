# The registry owns caller admission and placement, not HTTP policy.
{
  serviceRegistry,
  client,
  service,
  portName,
  backend,
}: let
  endpoint = serviceRegistry.clientEndpointForService {inherit client service portName;};
  hostPort = import ./host-port.nix;
in
  builtins.seq endpoint (backend // {upstreams = [(hostPort endpoint)];})
