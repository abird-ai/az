"""Verify a read-only download on a fresh single-user Linux runner, without credentials."""

import argparse
import json
import os
import shutil
import tempfile
from pathlib import Path

from lib.distribution import (
    BINARY,
    INDEX,
    NO_BUILD,
    SYSTEM,
    describe,
    nix,
    run,
    sha256,
    verify_cache,
)
from lib.tests.release import exercise

CACHE = "https://cache.nixos.org"
UPSTREAM = "cache.nixos.org-1:6NCHdD59X431o0gWypbMrAURkbJ16ZPMQFGspcDShjY="


def qualify(work, download, revision, digest, key, expected):
    if sha256(download / INDEX) != digest:
        raise SystemExit("Unexpected release index digest")
    index = json.loads((download / INDEX).read_bytes())
    if (index["format"], index["revision"], index["system"]) != (1, revision, SYSTEM):
        raise SystemExit("Unexpected release revision or system")
    if sha256(download / BINARY) != index["standalone"]:
        raise SystemExit("Unexpected standalone digest")

    # Never change the approved download during the missing-path test.
    cache = work / "received/cache"
    shutil.copytree(download / "cache", cache)
    paths = list(index["paths"])
    trust = ["--option", "trusted-public-keys", key, "--option", "require-sigs", "true"]
    verify_cache(cache, key, paths)
    source = index["source"]
    nix("copy", *trust, "--from", cache.as_uri(), source)
    if run("nix", "hash", "path", source) != index["narHash"]:
        raise SystemExit("Private input differs from the release")

    # Resolve public locks only on the outer runner. The inner stores start
    # without the private source, products, credentials or network.
    run("nix", "flake", "archive", *NO_BUILD, "--option", "substituters", CACHE, source)
    products = describe(source)
    owned = {source, *products["outputs"].values(), *products["support"]}
    if products["outputs"] != index["outputs"] or owned != set(paths):
        raise SystemExit("Published paths differ from the locked flake")
    info = json.loads(
        nix(
            "path-info",
            "--store",
            cache.as_uri(),
            "--json",
            "--json-format",
            "1",
            *paths,
        )
    )
    refs = {ref for record in info.values() for ref in record["references"]} - owned
    [bash] = [
        p for p in info[products["outputs"]["az-cli"]]["references"] if "-bash-" in p
    ]
    products["tools"]["bash"] = bash + "/bin/bash"
    run(
        "nix",
        "copy",
        *NO_BUILD,
        "--from",
        CACHE,
        "--to",
        (work / "stage").as_uri() + "?compression=zstd",
        "--option",
        "trusted-public-keys",
        UPSTREAM,
        *sorted(refs),
    )
    exercise(work, products, key, UPSTREAM, index, expected)
    print(f"Verified AZ {revision}: standalone and {len(paths)} private Nix paths.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("download", type=Path)
    parser.add_argument("revision")
    parser.add_argument("--index-sha256", required=True)
    parser.add_argument("--public-key", required=True)
    parser.add_argument("--standalone-version", required=True)
    args = parser.parse_args()
    if any(
        os.environ.get(name) for name in ("GH_TOKEN", "GITHUB_TOKEN", "SSH_AUTH_SOCK")
    ):
        parser.error("End the credentialed step before qualification")
    if run("nix", "--version") != "nix (Nix) 2.34.9":
        parser.error("Use the qualified Nix 2.34.9 bootstrap")
    with tempfile.TemporaryDirectory(dir=args.download.resolve().parent) as tmp:
        qualify(
            Path(tmp),
            args.download,
            args.revision,
            args.index_sha256,
            args.public_key,
            args.standalone_version,
        )


if __name__ == "__main__":
    main()
