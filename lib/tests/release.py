"""Offline compatibility release rehearsal for a prepared, already-built AZ flake."""

import argparse
import base64
import json
import os
import shutil
import subprocess
import tempfile
from pathlib import Path

SYSTEM = "x86_64-linux"
PRODUCTS = ("az-cli", "az-agent", "nixbot")
REVISION = "0123456789abcdef" * 2 + "01234567"
VERSION = (".#az", "--", "fleet", "version")
# fmt: off
TRIGGER = (
    ".#az", "--", "fleet", "check-bootstrap", "--ci-trigger",
    "--ci-host", "demo", "--sha", REVISION, "--host", "demo",
    "--no-override", "--route", "default",
)
NO_BUILD = [
    "--max-jobs", "0", "--option", "builders", "",
    "--option", "allow-import-from-derivation", "false",
    "--no-write-lock-file", "--no-update-lock-file",
]
# fmt: on


def run(*args, cwd=None):
    result = subprocess.run(args, cwd=cwd, check=False, capture_output=True, text=True)
    if result.returncode:
        raise SystemExit(f"{args[0]} {args[1]} failed:\n{result.stderr}")
    return result.stdout.strip()


def nix(command, *args):
    return run("nix", command, "--offline", *NO_BUILD, *args)


def export_cache(work, outputs):
    cache = work / "cache"
    secret, public = work / "signer", work / "public"
    run("nix-store", "--generate-binary-cache-key", "az-test-1", secret, public)
    try:
        destination = f"{cache.as_uri()}?compression=zstd&secret-key={secret}"
        nix("copy", "--to", destination, *outputs)
    finally:
        secret.unlink()
    key = public.read_text().strip()
    trust = ["--option", "trusted-public-keys", key, "--option", "require-sigs", "true"]
    # Start with no bootstrap paths. Check the entire runtime, not only the roots.
    store = f"local?root={work}/empty"
    nix("copy", *trust, "--from", cache.as_uri(), "--to", store, *outputs)
    verify = ["--offline", "--recursive", "--sigs-needed", "1", "--store", store]
    run("nix", "store", "verify", *verify, *trust, *outputs)
    count = len(
        nix("path-info", "--store", store, "--recursive", *outputs).splitlines()
    )
    print(
        f"Verified three signed closures ({count} paths) in an empty store.", flush=True
    )
    return key


def inventory(repo, target):
    (repo / "hosts/nixbot.nix").write_text(f'{{ hosts.demo.target = "{target}"; }}\n')


def consumer(work, source):
    repo = work / "consumer"
    repo.mkdir()
    (repo / "flake.nix").write_text(
        """
{
  inputs.ab.url = "@source@";
  outputs = {ab, ...}: {
    packages.x86_64-linux = {
      inherit (ab.packages.x86_64-linux) az-cli az-agent nixbot;
    };
    apps.x86_64-linux = {inherit (ab.apps.x86_64-linux) az nixbot;};
    nixbot.deployDependencies = {};
  };
}
""".replace("@source@", source)
    )
    (repo / "hosts").mkdir()
    inventory(repo, "demo.invalid")
    run("git", "init", "--quiet", "--template=", cwd=repo)
    run("git", "add", "flake.nix", "hosts/nixbot.nix", cwd=repo)
    run("nix", "flake", "lock", "--offline", cwd=repo)
    run("git", "add", "flake.lock", cwd=repo)

    # Model only the synthetic infrastructure revision. No commits or remote.
    for name, body in {
        "git": f"""if [ "$*" = "rev-parse --verify {REVISION}^{{commit}}" ]; then
  echo {REVISION}
else
  exec git "$@"
fi""",
        "receiver": """while [ "$#" -gt 2 ]; do shift; done
printf '%s\\n' "$@" >> /work/request""",
    }.items():
        path = work / name
        path.write_text("#!/bin/sh\nset -eu\n" + body + "\n")
        path.chmod(0o755)
    return repo


