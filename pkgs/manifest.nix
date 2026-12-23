{
  packages = {
    az-agent = ./az-agent;
    az-cli = {
      path = ./az-cli;
      apps.az = [];
    };
    nixbot = {
      path = ./nixbot;
      rootApp = true;
    };
  };
}
