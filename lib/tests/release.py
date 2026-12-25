"""Offline compatibility release rehearsal for a prepared, already-built AZ flake."""

import argparse
import base64
import gzip
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

if not __package__:
    sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from lib.distribution import (
    BINARY,
    INDEX,
    NO_BUILD,
    PRODUCTS,
    SYSTEM,
    check_retained_paths,
    describe,
    fetch,
    info_name,
    nix,
    pack,
    run,
    sha256,
)

REVISION = "0123456789abcdef" * 2 + "01234567"
VERSION = (".#az", "--", "fleet", "version")
# fmt: off
TRIGGER = (
    ".#az", "--", "fleet", "check-bootstrap", "--ci-trigger",
    "--ci-host", "demo", "--sha", REVISION, "--host", "demo",
    "--no-override", "--route", "default",
)
# fmt: on


def check_repack(work, filename, digest):
    # Model a previous release with different bytes at the same CLI path.
    index = json.loads(filename.read_bytes())
    cli = index["outputs"]["az-cli"]
    check_retained_paths([cli], [(filename, digest)])
    entry = index["paths"][cli]
    entry["info"] = re.sub(
        r"(?m)^NarHash: .+$", "NarHash: sha256:" + "0" * 52, entry["info"]
    )
    conflict = work / "conflict.json"
    conflict.write_text(json.dumps(index))
    try:
        check_retained_paths([cli], [(conflict, sha256(conflict))])
    except SystemExit as error:
        if not str(error).startswith(f"Conflicting NAR for {cli} "):
            raise
    else:
        raise SystemExit("Accepted a different NAR for the same store path")


def deliver(work, products, previous=None):
    stage, assets, received = (work / name for name in ("stage", "assets", "received"))
    secret, public = work / "signer", work / "public"
    retained = []
    if previous:
        prior = previous / "received" / INDEX
        retained.append((prior, sha256(prior)))
    run("nix-store", "--generate-binary-cache-key", "az-test-1", secret, public)
    key = public.read_text().strip()
    revision = ("b" if previous else "a") * 40
    try:
        digest = pack(products, revision, stage, secret, key, assets, retained=retained)
    finally:
        secret.unlink()

    transfers = {}

    def download(name, dest):
        transfers[name] = (assets / name).stat().st_size
        shutil.copyfile(assets / name, dest)

    standalone = work / "standalone"
    fetch(revision, digest, "standalone", standalone, download)
    raw = Path(products["standalone"]) / "bin/az"
    if (
        set(transfers) != {BINARY, INDEX}
        or gzip.decompress((standalone / BINARY).read_bytes()) != raw.read_bytes()
    ):
        raise SystemExit("Standalone download differs from the single released CLI")
    print(
        f"Standalone: {transfers[BINARY]} bytes + {transfers[INDEX]} index.", flush=True
    )
    transfers.clear()
    reuse = previous / "received" if previous else None
    index = fetch(revision, digest, "nix", received, download, reuse)
    check_repack(work, received / INDEX, digest)
    print(
        f"Nix: {len(transfers) - 1} objects + index, {sum(transfers.values())} bytes.",
        flush=True,
    )
    if previous:
        old = {f.name for f in (reuse / "cache/nar").iterdir()}
        if old.intersection(transfers) or len(transfers) - 1 == len(index["paths"]):
            raise SystemExit("Expected reuse across a CLI-only change")

    # Treat local cache hits as untrusted until rechecked against the new pin.
    blob = next((received / "cache/nar").iterdir())
    blob.rename(work / "original")
    blob.write_bytes(b"damaged")
    try:
        fetch(revision, digest, "nix", work / "corrupt", download, received)
    except SystemExit as error:
        if str(error) != f"Digest mismatch: {blob.name}":
            raise
    else:
        raise SystemExit("Accepted a damaged cached download")
    (work / "original").replace(blob)

    # Independent complete store verification, then expose only public deps in stage.
    upstream = run("nix", "config", "show", "trusted-public-keys")
    trust = [
        "--option",
        "trusted-public-keys",
        f"{upstream} {key}",
        "--option",
        "require-sigs",
        "true",
    ]
    store = f"local?root={work}/empty"
    paths = list(index["paths"])
    nix("copy", *trust, "--from", stage.as_uri(), "--to", store, *paths)
    run(
        "nix",
        "store",
        "verify",
        "--offline",
        "--recursive",
        "--sigs-needed",
        "1",
        "--store",
        store,
        *trust,
        *paths,
    )
    for path in paths:
        (stage / info_name(path)).unlink()
    print("Verified signed runtime and private source in an empty store.", flush=True)
    return key, upstream, index


def inventory(repo, target):
    (repo / "hosts/nixbot.nix").write_text(f'{{ hosts.demo.target = "{target}"; }}\n')


