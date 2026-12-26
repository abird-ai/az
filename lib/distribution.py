"""Prepare, verify and fetch AZ assets. Only verify --publish writes to GitHub."""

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
from urllib.request import urlopen

AZ_REPO = "abird-ai/az"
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


def verify_cache(cache, public, paths):
    if not re.fullmatch(r"az-[a-zA-Z0-9.-]+:[A-Za-z0-9+/]{43}=", public):
        raise SystemExit("Expected one AZ cache public key")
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
        *paths,
    )


def signed_cache(cache, roots, owned, secret, public):
    """Seed dependencies first; sign only the explicit product-owned paths."""
    # A binary cache refuses dangling references, even for --no-recursive.
    deps = set(nix("path-info", "--recursive", *roots).splitlines()).difference(owned)
    nix("copy", "--to", cache.as_uri() + "?compression=zstd", *sorted(deps))
    options = urlencode({"compression": "zstd", "secret-key": str(secret)})
    nix("copy", "--no-recursive", "--to", f"{cache.as_uri()}?{options}", *owned)
    verify_cache(cache, public, owned)


def check_retained_paths(owned, retained):
    """Do not sign a second NAR for an already distributed store path."""
    hashes = {}
    for filename, digest in retained:
        data = Path(filename).read_bytes()
        if hashlib.sha256(data).hexdigest() != digest:
            raise SystemExit(f"Retained index digest mismatch: {filename}")
        index = json.loads(data)
        if (
            index["format"] != 1
            or index["system"] != SYSTEM
            or any(index["outputs"][name] not in index["paths"] for name in PRODUCTS)
        ):
            raise SystemExit(f"Unexpected retained AZ index: {filename}")
        for path in owned:
            if path not in index["paths"]:
                continue
            if path not in hashes:
                hashes[path] = run("nix", "hash", "path", "--format", "nix32", path)
            info = index["paths"][path]["info"]
            if re.findall(r"(?m)^NarHash: (.*)$", info) != [f"sha256:{hashes[path]}"]:
                raise SystemExit(f"Conflicting NAR for {path} against {filename}")


def pack(products, revision, cache, secret, public, output, *, retained):
    roots = list(products["outputs"].values())
    owned = sorted([*roots, *products["support"], products["source"]])
    check_retained_paths(owned, retained)
    signed_cache(cache, roots, owned, secret, public)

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
        if kind in ("standalone", "both"):
            checked(BINARY, index["standalone"], BINARY)
        if kind in ("nix", "both"):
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
        if kind in ("standalone", "both"):
            (work / BINARY).rename(output / BINARY)
        (work / INDEX).rename(output / INDEX)
    return index


def publish(revision, digest, public, files, *, recovery_repo=None):
    # Only AZ releases are public. Recovery bundles belong to a private consumer.
    if recovery_repo is None:
        repo = AZ_REPO
        visibility = "public"
        tag = f"az-{revision}"
        label = "AZ"
    else:
        repo = recovery_repo
        visibility = "private"
        tag = f"{repo.split('/')[1]}-tools-{revision}"
        label = f"{repo} tools"

    # A separate operator approves the exact index in a signed tag. Never
    # create a tag, overwrite a release or enable repository settings here.
    ref = f"refs/tags/{tag}"
    run("git", "verify-commit", revision)
    run("git", "verify-tag", ref)
    if (
        run("git", "rev-parse", f"{ref}^{{commit}}") != revision
        or run("git", "for-each-ref", "--format=%(contents:subject)", ref)
        != f"{label} {revision} {digest}"
        or f"Nix-Public-Key: {public}"
        not in run("git", "for-each-ref", "--format=%(contents:body)", ref).splitlines()
    ):
        raise SystemExit(
            "Signed tag does not approve this revision, index and verifier"
        )

    def api(path):
        return json.loads(
            run("gh", "api", "--hostname", "github.com", f"repos/{repo}{path}")
        )

    target = api("")
    if target["full_name"] != repo or target.get("visibility") != visibility:
        raise SystemExit(f"Require {visibility} {repo}")
    if api(f"/git/ref/tags/{tag}")["object"]["sha"] != run("git", "rev-parse", ref):
        raise SystemExit("Published tag differs from the approved local tag")
    print(
        run(
            "gh",
            "release",
            "create",
            tag,
            "--repo",
            f"github.com/{repo}",
            "--verify-tag",
            "--latest=false",
            "--title",
            f"{label} {revision[:12]}",
            "--notes",
            run(
                "git",
                "for-each-ref",
                "--format=%(contents:subject)%0a%0a%(contents:body)",
                ref,
            ),
            *files,
        )
    )


def approve(args):
    # Upload only the verified copies. Never glob the signing host's output.
    with tempfile.TemporaryDirectory(dir=args.assets.resolve().parent) as tmp:
        checked = Path(tmp) / "verified"
        index = fetch(
            args.revision,
            args.index_sha256,
            "both",
            checked,
            lambda name, dest: shutil.copyfile(args.assets / name, dest),
        )
        cache = checked / "cache"
        verify_cache(cache, args.public_key, index["paths"])
        files = [checked / INDEX, checked / BINARY]
        files.extend(sorted((cache / "nar").iterdir()))
        print(f"Verified {len(files)} assets for {args.revision} ({args.index_sha256})")
        if args.publish:
            publish(args.revision, args.index_sha256, args.public_key, files)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="action", required=True)
    producer = commands.add_parser(
        "pack", help="prepare already-qualified paths, never build or upload"
    )
    producer.add_argument("--key-file", type=Path, required=True)
    producer.add_argument("--public-key", required=True)
    producer.add_argument(
        "--against",
        action="append",
        nargs=2,
        metavar=("INDEX", "SHA256"),
        required=True,
        help="retained index and independently approved digest; repeat for each supported release",
    )
    consumer = commands.add_parser(
        "fetch", help="download public AZ release assets without GitHub credentials"
    )
    consumer.add_argument("kind", choices=("standalone", "nix", "both"))
    approval = commands.add_parser(
        "verify", help="check a local release before separate publication"
    )
    approval.add_argument("--assets", type=Path, required=True)
    approval.add_argument("--public-key", required=True)
    approval.add_argument(
        "--publish",
        action="store_true",
        help=f"publish approved files to public {AZ_REPO} under the existing signed tag",
    )
    for sub in [approval, consumer]:
        sub.add_argument("--index-sha256", required=True)
    consumer.add_argument(
        "--reuse", type=Path, help="previous verified Nix download directory"
    )
    for sub in [producer, consumer, approval]:
        sub.add_argument("revision", help="reviewed full Git commit")
    for sub in [producer, consumer]:
        sub.add_argument(
            "--output", type=Path, required=True, help="new private directory"
        )
    args = parser.parse_args()
    rev = args.revision
    if not re.fullmatch("[0-9a-f]{40}", rev):
        parser.error("Expected the complete lowercase Git revision")
    if args.action != "pack" and not re.fullmatch("[0-9a-f]{64}", args.index_sha256):
        parser.error("Expected the approved index SHA-256")
    if args.action == "verify":
        approve(args)
        return
    if args.action == "fetch":

        def download(name, dest):
            url = f"https://github.com/{AZ_REPO}/releases/download/az-{rev}/{name}"
            try:
                with urlopen(url, timeout=60) as src, dest.open("xb") as out:
                    shutil.copyfileobj(src, out)
            except OSError as error:
                raise SystemExit(f"Download failed for {name}: {error}") from error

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
            retained=args.against,
        )
    print(f"{digest}  {INDEX}")


if __name__ == "__main__":
    main()
