"""Prepare or fetch AZ release assets. Publication and trust provisioning are separate."""

import argparse
import gzip
import hashlib
import json
import re
import shutil
import subprocess
import tempfile
from pathlib import Path
from urllib.parse import urlencode

SYSTEM = "x86_64-linux"
INDEX = f"az-{SYSTEM}.json"
BINARY = f"az-{SYSTEM}-gnu.gz"
PRODUCTS = ("az-cli", "az-agent", "nixbot")
# fmt: off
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


def sha256(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def describe(source):
    query = """p: {
      outputs = builtins.mapAttrs (_: v: v.outPath) { inherit (p) az-cli az-agent nixbot; };
      standalone = p.az-standalone.outPath;
      support = map toString ([p.az-cli.buildNativeAdapter] ++ p.nixbot.releasePaths);
      tools = builtins.listToAttrs (map (tool: {
        name = tool.pname;
        value = tool.outPath;
      }) p.az-cli.fleetRuntimeInputs);
    }"""
    products = json.loads(
        nix("eval", "--json", f"{source}#packages.{SYSTEM}", "--apply", query)
    )
    archive = json.loads(
        run("nix", "flake", "archive", "--offline", *NO_BUILD, "--json", source)
    )
    products["source"] = archive["path"]
    products["inputs"] = [node["path"] for node in archive["inputs"].values()]
    return products


def info_name(path):
    return Path(path).name.split("-", 1)[0] + ".narinfo"


def blob_name(info):
    match = re.search(r"^URL: nar/([a-z0-9]{52}\.nar\.zst)$", info, re.MULTILINE)
    if not match:
        raise SystemExit("Expected a zstd Nix cache object")
    return match[1]


def pack(products, revision, cache, secret, public, output):
    """Only sign the explicit private subset; never re-sign public dependencies."""
    roots = list(products["outputs"].values())
    owned = sorted([*roots, *products["support"], products["source"]])
    # A binary cache refuses dangling references, even for --no-recursive.
    # Prime it locally; none of these paths become release assets.
    deps = set(nix("path-info", "--recursive", *roots).splitlines()).difference(owned)
    nix("copy", "--to", cache.as_uri() + "?compression=zstd", *sorted(deps))
    options = urlencode({"compression": "zstd", "secret-key": str(secret)})
    nix("copy", "--no-recursive", "--to", f"{cache.as_uri()}?{options}", *owned)
    run(
        "nix",
        "store",
        "verify",
        "--offline",
        "--store",
        cache.as_uri(),
        "--option",
        "trusted-public-keys",
        public,
        "--sigs-needed",
        "1",
        *owned,
    )

    output.mkdir(mode=0o700)
    binary = output / BINARY
    with (
        (Path(products["standalone"]) / "bin/az").open("rb") as src,
        binary.open("xb") as dest,
        gzip.GzipFile(filename="", mode="wb", fileobj=dest, mtime=0) as stream,
    ):
        shutil.copyfileobj(src, stream)
    entries = {}
    for path in owned:
        info = (cache / info_name(path)).read_text()
        name = blob_name(info)
        shutil.copyfile(cache / "nar" / name, output / name)
        entries[path] = {"info": info, "sha256": sha256(output / name)}
    index = {
        "format": 1,
        "system": SYSTEM,
        "revision": revision,
        "source": products["source"],
        "narHash": run("nix", "hash", "path", products["source"]),
        "outputs": products["outputs"],
        "standalone": sha256(binary),
        "paths": entries,
    }
    (output / INDEX).write_text(json.dumps(index, indent=2, sort_keys=True) + "\n")
    return sha256(output / INDEX)


def fetch(revision, digest, kind, output, download, reuse=None):
    """The exact index digest must come from a trusted pin, not the release server."""
    output.mkdir(mode=0o700)
    with tempfile.TemporaryDirectory(dir=output) as tmp:
        work = Path(tmp)

        def checked(name, expected, relative):
            dest = work / relative
            previous = reuse / relative if reuse and name.endswith(".nar.zst") else None
            if previous and previous.is_file() and not previous.is_symlink():
                shutil.copyfile(previous, dest)
            else:
                download(name, dest)
            if sha256(dest) != expected:
                raise SystemExit(f"Digest mismatch: {name}")
            return dest

        index = json.loads(checked(INDEX, digest, INDEX).read_bytes())
        if (index["format"], index["system"], index["revision"]) != (
            1,
            SYSTEM,
            revision,
        ):
            raise SystemExit("Unexpected AZ release identity")
        if kind == "standalone":
            checked(BINARY, index["standalone"], BINARY).rename(output / BINARY)
        else:
            cache = work / "cache"
            (cache / "nar").mkdir(parents=True)
            (cache / "realisations").mkdir()
            (cache / "log").mkdir()
            (cache / "nix-cache-info").write_text("StoreDir: /nix/store\n")
            for path, entry in index["paths"].items():
                name = blob_name(entry["info"])
                checked(name, entry["sha256"], Path("cache/nar") / name)
                (cache / info_name(path)).write_text(entry["info"])
            cache.rename(output / "cache")
        (work / INDEX).rename(output / INDEX)
    return index


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="action", required=True)
    producer = commands.add_parser(
        "pack", help="prepare already-qualified paths, never build or upload"
    )
    producer.add_argument("--key-file", type=Path, required=True)
    producer.add_argument("--public-key", required=True)
    consumer = commands.add_parser(
        "fetch", help="download from a private release with read-only gh access"
    )
    consumer.add_argument("kind", choices=("standalone", "nix"))
    consumer.add_argument("--index-sha256", required=True)
    consumer.add_argument(
        "--reuse", type=Path, help="previous verified Nix download directory"
    )
    for sub in [producer, consumer]:
        sub.add_argument("revision", help="reviewed full Git commit")
        sub.add_argument(
            "--output", type=Path, required=True, help="new private directory"
        )
    args = parser.parse_args()
    rev = args.revision
    if not re.fullmatch("[0-9a-f]{40}", rev):
        parser.error("Expected the complete lowercase Git revision")
    if args.action == "fetch":

        def download(name, dest):
            run(
                "gh",
                "release",
                "download",
                f"az-{rev}",
                "--repo",
                "github.com/abird-ai/az",
                "--pattern",
                name,
                "--output",
                dest,
            )

        fetch(rev, args.index_sha256, args.kind, args.output, download, args.reuse)
        return

    root = Path(__file__).resolve().parents[1]
    if (
        Path.cwd() != root
        or run("git", "rev-parse", "HEAD") != rev
        or run("git", "status", "--porcelain")
    ):
        parser.error("Run in the clean, reviewed AZ checkout at the specified revision")
    run("git", "verify-commit", rev)
    key = args.key_file.resolve(strict=True)
    if (
        key.is_relative_to(root)
        or key.is_relative_to("/nix/store")
        or not key.is_file()
        or key.stat().st_mode & 0o077
    ):
        parser.error("Use a private signer file outside the checkout and store")
    products = describe(f"git+file://{root}?rev={rev}")
    args.output.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=args.output.parent) as tmp:
        digest = pack(
            products,
            rev,
            Path(tmp).resolve() / "cache",
            key,
            args.public_key,
            args.output,
        )
    print(f"{digest}  {INDEX}")


if __name__ == "__main__":
    main()
