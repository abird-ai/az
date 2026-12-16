"""Builder-local, disposable Nix roots. Never changes a profile or realizes an output."""

import fcntl
import json
import os
import re
import subprocess
import sys
import time
from collections import defaultdict
from pathlib import Path

HOST = r"[a-zA-Z0-9](?:[a-zA-Z0-9-]*[a-zA-Z0-9])?"
HASH = r"[0-9abcdfghijklmnpqrsvwxyz]{32}"
RUN = r"[0-9a-f]{32}"
ROOT = re.compile(rf"({HOST})\.({HASH}|pending-{RUN})")
SYSTEM = re.compile(rf"/nix/store/({HASH})-nixos-system-(?!.*\.drv$)[a-zA-Z0-9+._?=-]+")
DAY_NS = 86_400 * 1_000_000_000


def roots():
    # Names alone never authorize removal. In particular, never follow a root.
    for link in Path(".").iterdir():
        match = ROOT.fullmatch(link.name)
        if not match or not link.is_symlink():
            continue
        host, key = match.groups()
        target = os.readlink(link)
        system = SYSTEM.fullmatch(target)
        if system and (key.startswith("pending-") or key == system[1]):
            yield host, key, link, target


def prune(policy, cutoff):
    history = defaultdict(list)
    for host, key, link, _ in roots():
        used = link.lstat().st_mtime_ns
        if used <= cutoff:
            link.unlink()
        elif not key.startswith("pending-"):
            history[host].append((used, link))
    for generations in history.values():
        for _, link in sorted(generations, reverse=True)[policy["maxGenerations"] :]:
            link.unlink()


def update(policy, cutoff, operation, repo_url_hash, run, *pairs):
    if repo_url_hash != policy["repoUrlHash"] or not re.fullmatch(RUN, run):
        raise ValueError("invalid fleet cache identity")
    entries = dict(zip(pairs[::2], pairs[1::2], strict=True))
    if len(entries) * 2 != len(pairs) or not all(
        host in policy["hosts"] and re.fullmatch(HOST, host) and SYSTEM.fullmatch(path)
        for host, path in entries.items()
    ):
        raise ValueError("invalid fleet cache batch")

    pending = "pending-" + run
    if operation == "stage":
        # The target already owns acquisition protection. This extra cache pin
        # only bridges builder lease release to health and is safe to supersede.
        if not entries:
            raise ValueError("empty fleet cache batch")
        subprocess.run(
            [policy["nixStore"], "--check-validity", *entries.values()],
            check=True,
            timeout=10,
        )
        for host, key, link, _ in roots():
            if host in entries and key.startswith("pending-"):
                link.unlink()
        for host, target in entries.items():
            os.symlink(target, f"{host}.{pending}")
    elif operation == "finish":
        for host, key, link, target in roots():
            if key != pending:
                continue
            if entries.get(host) != target or link.lstat().st_mtime_ns <= cutoff:
                link.unlink()
                continue
            destination = Path(f"{host}.{SYSTEM.fullmatch(target)[1]}")
            if os.path.lexists(destination) and (
                not destination.is_symlink() or os.readlink(destination) != target
            ):
                raise ValueError("foreign fleet cache entry")
            os.utime(link, follow_symlinks=False)
            link.replace(destination)
    else:
        raise ValueError("invalid fleet cache operation")


def main(config, operation, *args):
    policy = json.loads(Path(config).read_text())
    # Scheduled pruning already holds the exclusive GC lock. Do not queue a
    # cache write behind collection or block an activation on cache availability.
    if operation != "prune":
        lock = os.open(policy["lockPath"], os.O_RDONLY)
        fcntl.flock(lock, fcntl.LOCK_SH | fcntl.LOCK_NB)
    directory = os.open(policy["directory"], os.O_DIRECTORY | os.O_NOFOLLOW)
    fcntl.flock(directory, fcntl.LOCK_EX | fcntl.LOCK_NB)
    os.fchdir(directory)
    cutoff = time.time_ns() - policy["retentionDays"] * DAY_NS
    if operation != "prune":
        update(policy, cutoff, operation, *args)
    prune(policy, cutoff)


if __name__ == "__main__":
    main(*sys.argv[1:])