def consumer(work, index):
    source = index["source"]
    repo = work / "consumer"
    repo.mkdir()
    (repo / "flake.nix").write_text(
        """
{
  inputs.az.url = "@source@";
  outputs = {az, ...}: {
    packages.x86_64-linux = {
      inherit (az.packages.x86_64-linux) az-cli az-agent nixbot;
    };
    apps.x86_64-linux = {inherit (az.apps.x86_64-linux) az nixbot;};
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
    # Model a locked Git input without publishing the prepared fixture. A local
    # path input would require the source to exist before substitution.
    url = "ssh://git@github.com/abird-ai/az"
    rev = index["revision"]
    ref = f"git+{url}?ref=main&rev={rev}"
    flake = repo / "flake.nix"
    flake.write_text(flake.read_text().replace(source, ref))
    lock = repo / "flake.lock"
    data = json.loads(lock.read_text())
    node = data["nodes"]["az"]
    node["original"] = {"type": "git", "url": url, "ref": "main", "rev": rev}
    node["locked"] = {**node["original"], "narHash": index["narHash"]}
    lock.write_text(json.dumps(data))
    run("git", "add", "flake.nix", "flake.lock", cwd=repo)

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


def rehearse(work, products, previous=None):
    key, upstream, index = deliver(work, products, previous)
    expected = run(products["outputs"]["az-cli"] + "/bin/az", "fleet", "version")
    exercise(work, products, key, upstream, index, expected, previous)


def exercise(work, products, key, upstream, index, expected, previous=None):
    source, tools = products["source"], products["tools"]
    outputs = [products["outputs"][name] for name in PRODUCTS]
    repo = consumer(work, index)
    # Only the public flake inputs and bootstrap tools are preinstalled.
    shell = Path(tools.get("bash") or shutil.which("bash")).resolve()
    if shell.parent.parent.parent != Path("/nix/store"):
        raise SystemExit("Run in a Nix shell with Bash in the store")
    # A missing root can still warm dependencies. Keep the positive run independent.
    cold = (previous or work) / "cold"
    negative = work / "negative"
    bootstrap = [tools["nix"], tools["git"], tools["openssh"], shell.parent.parent]
    for runner in [negative] if previous else [cold, negative]:
        store = f"local?root={runner}"
        nix("copy", "--to", store, *products["inputs"])
        nix(
            "copy",
            "--from",
            (work / "stage").as_uri(),
            "--to",
            store,
            "--option",
            "trusted-public-keys",
            upstream,
            *bootstrap,
        )
    cache = work / "received/cache"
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
        trusted_key = upstream if mode == "untrusted" else f"{upstream} {key}"
        runner = cold if mode == "trusted" else negative
        # No public cache at all for the warm upgrade.
        base = (
            []
            if previous and runner == cold
            else ["--ro-bind", work / "stage", "/base"]
        )
        config = f"""experimental-features = nix-command flakes
build-users-group =
builders =
max-jobs = 0
allow-import-from-derivation = false
accept-flake-config = false
require-sigs = true
trusted-public-keys = {trusted_key}
substituters = file:///cache{" file:///base" if base else ""}
substitute = true"""
        # fmt: off
        cmd = [
            *box, *base, "--bind", runner / "nix", "/nix",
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

    if (cold / source.lstrip("/")).exists():
        raise SystemExit("Runner already has the private source")
    check_consumer(client, repo, request, cold, cache, outputs, expected, previous)


def check_consumer(client, repo, request, cold, cache, outputs, expected, previous):
    # Withhold only the AZ root. Nixbot and all dependencies remain available.
    info = cache / info_name(outputs[0])
    held = info.rename(info.with_suffix(".withheld"))
    client("run", *TRIGGER, mode="absent")
    held.rename(info)
    client("run", *TRIGGER, mode="untrusted")
    missing = [outputs[0], outputs[2]] if previous else outputs
    if any((cold / path.lstrip("/")).exists() for path in missing):
        raise SystemExit("Consumer already has a release root")
    version = client("run", *VERSION)
    if not expected or version != expected:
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
        expected_argv = [
            "check-bootstrap",
            "--sha",
            REVISION,
            "--no-override",
            "--host",
            "demo",
            "",  # Final NUL, no extra targets or caller-only options.
        ]
        if argv != expected_argv:
            raise SystemExit(f"Unexpected CI request: {argv}")
    mode = "Warm upgrade without public cache" if previous else "Cold"
    print(
        f"{mode} AZ {version}: exact products, zero builds, two inventories, CI SHA {REVISION}.",
        flush=True,
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--source", default=".", help="Git root (.) or prepared store source"
    )
    parser.add_argument(
        "--upgrade-source", help="second prepared store source with a CLI-only change"
    )
    args = parser.parse_args()
    source = args.source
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
    scratch = root / ".cache/runs"
    scratch.mkdir(parents=True, exist_ok=True)
    if scratch.resolve() != scratch or scratch.stat().st_uid != os.getuid():
        parser.error("Expected an owned .cache/runs directory without symlinks")
    with tempfile.TemporaryDirectory(dir=scratch, prefix="release-") as tmp:
        work = Path(tmp)
        rehearse(work, describe(source))
        if args.upgrade_source:
            second = Path(args.upgrade_source)
            if second.parent != Path("/nix/store") or second.resolve() != second:
                parser.error("Use a prepared store source for the upgrade")
            upgrade = work / "upgrade"
            upgrade.mkdir()
            rehearse(upgrade, describe(args.upgrade_source), previous=work)


if __name__ == "__main__":
    main()
