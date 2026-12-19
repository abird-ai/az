"""Retain or recover the exact AZ runtime of a signed Git revision, without builds."""

import argparse
import hashlib
import json
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path
from urllib.parse import urlencode

if not __package__:
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from lib.distribution import (
    PRODUCTS,
    SYSTEM,
    nix,
    publish,
    run,
    sha256,
    signed_cache,
    verify_cache,
)

INDEX = f"az-recovery-{SYSTEM}.json"
ARCHIVE = f"az-recovery-{SYSTEM}.nar"


def runtime(revision):
    run("git", "verify-commit", revision)
    root = Path(run("git", "rev-parse", "--show-toplevel"))
    source = f"git+{root.as_uri()}?rev={revision}"
    query = """p: {
      outputs = builtins.mapAttrs (_: v: v.outPath) { inherit (p) az-cli az-agent nixbot; };
      adapter = p.az-cli.buildNativeAdapter.outPath;
      bash = p.nixbot.releasePaths or null;
    }"""
    data = json.loads(
        nix("eval", "--json", f"{source}#packages.{SYSTEM}", "--apply", query)
    )
    outputs = data["outputs"]
    roots = list(outputs.values())
    run("nix", "store", "verify", "--offline", "--recursive", *roots)
    bash = data["bash"]
    if bash is None:
        # Before releasePaths, the join referenced the app, script and admission
        # helper in sequence. Never infer ownership from missing signatures.
        bash = []
        parent = outputs["nixbot"]
        for name in ("nixbot", "nixbot.sh", "generation-admission.bash"):
            refs = run("nix-store", "--query", "--references", parent).splitlines()
            matches = [p for p in refs if Path(p).name.partition("-")[2] == name]
            if len(matches) != 1:
                raise SystemExit(f"Expected one {name} reference from {parent}")
            parent = matches[0]
            bash.append(parent)
    owned = sorted([*roots, data["adapter"], *bash])
    closure = nix("path-info", "--recursive", *roots).splitlines()
    if not set(owned).issubset(closure):
        raise SystemExit("Refusing to sign a path outside the product closure")
    return outputs, owned


def pack(revision, output):
    outputs, owned = runtime(revision)
    output.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
    with tempfile.TemporaryDirectory(dir=output.parent) as tmp:
        stage = Path(tmp).resolve()
        cache = stage / "cache"
        # The operator approves the verifier and digest later, in a signed tag.
        with tempfile.TemporaryDirectory() as private:
            secret, verifier = Path(private) / "signer", Path(private) / "public"
            run(
                "nix-store",
                "--generate-binary-cache-key",
                f"az-recovery-{revision}-1",
                secret,
                verifier,
            )
            public = verifier.read_text().strip()
            signed_cache(cache, list(outputs.values()), owned, secret, public)
        # Cache blobs are already zstd-compressed. NAR preserves the cache layout.
        assets = stage / "assets"
        assets.mkdir(mode=0o700)
        with (assets / ARCHIVE).open("xb") as stream:
            subprocess.run(["nix-store", "--dump", cache], stdout=stream, check=True)
        index = {
            "format": 1,
            "system": SYSTEM,
            "revision": revision,
            "outputs": outputs,
            "owned": owned,
            "archiveSha256": sha256(assets / ARCHIVE),
            "publicKey": public,
        }
        (assets / INDEX).write_text(json.dumps(index, indent=2, sort_keys=True) + "\n")
        digest = sha256(assets / INDEX)
        output.mkdir(mode=0o700)
        for name in (ARCHIVE, INDEX):
            (assets / name).rename(output / name)
    print(f"{digest}  {INDEX}\nNix-Public-Key: {public}")