def activities(stderr, cli):
    # Nix 2.34 ActivityType: actBuild = 105, actSubstitute = 108.
    substituted = refused = False
    messages = []
    for line in stderr.splitlines():
        if not line.startswith("@nix "):
            messages.append(line)
            continue
        event = json.loads(line[5:])
        if event["action"] == "start":
            if event["type"] == 105:
                raise SystemExit(f"Unexpected local or remote build: {event}")
            if event["type"] == 108 and cli in event["fields"]:
                substituted = True
        elif event["action"] == "msg" and event["level"] <= 1:
            message = event["msg"]
            if cli in message and "not signed" in message:
                refused = True
            messages.append(message)
    return substituted, refused, "\n".join(messages[:6] + messages[-2:])


def rehearse(work, source, outputs, tools, key):
    repo = consumer(work, source)
    # Seed runner tools and locked sources, never AZ or its native adapter.
    shell = Path(shutil.which("bash")).resolve()
    if shell.parent.parent.parent != Path("/nix/store"):
        raise SystemExit("Run in a Nix shell with Bash in the store")
    # A missing root can still warm dependencies. Keep the positive run independent.
    cold = work / "cold"
    negative = work / "negative"
    bootstrap = [tools["nix"], tools["git"], tools["openssh"], shell.parent.parent]
    for runner in (cold, negative):
        store = f"local?root={runner}"
        nix("copy", "--to", store, *bootstrap)
        run("nix", "flake", "archive", "--offline", *NO_BUILD, "--to", store, source)
    cache = work / "cache"
    request = work / "request"
    request.touch()
    (work / "passwd").write_text(
        f"fixture:x:{os.getuid()}:{os.getgid()}::/home:/bin/sh\n"
    )
    # Mask the transport only in this namespace. No daemon, credentials or network.
    # fmt: off
    box = [
        "bwrap", "--unshare-all", "--die-with-parent", "--clearenv",
        "--proc", "/proc", "--dev", "/dev",
        "--tmpfs", "/tmp", "--dir", "/home", "--symlink", shell, "/bin/sh",
        "--ro-bind", work / "passwd", "/etc/passwd", "--ro-bind", repo, "/consumer",
        "--ro-bind", work / "git", "/work/git", "--bind", request, "/work/request",
        "--ro-bind", cache, "/cache",
        "--setenv", "NIXBOT_CI_SSH_KEY", "inert-test-input",
        "--setenv", "HOME", "/home", "--setenv", "NIX_REMOTE", "local",
        "--setenv", "AZ_GIT", "/work/git", "--setenv", "AZ_NIX", tools["nix"] + "/bin/nix",
        "--setenv", "PATH", tools["git"] + "/bin:" + tools["nix"] + "/bin",
        "--chdir", "/consumer",
    ]
    # fmt: on

    def client(command, *args, mode="trusted"):
        trusted_key = "" if mode == "untrusted" else key
        runner = cold if mode == "trusted" else negative
        config = f"""experimental-features = nix-command flakes
build-users-group =
builders =
max-jobs = 0
allow-import-from-derivation = false
accept-flake-config = false
require-sigs = true
trusted-public-keys = {trusted_key}
substituters = file:///cache
substitute = true"""
        # fmt: off
        cmd = [
            *box, "--bind", runner / "nix", "/nix",
            "--ro-bind", work / "receiver", tools["openssh"] + "/bin/ssh",
            "--setenv", "NIX_CONFIG", config,
            "nix", command, *NO_BUILD, "--log-format", "internal-json", *args,
        ]
        # fmt: on
        proc = subprocess.run(cmd, check=False, capture_output=True, text=True)
        substituted, refused, details = activities(proc.stderr, outputs[0])
        if mode != "trusted":
            if (
                not proc.returncode
                or "max-jobs" not in proc.stderr
                or request.stat().st_size
                or (runner / outputs[0].lstrip("/")).exists()
                or refused != (mode == "untrusted")
            ):
                raise SystemExit(f"Expected {mode} refusal: {details}")
            print(f"Refused {mode} release before dispatch.", flush=True)
        elif proc.returncode:
            raise SystemExit(f"Consumer {command} failed: {details}")
        elif args == VERSION and not substituted:
            raise SystemExit("Expected cold substitution")
        return proc.stdout.strip()

    check_consumer(client, repo, request, cold, cache, outputs)


