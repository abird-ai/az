"""Exercise a pinned runtime recovery set without the deployment checkout or network."""

import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT))
from lib.distribution import nix, run, sha256
from lib.recovery import ARCHIVE, INDEX


def rehearse(work, assets, revision, digest, public):
    # Only bootstrap executables and their dependencies are visible during import.
    python = Path(sys.executable).resolve()
    client = Path(shutil.which("nix")).resolve()
    bootstrap = nix("path-info", "--recursive", python.parents[1], client.parents[1])
    trust = run("nix", "config", "show", "trusted-public-keys")
    config = f"""experimental-features = nix-command flakes
build-users-group =
builders =
max-jobs = 0
allow-import-from-derivation = false
substituters =
require-sigs = true
trusted-public-keys = {trust}"""
    # fmt: off
    box = [
        "bwrap", "--unshare-all", "--die-with-parent", "--clearenv",
        "--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp", "--dir", "/home",
        "--setenv", "HOME", "/home",
    ]
    verify = [*box, "--dir", "/nix/var", "--bind", work, "/work",
              "--setenv", "NIX_REMOTE", "local", "--setenv", "NIX_CONFIG", config,
              "--setenv", "PATH", str(client.parent)]
    for path in bootstrap.splitlines():
        verify.extend(["--ro-bind", path, path])
    for name in ("recovery.py", "distribution.py"):
        verify.extend(["--ro-bind", ROOT / "lib" / name, f"/lib/{name}"])

    def check(directory, pin, key, error=None):
        proc = subprocess.run([
            *verify, "--ro-bind", directory, "/work/download", python, "-IB",
            "/lib/recovery.py", "verify", revision, "--assets", "/work/download",
            "--index-sha256", pin, "--public-key", key, "--restore-to", "/work/result",
        ], check=False, capture_output=True, text=True)
        if error:
            if not proc.returncode or error not in proc.stderr or (work / "result").exists():
                raise SystemExit(f"Expected refusal ({error}): {proc.stderr}")
            print(f"Refused: {error}", flush=True)
        elif proc.returncode:
            raise SystemExit(proc.stderr)
        else:
            print(proc.stdout, end="", flush=True)
    # fmt: on

    if sha256(assets / INDEX) != digest:
        raise SystemExit("Unexpected input index")
    index = json.loads((assets / INDEX).read_bytes())
    bad = work / "damaged"
    bad.mkdir()
    shutil.copyfile(assets / INDEX, bad / INDEX)
    (bad / ARCHIVE).write_bytes(b"truncated")
    check(bad, digest, public, "Recovery archive digest mismatch")
    # Even a consistent index and pin cannot make a different key sign these NARs.
    wrong = public.split(":")[0] + ":" + trust.split()[0].split(":")[1]
    (bad / INDEX).write_text(json.dumps({**index, "publicKey": wrong}))
    shutil.copyfile(assets / ARCHIVE, bad / ARCHIVE)
    check(bad, sha256(bad / INDEX), wrong, "untrusted")
    check(assets, digest, public)

    # No bootstrap overlay here: even the interpreter and loader must be restored.
    store = work / "result/nix/store"
    outputs = index["outputs"]
    runtime = [*box, "--ro-bind", store, "/nix/store"]
    version = run(*runtime, outputs["az-cli"] + "/bin/az", "fleet", "version")
    if (
        not version
        or run(*runtime, outputs["nixbot"] + "/bin/nixbot", "version") != version
    ):
        raise SystemExit("Restored products disagree on fleet version")
    run(*runtime, outputs["az-agent"] + "/bin/az-agent", "--help")
    print(f"Offline AZ and Bash fleet {version}; agent help passed.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("revision")
    parser.add_argument("--assets", type=Path, required=True)
    parser.add_argument("--index-sha256", required=True)
    parser.add_argument("--public-key", required=True)
    args = parser.parse_args()
    if os.geteuid() == 0 or not shutil.which("bwrap"):
        parser.error("Run as an ordinary user with Bubblewrap")
    scratch = ROOT / ".cache/runs"
    scratch.mkdir(mode=0o700, parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=scratch) as tmp:
        rehearse(
            Path(tmp),
            args.assets.resolve(),
            args.revision,
            args.index_sha256,
            args.public_key,
        )


if __name__ == "__main__":
    main()
