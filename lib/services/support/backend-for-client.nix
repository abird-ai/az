# Admission belongs to the registry or deployment fold, not the HTTP backend.
let
  hostPort = import ./host-port.nix;
  withEndpoint = endpoint: backend:
    builtins.seq endpoint (backend // {upstreams = [(hostPort endpoint)];});
  endpointForBinding = binding:
    if
      binding.kind or null
      == "service-endpoint"
      && binding.operation or null == "connect"
      && binding ? endpoint.host
      && binding ? endpoint.port
    then binding.endpoint
    else throw "Expected a resolved service-endpoint connect binding with a private listener";
in {
  inherit endpointForBinding;

  backendForClient = {
    serviceRegistry,
    client,
    service,
    portName,
    backend,
  }:
    withEndpoint (serviceRegistry.clientEndpointForService {inherit client service portName;}) backend;

  backendForBinding = {
    binding,
    backend,
  }:
    withEndpoint (endpointForBinding binding) backend;
}