def check_consumer(client, repo, request, cold, cache, outputs):
    # Withhold only the AZ root. Nixbot and all dependencies remain available.
    info = cache / (Path(outputs[0]).name.split("-")[0] + ".narinfo")
    held = info.rename(info.with_suffix(".withheld"))
    client("run", *TRIGGER, mode="absent")
    held.rename(info)
    client("run", *TRIGGER, mode="untrusted")
    if any((cold / path.lstrip("/")).exists() for path in outputs):
        raise SystemExit("Consumer already has a release root")
    version = client("run", *VERSION)
    if version != run(outputs[0] + "/bin/az", "fleet", "version"):
        raise SystemExit("Consumer version differs")
    if client("run", ".#nixbot", "--", "version") != version:
        raise SystemExit("Bash version differs")

    for target in ("demo.invalid", "canary.invalid"):
        inventory(repo, target)
        actual = client(
            "build", "--no-link", "--print-out-paths", *[".#" + p for p in PRODUCTS]
        )
        if set(actual.splitlines()) != set(outputs):
            raise SystemExit("Consumer package outputs differ")
        for app, path in (("az", outputs[0]), ("nixbot", outputs[2])):
            if (
                client("eval", "--raw", f".#apps.{SYSTEM}.{app}.program")
                != f"{path}/bin/{app}"
            ):
                raise SystemExit(f"Unexpected {app} entry point")

        request.write_text("")
        client("run", *TRIGGER)
        destination, command = request.read_text().splitlines()
        prefix, encoded = command.split(" ", 1)
        argv = base64.b64decode(encoded, validate=True).decode().split("\0")
        if destination != f"nixbot@{target}" or prefix != "__nixbot_argv64":
            raise SystemExit(
                f"Unexpected CI destination or framing: {destination} {prefix}"
            )
        expected = [
            "check-bootstrap",
            "--sha",
            REVISION,
            "--no-override",
            "--host",
            "demo",
        ]
        if argv[: len(expected)] != expected or argv[-1] != "":
            raise SystemExit(f"Unexpected CI request: {argv}")
    print(
        f"Cold AZ {version}: exact products, zero builds, two inventories, CI SHA {REVISION}."
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--source", default=".", help="Git root (.) or prepared store source"
    )
    source = parser.parse_args().source
    if source != "." and (
        Path(source).parent != Path("/nix/store")
        or str(Path(source).resolve()) != source
    ):
        parser.error("Use . in the checkout or an immutable store source")
    root = Path(__file__).resolve().parents[2]
    if Path.cwd() != root or os.geteuid() == 0:
        parser.error("Run as a regular user in the AZ root")
    for name in list(os.environ):
        if name.startswith("GIT_"):
            del os.environ[name]
    if source == "." and run("git", "status", "--porcelain"):
        parser.error("Use a clean Git checkout or specify a prepared store source")
    if not shutil.which("bwrap"):
        parser.error("Bubblewrap is required")
    query = """p: {
      outputs = builtins.mapAttrs (_: v: v.outPath) { inherit (p) az-cli az-agent nixbot; };
      tools = builtins.listToAttrs (map (tool: {
        name = tool.pname;
        value = tool.outPath;
      }) p.az-cli.fleetRuntimeInputs);
    }"""
    products = json.loads(
        nix("eval", "--json", f"{source}#packages.{SYSTEM}", "--apply", query)
    )
    outputs = [products["outputs"][name] for name in PRODUCTS]
    inputs = json.loads(
        run("nix", "flake", "archive", "--offline", *NO_BUILD, "--json", source)
    )
    scratch = root / ".cache/runs"
    scratch.mkdir(parents=True, exist_ok=True)
    if scratch.resolve() != scratch or scratch.stat().st_uid != os.getuid():
        parser.error("Expected an owned .cache/runs directory without symlinks")
    with tempfile.TemporaryDirectory(dir=scratch, prefix="release-") as tmp:
        work = Path(tmp)
        key = export_cache(work, outputs)
        rehearse(work, inputs["path"], outputs, products["tools"], key)


if __name__ == "__main__":
    main()