def verify(revision, assets, digest, public, stage):
    raw = (assets / INDEX).read_bytes()
    if hashlib.sha256(raw).hexdigest() != digest:
        raise SystemExit("Recovery index digest mismatch")
    index = json.loads(raw)
    if (index["format"], index["system"], index["revision"]) != (1, SYSTEM, revision):
        raise SystemExit("Unexpected recovery identity")
    if index["publicKey"] != public:
        raise SystemExit("Recovery verifier does not match the approved key")
    outputs, owned = index["outputs"], index["owned"]
    roots = list(outputs.values())
    if (
        set(outputs) != set(PRODUCTS)
        or len(set(roots)) != len(PRODUCTS)
        or not set(roots).issubset(owned)
    ):
        raise SystemExit("Expected the three signed products")
    (stage / INDEX).write_bytes(raw)
    cache = stage / "cache"
    # Check and unpack the same private copy, not a mutable download path.
    archive = stage / ARCHIVE
    shutil.copyfile(assets / ARCHIVE, archive)
    if sha256(archive) != index["archiveSha256"]:
        raise SystemExit("Recovery archive digest mismatch")
    with archive.open("rb") as stream:
        subprocess.run(["nix-store", "--restore", cache], stdin=stream, check=True)
    verify_cache(cache, public, owned)
    # The candidate key must not vouch for third-party dependencies.
    paths = set(
        nix("path-info", "--store", cache.as_uri(), "--recursive", *roots).splitlines()
    )
    if not paths.issuperset(owned):
        raise SystemExit("Product paths outside the recovery closure")
    deps = sorted(paths.difference(owned))
    upstream = run("nix", "config", "show", "trusted-public-keys")
    store = "local?" + urlencode({"root": stage / "empty"})
    trust = ["--option", "require-sigs", "true", "--option", "trusted-public-keys"]
    nix("copy", "--from", cache.as_uri(), "--to", store, *trust, upstream, *deps)
    nix(
        "copy",
        "--from",
        cache.as_uri(),
        "--to",
        store,
        *trust,
        public,
        "--no-recursive",
        *owned,
    )
    run(
        "nix",
        "store",
        "verify",
        "--offline",
        "--store",
        store,
        "--sigs-needed",
        "1",
        *trust,
        f"{upstream} {public}",
        "--recursive",
        *roots,
    )
    print(f"Verified {len(paths)} paths for {revision} in an empty store.")
    return outputs


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="action", required=True)
    producer = commands.add_parser(
        "pack",
        help="package existing verified products from the current Git repository",
    )
    producer.add_argument(
        "--output", type=Path, required=True, help="fresh private directory"
    )
    check = commands.add_parser(
        "verify", help="verify the download and import into a fresh, isolated Nix store"
    )
    check.add_argument("--assets", type=Path, required=True)
    check.add_argument("--index-sha256", required=True)
    check.add_argument("--public-key", required=True)
    result = check.add_mutually_exclusive_group()
    result.add_argument(
        "--publish",
        metavar="OWNER/REPO",
        help="publish only the verified copies under the existing signed recovery tag",
    )
    result.add_argument(
        "--restore-to",
        type=Path,
        help="retain the verified isolated store in this new directory",
    )
    for command in (producer, check):
        command.add_argument("revision", help="full signed Git commit")
    args = parser.parse_args()
    if not re.fullmatch("[0-9a-f]{40}", args.revision):
        parser.error("Expected the complete lowercase Git revision")
    if args.action == "pack":
        pack(args.revision, args.output)
        return
    if args.publish and not re.fullmatch(
        r"[\w-]+/[\w-][\w.-]*", args.publish, re.ASCII
    ):
        parser.error("Expected a private GitHub repository (OWNER/REPO)")
    parent = args.restore_to.parent if args.restore_to else args.assets.resolve().parent
    with tempfile.TemporaryDirectory(dir=parent) as tmp:
        stage = Path(tmp).resolve()
        outputs = verify(
            args.revision, args.assets, args.index_sha256, args.public_key, stage
        )
        print(json.dumps(outputs, indent=2))
        if args.restore_to:
            args.restore_to.mkdir(mode=0o700)
            (stage / "empty/nix").rename(args.restore_to / "nix")
        if args.publish:
            publish(
                args.revision,
                args.index_sha256,
                args.public_key,
                [stage / INDEX, stage / ARCHIVE],
                repo=args.publish,
                tag_prefix=args.publish.split("/")[1] + "-tools",
                label=f"{args.publish} tools",
            )


if __name__ == "__main__":
    main()
