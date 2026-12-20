# Portable checks run against AZ's package set. Consumer policies stay downstream.
{
  ab,
  pkgs,
}: let
  workspacePkgs = pkgs.extend (_final: _previous: {rustWorkspaceDeps = true;});
  aiCoreTests = import ../../ab/services/ai/tests {pkgs = pkgs;};
  forgejoTests = import ../../ab/services/forgejo/tests {pkgs = pkgs;};
  hostNetworkQosTests = import ../../ab/services/host-network-qos/tests {pkgs = pkgs;};
  kanidmTests = import ../../ab/services/kanidm/tests {pkgs = pkgs;};
  llamaRouterTests = import ../../ab/services/llama-router/tests {pkgs = pkgs;};
  modelReconcilerTest = import ../../ab/services/model-reconciler/tests {inherit pkgs;};
  ollamaTests = import ../../ab/services/ollama/tests {pkgs = pkgs;};
  stalwartLib = import ../../ab/services/stalwart {inherit pkgs;};
  zerobyteTest = import ../../ab/services/zerobyte/tests {inherit pkgs;};
  podmanComposeTests = import ../../ab/runtime/podman/tests {pkgs = pkgs;};
  incusTests.helper = import ../../ab/runtime/incus/tests {pkgs = pkgs;};
  stalwartTests = import ../../ab/services/stalwart/tests {
    pkgs = pkgs;
    inherit (stalwartLib) mkUserdataProvisioning;
  };
  userService = import ../../ab/services/support/user-service.nix;
  validTimeoutReadyServiceAttrs = userService.mkTimeoutReadyAttrs 900;
  invalidTimeoutReadyServiceAttrs = builtins.tryEval (userService.mkTimeoutReadyAttrs 0);
  serviceModuleTest = assert validTimeoutReadyServiceAttrs.environment.NIXBOT_TIMEOUT_READY_SECONDS == "900";
  assert validTimeoutReadyServiceAttrs.serviceConfig.TimeoutStartSec == 900;
  assert !invalidTimeoutReadyServiceAttrs.success;
  assert import ../../ab/services/support/tests/rollout-health.nix {inherit pkgs;};
    pkgs.runCommand "service-module-test" {} ''
      touch "$out"
    '';
