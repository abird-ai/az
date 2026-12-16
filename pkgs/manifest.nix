{
  packages = {
    az-agent = ./tools/az-agent;
    az-cli = {
      path = ./tools/az-cli;
      apps.az = [];
    };
    nixbot = {
      path = ./tools/nixbot;
      rootApp = true;
    };
  };
}
