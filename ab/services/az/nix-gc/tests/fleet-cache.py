"""Exercise the real helper and Nix's reachability graph in a private store."""

import fcntl
import hashlib
import json
import os
import subprocess
import sys
import tempfile
import time
from pathlib import Path

helper = sys.argv[1]
repo = hashlib.sha256(b"ssh://git@repo.invalid/team/project").hexdigest()
run = "1" * 32
other = "2" * 32


def nix(*args):
    return subprocess.check_output(["nix-store", *args], text=True).strip()


def cache(operation, *args, success=True):
    status = subprocess.run(
        [sys.executable, "-I", helper, config, operation, *args],
        check=success,
        capture_output=not success,
    )
    assert (status.returncode == 0) == success, args


def publish(target):
    args = [repo, run, "app", target]
    cache("stage", *args)
    cache("finish", *args)


def age(path, days):
    t = time.time() - days * 86400
    os.utime(path, (t, t), follow_symlinks=False)


with tempfile.TemporaryDirectory(dir=Path.cwd()) as tmp:
    store = Path(tmp)
    os.environ["NIX_REMOTE"] = f"local?root={store}"
    objects = []
    for index in range(5):
        source = store / f"nixos-system-app-{index}"
        source.write_text(str(index))
        objects.append(nix("--add", source))
    a, b, c, d, e = objects
    lock = store / "nix/var/nix"
    directory = lock / "gcroots/az/fleet/z"
    directory.mkdir(parents=True)
    config = store / "policy.json"
    policy = {
        "directory": str(directory),
        "lockPath": str(lock),
        "nixStore": "nix-store",
        "repoUrlHash": repo,
        "hosts": ["app", "peer"],
        "maxGenerations": 3,
        "retentionDays": 14,
    }
    config.write_text(json.dumps(policy))

    def link(host, path):
        return directory / (host + "." + Path(path).name[:32])

    cache("stage", repo, run, "peer", e)
    # A different repository cannot supersede or finish the same host's pin.
    wrong = hashlib.sha256(b"ssh://git@repo.invalid/other/project").hexdigest()
    cache("stage", wrong, other, "peer", a, success=False)
    cache("finish", wrong, run, "peer", e, success=False)
    assert (directory / f"peer.pending-{run}").is_symlink()
    cache("finish", repo, run, "peer", e)
    for target in [a, b, c]:
        publish(target)
    age(link("app", a), 13)
    age(link("app", b), 12)
    age(link("app", c), 11)
    publish(a)
    publish(d)
    assert set(nix("--gc", "--print-live").splitlines()) == {a, c, d, e}
    assert set(nix("--gc", "--print-dead").splitlines()) == {b}
    assert len(list(directory.iterdir())) == 4

    # A late receipt cannot publish a superseded pin. Failure drops only its pin.
    cache("stage", repo, run, "app", b)
    cache("stage", repo, other, "app", e)
    cache("finish", repo, run, "app", b)
    cache("finish", repo, other)
    assert not link("app", b).is_symlink() and not link("app", e).is_symlink()
    cache("stage", repo, run, "../peer", a, success=False)
    fd = os.open(lock, os.O_RDONLY)
    fcntl.flock(fd, fcntl.LOCK_EX)
    cache("stage", repo, run, "app", b, success=False)
    os.close(fd)
    cache("stage", repo, run, "app", b)
    age(directory / f"app.pending-{run}", 15)
    cache("finish", repo, run, "app", b)
    assert not link("app", b).is_symlink()
    age(link("app", c), 15)
    age(link("peer", e), 13)
    policy["hosts"].remove("peer")
    config.write_text(json.dumps(policy))
    cache("prune")
    assert set(nix("--gc", "--print-live").splitlines()) == {a, d, e}
    age(link("app", a), 1)
    policy.update(maxGenerations=1, retentionDays=7)
    config.write_text(json.dumps(policy))
    cache("prune")
    assert set(nix("--gc", "--print-live").splitlines()) == {d}
    age(link("app", d), 8)
    foreign = link("peer", b)
    foreign.symlink_to(a)
    age(foreign, 28)
    cache("prune")
    assert list(directory.iterdir()) == [foreign] and os.readlink(foreign) == a