in
  {
    component-boundaries = import ./component-boundaries.nix {pkgs = pkgs;};
    external-deployment = import ./external-deployment.nix {pkgs = pkgs;};
    rust-base-integration = import ./rust-base-integration.nix {pkgs = workspacePkgs;};
    rust-composition-integration = import ./rust-composition-integration.nix {pkgs = workspacePkgs;};
    rust-native-context-integration = import ./rust-native-context-integration.nix {pkgs = pkgs;};
    lib-ai-model-prefetch = aiCoreTests.model-prefetch;
    lib-ai-lib = aiCoreTests.lib;
    lib-ai-module = aiCoreTests.module;
    lib-ai-projection = aiCoreTests.projection;
    lib-ai-inference = aiCoreTests.inference;
    lib-ai-consumer-selection = aiCoreTests.consumer-selection;
    lib-ai-inference-runtime = aiCoreTests.inference-runtime;
    lib-incus-helper = incusTests.helper;
    lib-excalidash-helper = import ../../ab/services/excalidash/tests {inherit pkgs;};
    lib-forgejo-helper = forgejoTests.helper;
    lib-hardware-nvidia = import ../../ab/system/tests/hardware-nvidia.nix {pkgs = pkgs;};
    lib-host-network-qos-helper = hostNetworkQosTests.helper;
    lib-host-network-qos-module = hostNetworkQosTests.module;
    lib-kanidm-helper = kanidmTests.helper;
    lib-kanidm-normalization = kanidmTests.normalization;
    lib-llama-router-helper = llamaRouterTests.helper;
    lib-llama-router-module = llamaRouterTests.module;
    lib-model-reconciler-wrapper = modelReconcilerTest;
    lib-openssh = import ../../ab/system/tests/openssh.nix {inherit pkgs;};
    lib-ollama-helper = ollamaTests.helper;
    lib-ollama-module = ollamaTests.module;
    lib-pi-web = import ../../ab/services/pi-web/tests {inherit pkgs;};
    lib-service-module = serviceModuleTest;
    lib-service-client-identity = import ../../ab/stack/tests/service-client-identity.nix {inherit pkgs;};
    lib-swap-auto = import ../../ab/system/tests/swap-auto.nix {inherit pkgs;};
    lib-podman-compose-helper = podmanComposeTests.helper;
    lib-az-nix-gc = import ../../ab/services/az/nix-gc/tests {
      ab = ab.forPkgs {pkgs = pkgs;};
      pkgs = pkgs;
    };
    lib-guarded-nix-gc = import ../../ab/system/nix/tests/guarded-gc.nix {inherit pkgs;};
    lib-nginx-runtime-candidate-validator = import ../../ab/services/nginx/tests/runtime-candidate-validator.nix {inherit pkgs;};
    lib-website-request-storage = import ../../ab/services/observability/tests/request-storage.nix {inherit pkgs;};
    lib-nginx-static-sites = import ../../ab/services/nginx/tests/static-sites.nix {inherit pkgs;};
    lib-nginx-websites-module = import ../../ab/services/nginx/tests/websites-module.nix {inherit pkgs;};
    lib-podman-compose-quadlet-conversion = podmanComposeTests.quadlet-conversion;
    lib-stalwart-helper = stalwartTests.helper;
    lib-stalwart-lifecycle = stalwartTests.lifecycle;
    lib-stalwart-provisioning = stalwartTests.provisioning;
    lib-zerobyte-helper = zerobyteTest;
    lib-az-agent-phase-projection-vm = import ../../ab/services/az-agent/tests/az-agent-phase-projection-vm.nix {inherit pkgs;};
    lib-nix-builder-containment-vm = import ../../ab/services/az-agent/tests/nix-builder-containment-vm.nix {inherit pkgs;};
    lib-nix-builder-launch-gate-vm = import ../../ab/services/az-agent/tests/nix-builder-launch-gate-vm.nix {inherit pkgs;};
    lib-build-agent-workflow-vm = import ../../ab/services/az-agent/tests/build-agent-workflow-vm.nix {pkgs = pkgs;};
    lib-build-agent-workflow-remote-vm = import ../../ab/services/az-agent/tests/build-agent-workflow-vm.nix {
      pkgs = pkgs;
      scenario = "remote";
    };
    lib-build-agent-workflow-deploy-cancel-vm = import ../../ab/services/az-agent/tests/build-agent-workflow-vm.nix {
      pkgs = pkgs;
      scenario = "deploy-cancel";
    };
    lib-podman-compose-quadlet-provider-transition = podmanComposeTests.quadlet-provider-transition;
    lib-podman-compose-quadlet-generator-lifecycle = podmanComposeTests.quadlet-provider-transition;
    lib-podman-compose-systemd-user-lifecycle = podmanComposeTests.systemd-user-lifecycle;
    lib-swap-auto-remote-vm = import ../../ab/system/tests/swap-auto-remote-vm.nix {pkgs = pkgs;};
    lib-swap-auto-vm = import ../../ab/system/tests/swap-auto-vm.nix {inherit pkgs;};
    lib-flake-fabric-contract = import ../../ab/stack/tests/fabric-contract.nix {inherit pkgs;};
    lib-flake-service-client-endpoints = import ../../ab/stack/tests/service-client-endpoints.nix {inherit pkgs;};
    lib-flake-repository-fold = import ../../ab/repo/tests/repository-fold.nix {inherit pkgs;};
  }
  // import ../../ab/core/packaging/rust/tests {pkgs = pkgs;}
