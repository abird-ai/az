"""Specialize a compiled singleton's implicit bridge without changing PublishPort."""

import json
import runpy
import sys
from ipaddress import IPv4Address, IPv4Interface, IPv4Network
from pathlib import Path


def pasta_mode(cidr: str, gateway_ip: str) -> str:
    guest = IPv4Interface(cidr)
    gateway = IPv4Address(gateway_ip)
    net = guest.network
    if not any(net.subnet_of(IPv4Network(r)) for r in ("10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16")):
        raise ValueError("pasta guest subnet must be RFC1918")
    if not (net.network_address < guest.ip < net.broadcast_address
            and net.network_address < gateway < net.broadcast_address and guest.ip != gateway):
        raise ValueError("pasta guest and gateway must be distinct hosts in the declared IPv4 subnet")
    return f"pasta:-a,{guest.ip},-n,{net.prefixlen},-g,{gateway}"


def specialize(compiler_path: str, config_file: str, output: str, cidr: str, gateway: str) -> None:
    # Use the same interpolation and override merge as the unmodified compiler;
    # never discard an explicit project/service network, even an empty one.
    compiler = runpy.run_path(compiler_path)
    config = json.loads(Path(config_file).read_text())
    env = compiler["load_dotenv"](config.get("projectEnvFile"))
    compose = compiler["load_compose"](config["composeFiles"], env)
    if len(compose["services"]) != 1:
        raise ValueError("sourcePreservingForwarding requires a single service")
    name, service = next(iter(compose["services"].items()))
    if "networks" in service or "networks" in compose or config.get("subnet") is not None:
        raise ValueError("sourcePreservingForwarding conflicts with networks or subnet")
    mode = pasta_mode(cidr, gateway)

    bundle = Path(output)
    plan = bundle / "report.json"
    report = json.loads(plan.read_text())
    bridge, = (u for u in report["units"] if u["kind"] == "network")
    unit, = (u for u in report["units"] if u["kind"] == "container")
    network = bundle / "quadlet" / Path(bridge["sourcePath"]).name
    container = bundle / "quadlet" / Path(unit["sourcePath"]).name
    lines = container.read_text().splitlines()
    attachment = f"Network={network.name}"
    alias = "NetworkAlias=" + compiler["escape_value"](name)
    if [s for s in lines if s.startswith(("Network=", "NetworkAlias=", "IP="))] != [attachment, alias]:
        raise ValueError("unexpected Quadlet bridge attachment; refusing to replace it")
    lines[lines.index(attachment)] = f"Network={mode}"
    lines.remove(alias)
    container.write_text("\n".join(lines) + "\n")
    network.unlink()
    report["units"].remove(bridge)
    plan.write_text(json.dumps(report, sort_keys=True, indent=2) + "\n")


if __name__ == "__main__":
    try:
        specialize(*sys.argv[1:])
    except ValueError as error:
        sys.exit(f"Quadlet source-preserving forwarding: {error}")
