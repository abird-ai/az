#!/usr/bin/env python3
"""Shared private page-log reader; durable cursors and explicit ambiguous delivery."""

import argparse
from contextlib import contextmanager
import datetime
import fcntl
import hashlib
import http.client
import ipaddress
import json
import os
from pathlib import Path
import re
import stat
import sys
import time
from urllib.parse import unquote, urlsplit

# The current producer bounds fields before JSON escaping. Also accept
# retained legacy records from the bundled nginx 8 x 8KiB header envelope,
# including worst-case JSON escaping. Larger/malformed envelopes are faults.
MAX_LINE = 512 * 1024
MAX_PATH = 2048
MAX_AGENT = 512
MAX_REFERRER = 2048
MAX_BROWSER_BATCH_BYTES = 4096
MAX_BROWSER_EVENTS = 16
BROWSER_MAX_AGE_SECONDS = 24 * 60 * 60
BATCH_SIZE = 500
PREFIX_BYTES = 256
WORK_SLICE_BATCHES = 20
WORK_SLICE_SECONDS = 5
COALESCE_SECONDS = 2
RETRY_MAX_SECONDS = 120
# PSI "some" measures wall-clock time with at least one stalled task.
PRESSURE_LIMITS = {"cpu": 20.0, "memory": 5.0, "io": 10.0}


class ImportFailure(Exception):
    pass


class PendingDelivery(ImportFailure):
    """A missing or partial collector receipt: never automatically resend."""


class CollectorUnavailable(ImportFailure):
    def __init__(self, message, *, retry_after=0):
        super().__init__(message)
        self.retry_after = retry_after


class PressureDeferred(ImportFailure):
    pass


def pressure_high():
    """Prefer the serving cgroup namespace; fall back to host PSI."""
    for resource, limit in PRESSURE_LIMITS.items():
        for path in (f"/sys/fs/cgroup/{resource}.pressure", f"/proc/pressure/{resource}"):
            try:
                with open(path, encoding="ascii") as stream:
                    line = next(line for line in stream if line.startswith("some "))
                    average = next(v for v in line.split() if v.startswith("avg10="))
                if float(average.partition("=")[2]) >= limit:
                    return True
                break
            except (OSError, ValueError, StopIteration):
                continue
    return False


def sync_directory(path):
    directory = os.open(path, os.O_DIRECTORY)
    try:
        os.fsync(directory)
    finally:
        os.close(directory)


def save(path, value):
    """Publish under the directory's writer lock; reuse staging after a crash."""
    temporary = path.parent / ".write.tmp"
    temporary.unlink(missing_ok=True)
    fd = os.open(temporary, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    try:
        with os.fdopen(fd, "w") as stream:
            json.dump(value, stream, separators=(",", ":"))
            stream.flush()
            os.fsync(stream.fileno())
        os.replace(temporary, path)
        sync_directory(path.parent)
    finally:
        temporary.unlink(missing_ok=True)


def unsafe_url_characters(value):
    return any(ord(char) < 32 or ord(char) == 127 or char in "\\?#\ufffd" for char in value)


def eligible_path(path):
    # Retain the original safe URL spelling, including escaped UTF-8. Decode
    # once for classification, matching nginx; reject ambiguous spellings
    # rather than merging unrelated paths or truncating an escaped identity.
    try:
        if (
            not path.startswith("/")
            or len(path) > MAX_PATH
            or len(path.encode("utf-8")) > MAX_PATH
            or " " in path
            or re.search(r"%(?![0-9a-fA-F]{2})", path)
            or unsafe_url_characters(path)
        ):
            return False
        decoded = unquote(path, errors="strict")
        if (
            unsafe_url_characters(decoded)
            or "//" in decoded
            or any(part in (".", "..") for part in decoded.split("/"))
        ):
            return False
        return re.match(r"^/(?:api|auth|oauth2|_uauth|_telemetry|internal)(?:/|$)", decoded) is None
    except (UnicodeError, ValueError):
        return False


def referrer_origin(value):
    # A browser normally sends ASCII/punycode hosts. Do not export arbitrary
    # authorities (userinfo, invalid DNS labels, controls or IPv6 scopes).
    try:
        if any(ord(char) < 32 or ord(char) == 127 or char in "\\\ufffd" for char in value):
            return ""
        ref = urlsplit(value)
        host = ref.hostname
        if (
            ref.scheme not in ("http", "https")
            or not host
            or ref.username is not None
            or ref.password is not None
        ):
            return ""
        if "%" in host:
            return ""
        try:
            address = ipaddress.ip_address(host)
            host = f"[{address}]" if address.version == 6 else str(address)
        except ValueError:
            host = host.removesuffix(".")
            if len(host) > 253 or not all(
                re.fullmatch(r"[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?", label)
                for label in host.split(".")
            ):
                return ""
        if ref.port == 0:
            return ""
        origin = f"{ref.scheme}://{host}" + (f":{ref.port}" if ref.port else "")
        return origin if len(origin.encode("utf-8")) <= MAX_REFERRER else ""
    except (UnicodeError, ValueError):
        return ""


def decode_record(line):
    try:
        record = json.loads(
            line.decode("utf-8", errors="replace") if isinstance(line, bytes) else line
        )
        if not isinstance(record, dict):
            raise ValueError()
        return record
    except (ValueError, TypeError, RecursionError):
        raise ImportFailure("invalid telemetry record; cursor preserved") from None


def parse_stamp(stamp):
    parsed = datetime.datetime.fromisoformat(stamp.replace("Z", "+00:00"))
    if parsed.utcoffset() is None:
        raise ValueError()
    return parsed


def pageview(line):
    """Legacy single-record interface, also used by maintenance/tests."""
    return document_pageview(decode_record(line))


def request_metadata(record):
    # These fields belong to the producer, not the browser batch.
    try:
        stamp, ip, agent, referrer = (
            record[name] for name in ("time", "ip", "user_agent", "referrer")
        )
        if not all(isinstance(value, str) for value in (stamp, ip, agent, referrer)):
            raise ValueError()
        received = parse_stamp(stamp)
        if "%" in ip:
            raise ValueError()
        address = ipaddress.ip_address(ip)
    except (KeyError, TypeError, ValueError, AttributeError, OverflowError):
        raise ImportFailure("invalid telemetry record; cursor preserved") from None
    return received, address, agent, referrer


def document_pageview(record):
    _, address, agent, referrer = request_metadata(record)
    path = record.get("path")
    if not isinstance(path, str):
        raise ImportFailure("invalid telemetry record; cursor preserved")
    stamp = record["time"]
    if not eligible_path(path):
        return None
    return normalized_hit(record, path, stamp, address, agent, referrer)


def normalized_hit(record, path, stamp, address, agent, referrer):
    # Bound and sanitize client fields independently; malformed text must not
    # poison a collector batch (e.g. NUL cannot enter PostgreSQL text).
    agent = "".join(
        " " if ord(char) < 32 or ord(char) == 127 else char
        for char in agent[:MAX_AGENT]
    )
    agent = agent.encode("utf-8", errors="replace")[:MAX_AGENT].decode("utf-8", errors="ignore")
    language = record.get("language", "")
    if not isinstance(language, str) or not re.fullmatch(r"[A-Za-z]{2,3}", language):
        language = ""
    hit = {
        "path": path,
        "time": stamp,
        "ip": str(address),
        "user_agent": agent,
        "referrer": referrer_origin(referrer),
    }
    if language:
        hit["language"] = language.lower()
    return hit


def pageviews(line, browser_routes=frozenset()):
    """One source record is atomic at the cursor/delivery boundary."""
    record = decode_record(line)
    if record.get("kind") != "pageview.batch":
        if "kind" in record:
            raise ImportFailure("unknown telemetry record kind; cursor preserved")
        hit = document_pageview(record)
        return [hit] if hit is not None else []
    received, address, agent, referrer = request_metadata(record)
    raw = record.get("batch")
    # Malformed client metadata is ineligible, not a damaged producer log.
    if not browser_routes or not isinstance(raw, str) or len(raw) > MAX_BROWSER_BATCH_BYTES:
        return []
    if not raw.isascii():
        return []
    try:
        events = json.loads(raw)
    except (ValueError, RecursionError):
        return []
    if not isinstance(events, list) or not 1 <= len(events) <= MAX_BROWSER_EVENTS:
        return []
    hits = []
    for event in events:
        if not isinstance(event, list) or not 2 <= len(event) <= 4:
            continue
        path, timestamp, *extra = event
        # A trailing integer is optional; old outboxes only carried a referrer.
        width = extra.pop() if extra and type(extra[-1]) is int else None
        if len(extra) > 1 or (extra and not isinstance(extra[0], str)):
            continue
        referrer = extra[0] if extra else ""
        if (not isinstance(path, str) or path not in browser_routes
                or not eligible_path(path) or type(timestamp) is not int):
            continue
        # The original observation time, bounded by the trusted receive time.
        try:
            observed = datetime.datetime.fromtimestamp(timestamp, datetime.timezone.utc)
            age = (received - observed).total_seconds()
        except (ValueError, OverflowError, OSError):
            continue
        if not -60 <= age <= BROWSER_MAX_AGE_SECONDS:
            continue
        # Do not invent historical location/session data for offline uploads.
        # Near-current uploads use nginx's observed address; delayed ones have
        # no IP-derived session or location attribution.
        hit = normalized_hit(
            record, path, min(observed, received).isoformat(), address, agent, referrer
        )
        if width is not None and 0 < width <= 32767:
            hit["width"] = width
        if age > 60:
            hit["delayed"] = True
        hits.append(hit)
    return hits


def fingerprint(stream, length):
    stream.seek(0)
    return hashlib.sha256(stream.read(length)).hexdigest()


def file_identity(info):
    # One log family, including its renamed rotations. Device numbers are boot-local.
    return str(info.st_ino)


def cursor_for(cursors, file_id, path):
    cursor = cursors.get(file_id, {"offset": 0})
    if cursor.get("retired_name", path.name) != path.name:
        if cursor.get("observed_size") != cursor["offset"]:
            raise ImportFailure("unread retired log disappeared; restore it before retry")
        return {"offset": 0}  # Managed unlink; a new file reused the inode.
    return cursor


def log_inventory(log_file):
    files = [
        path for path in log_file.parent.glob(log_file.name + "*")
        if path.name == log_file.name or path.name.startswith(log_file.name + ".")
    ]
    if not files:
        raise ImportFailure("analytics log is unavailable")
    inventory = {}
    identities = set()
    for path in files:
        if path.suffix in (".gz", ".xz", ".zst", ".bz2"):
            raise ImportFailure("compressed analytics log found; retain uncompressed logs")
        info = path.lstat()
        identity = file_identity(info)
        if not stat.S_ISREG(info.st_mode) or identity in identities:
            raise ImportFailure("analytics logs must be distinct regular files")
        identities.add(identity)
        inventory[path] = (identity, info)
    return inventory


@contextmanager
def checked_log(path, cursor, inventoried):
    """Open the inventoried inode and verify the saved size and bounded prefix."""
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as stream:
        info = os.fstat(stream.fileno())
        if not stat.S_ISREG(info.st_mode):
            raise ImportFailure("analytics log must be a regular file")
        if not os.path.samestat(info, inventoried):
            raise ImportFailure("log rotated while opening; retry next run")
        offset = cursor.get("offset", 0)
        if info.st_size < max(offset, cursor.get("observed_size", 0)):
            raise ImportFailure(
                "log truncated; use rename/reopen rotation, not copytruncate"
            )
        prefix_size = cursor.get("prefix_size", 0)
        if type(prefix_size) is not int or not 0 <= prefix_size <= min(info.st_size, PREFIX_BYTES):
            raise ImportFailure("invalid cursor prefix size; cursor preserved")
        if prefix_size and fingerprint(stream, prefix_size) != cursor.get("prefix"):
            raise ImportFailure(
                "log identity reused or content changed; cursor preserved"
            )
        yield stream, info.st_size


def batch(path, cursor, batch_size, inventoried, browser_routes=frozenset(), *, saved_end=None):
    with checked_log(path, cursor, inventoried) as (stream, size):
        offset = cursor.get("offset", 0)
        limit = size
        if saved_end is not None:
            limit, observed = saved_end["offset"], saved_end["observed_size"]
            if type(limit) is not int or type(observed) is not int or not offset < limit <= observed <= size:
                raise ImportFailure("invalid in-flight log range; cursor preserved")
            size = observed
        stream.seek(offset)
        hits = []
        lines = skipped = 0
        while lines < batch_size and len(hits) < batch_size and offset < limit:
            line = stream.readline(min(MAX_LINE + 1, limit - offset))
            if len(line) > MAX_LINE:
                raise ImportFailure("analytics record too large; cursor preserved")
            if not line or not line.endswith(b"\n"):
                break
            decoded = pageviews(line, browser_routes)
            if len(decoded) > batch_size:
                raise ImportFailure("source batch exceeds collector capacity; cursor preserved")
            if len(hits) + len(decoded) > batch_size:
                break  # Leave the complete record for the next request.
            hits.extend(decoded)
            skipped += not decoded
            lines += 1
            offset = stream.tell()
        prefix_size = min(size, PREFIX_BYTES)
        next_cursor = {
            "offset": offset,
            "observed_size": size,
            "prefix_size": prefix_size,
            "prefix": fingerprint(stream, prefix_size),
            "skipped": cursor.get("skipped", 0) + skipped,
        }
        if "retired_name" in cursor:
            next_cursor["retired_name"] = cursor["retired_name"]
        if os.fstat(stream.fileno()).st_size < size:
            raise ImportFailure("log truncated while reading; cursor preserved")
        return next_cursor, hits, lines


def recovery_hit(hit, collect_language):
    hit = hit.copy()
    if hit.get("delayed"):
        hit.pop("ip", None)
    if not collect_language:
        hit.pop("language", None)
    return hit


def hold_batch(state_path, state, hits, reason, *, collect_language):
    """Save the batch before advancing; a crash rewrites the same ID, never resends."""
    pending = state["pending"]
    file_id, end = pending["file"], pending["next"]
    number = state.get("unconfirmed_batches", 0)
    save(state_path.with_name(f"unconfirmed-{number}.json"), {
        "source": state["source"], "file": file_id,
        "start": state["cursors"][file_id]["offset"], "end": end["offset"],
        "hits": [recovery_hit(hit, collect_language) for hit in hits],
        "reconstructed_with_current_routes": "browserRoutes" not in pending,
    })
    state["unconfirmed_batches"] = number + 1
    state["unconfirmed_views"] = state.get("unconfirmed_views", 0) + len(hits)
    print(f"Warning: {reason}; held batch {number} ({len(hits)} views)", file=sys.stderr)


def advance(state_path, state, file_id, cursor):
    state["cursors"][file_id] = cursor
    state["pending"] = None
    save(state_path, state)


def recover_inflight(state_path, state, inventory, routes, collect_language):
    # The old reader (or a crash) may have left only a byte range, not a response.
    pending = state["pending"]
    file_id, end = pending["file"], pending["next"]
    path = next((p for p, (identity, _) in inventory.items() if identity == file_id), None)
    if path is None:
        raise ImportFailure("unconfirmed source missing; restore retained log")
    cursor = cursor_for(state["cursors"], file_id, path)
    routes = frozenset(pending.get("browserRoutes", routes))
    # Reconstruct the saved range, not a new request sized by today's adapter.
    count = pending["count"]
    if type(count) is not int or count <= 0:
        raise ImportFailure("invalid in-flight view count; cursor preserved")
    budget = count + end.get("skipped", 0) - cursor.get("skipped", 0)
    recovered, hits, _ = batch(path, cursor, budget, inventory[path][1], routes, saved_end=end)
    if recovered != end or len(hits) != count:
        raise ImportFailure("unconfirmed source range changed; cursor preserved")
    hold_batch(state_path, state, hits, "no receipt for interrupted batch",
               collect_language=pending.get("collectLanguage", collect_language))
    advance(state_path, state, file_id, end)


def handle_held(directory, state, action, deliver):
    verb, number = action
    path = directory / f"unconfirmed-{number}.json"
    # An archive is actionable only after its scan checkpoint has committed.
    if not 0 <= number < state.get("unconfirmed_batches", 0) or not path.is_file():
        raise ImportFailure("no such held batch for this reader")
    held = json.loads(path.read_text())
    if held["source"] != state["source"]:
        raise ImportFailure("held batch belongs to another source")
    if verb == "retry":
        deliver(held["hits"])  # No receipt? Leave the file for the operator.
    elif verb != "discard":
        raise ImportFailure("unknown held-batch action")
    path.unlink()
    sync_directory(directory)
    if verb == "retry":
        (directory / "last-success").touch()
    print(f"Held batch {number}: {'collector acknowledged retry' if verb == 'retry' else 'discarded'}")


def valid_totals(state):
    batches, views = state.get("unconfirmed_batches", 0), state.get("unconfirmed_views", 0)
    return type(batches) is int and type(views) is int and 0 <= batches <= views


def cursor_source(adapter, settings):
    """Version-1 source identity. Runtime tuning and credentials never belong here."""
    fields = {
        "goatcounter": ("siteHost",),
        "umami": ("websiteId", "hostname"),
    }[adapter]
    return {key: settings[key] for key in ("logFile", "address", "port", *fields)}


def run(config, state_dir, identity, deliver, action=None, *, batch_size=BATCH_SIZE):
    if action or not config.get("background"):
        return drain_slice(config, state_dir, identity, deliver, action, batch_size=batch_size)

    # Stay active only while draining/deferred; systemd coalesces path
    # notifications during this time. Never sleep with the cursor lock held.
    time.sleep(COALESCE_SECONDS)
    delay = COALESCE_SECONDS
    while True:
        try:
            processed = drain_slice(
                config, state_dir, identity, deliver,
                batch_size=batch_size, admit=pressure_high,
            )
            if not processed:
                return
            delay = COALESCE_SECONDS
            # Yield between slices so maintenance can acquire the cursor lock.
            time.sleep(COALESCE_SECONDS if processed < WORK_SLICE_BATCHES else 0.05)
        except (CollectorUnavailable, PressureDeferred) as error:
            if delay == COALESCE_SECONDS:
                print(f"Telemetry deferred: {error}", file=sys.stderr)
            wait = max(delay, getattr(error, "retry_after", 0))
            time.sleep(wait)
            delay = min(RETRY_MAX_SECONDS, delay * 2)


def migrate_v1(state, inventory):
    """Drop the boot-local device from v1 keys, without changing any byte offsets."""
    cursors = state["cursors"]
    inodes = {}
    for key in cursors:
        if not re.fullmatch(r"[0-9]+:[0-9]+", key):
            raise ImportFailure("invalid legacy file identity; cursor preserved")
        inodes[key] = key.split(":")[1]
    if len(set(inodes.values())) != len(inodes):
        raise ImportFailure("ambiguous legacy inode; cursor preserved")
    by_inode = {inode: cursors[key] for key, inode in inodes.items()}
    # Check all retained files before publishing new keys or sending anything.
    for path, (inode, info) in inventory.items():
        if inode in by_inode:
            with checked_log(path, by_inode[inode], info):
                pass
    if state.get("active") is not None:
        state["active"] = inodes[state["active"]]
    if state["pending"] is not None:
        state["pending"]["file"] = inodes[state["pending"]["file"]]
    state.update(version=2, cursors=by_inode)


def drain_slice(config, state_dir, identity, deliver, action=None, *,
                batch_size=BATCH_SIZE, admit=lambda: False):
    state_dir.mkdir(mode=0o700, parents=True, exist_ok=True)
    if state_dir.stat().st_mode & 0o077:
        raise ImportFailure("state directory must be private (0700)")
    state_path = state_dir / "state.json"
    with (state_dir / "lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        state = (
            json.loads(state_path.read_text())
            if state_path.exists()
            else {
                "version": 2,
                "source": identity,
                "cursors": {},
                "pending": None,
            }
        )
        if state.get("version") not in (1, 2) or state.get("source") != identity:
            raise ImportFailure(
                "state source differs; use a separate importer state directory"
            )
        if not valid_totals(state):
            raise ImportFailure("invalid unconfirmed batch counters; cursor preserved")
        if action:
            return handle_held(state_dir, state, action, deliver)
        log_file = Path(config["logFile"])
        inventory = log_inventory(log_file)
        legacy = state["version"] == 1
        if legacy:
            migrate_v1(state, inventory)
        browser_routes = frozenset(config.get("browserRoutes", []))
        collect_language = "websiteId" in identity or config.get("collectLanguage", False)
        if state["pending"] is not None:
            recover_inflight(state_path, state, inventory, browser_routes, collect_language)
        files = list(inventory)
        known_files = {file_id for file_id, _ in inventory.values()}
        if state.get("active") and state["active"] not in known_files:
            raise ImportFailure(
                "previous active log disappeared; restore retained rotation before retry"
            )
        for file_id, cursor in state["cursors"].items():
            if (
                file_id not in known_files
                and cursor.get("observed_size", 0) > cursor["offset"]
            ):
                raise ImportFailure(
                    "unread rotated log disappeared; restore it before retry"
                )
        # Record observations even when the new active file is empty, the last
        # line is incomplete, or the batch budget won't reach a rotated file.
        cursors = {}
        for path, (file_id, info) in inventory.items():
            cursor = cursor_for(state["cursors"], file_id, path)
            if info.st_size != cursor.get("observed_size", cursor["offset"]):
                # Don't make a replacement file's size part of a good checkpoint.
                with checked_log(path, cursor, info):
                    pass
            cursors[file_id] = cursor | {"observed_size": info.st_size}
        active = inventory[log_file][0] if log_file in inventory else state.get("active")
        if legacy or cursors != state["cursors"] or active != state.get("active"):
            state.update(cursors=cursors, active=active)
            save(state_path, state)
        files.sort(key=lambda path: (path == log_file, inventory[path][1].st_mtime_ns, path.name))
        processed = 0
        skipped = 0
        deadline = time.monotonic() + WORK_SLICE_SECONDS if config.get("background") else float("inf")
        for path in files:
            file_id = inventory[path][0]
            while processed < WORK_SLICE_BATCHES and (not processed or time.monotonic() < deadline):
                cursor = state["cursors"].get(file_id, {})
                next_cursor, hits, count = batch(
                    path, cursor, batch_size, inventory[path][1], browser_routes
                )
                if not count:
                    if next_cursor != cursor:
                        state["cursors"][file_id] = next_cursor
                        save(state_path, state)
                    break
                confirmed = False
                if hits:
                    if admit():
                        raise PressureDeferred("host resource pressure")
                    # The collector has no idempotency key. A crash/timeout after
                    # sending must not cause an automatic duplicate submission.
                    state["pending"] = {
                        "file": file_id,
                        "next": next_cursor,
                        "count": len(hits),
                        "browserRoutes": sorted(browser_routes),
                        "collectLanguage": collect_language,
                    }
                    save(state_path, state)
                    try:
                        deliver(hits)
                    except CollectorUnavailable:
                        state["pending"] = None
                        save(state_path, state)
                        raise
                    except PendingDelivery as error:
                        hold_batch(state_path, state, hits, error, collect_language=collect_language)
                    else:
                        confirmed = True
                advance(state_path, state, file_id, next_cursor)
                if confirmed:
                    (state_dir / "last-success").touch()
                skipped += next_cursor["skipped"] - cursor.get("skipped", 0)
                processed += 1
            if processed >= WORK_SLICE_BATCHES or (processed and time.monotonic() >= deadline):
                break
        if skipped:
            print(f"Skipped {skipped} ineligible page-log records", file=sys.stderr)
        if log_file not in inventory:
            raise ImportFailure("active log missing; retained rotations processed, waiting for reopen")
        return processed


def read_key(path):
    if path is None:
        raise ImportFailure("API key file required")
    key = path.read_text().strip()
    if not key or any(c.isspace() for c in key):
        raise ImportFailure("invalid API key file")
    return key


def post_json(config, path, payload, headers, status, *, retry_rate_limit=False):
    """Return a bounded response; a failure after connect is ambiguous."""
    connection = http.client.HTTPConnection(
        config["address"], config["port"], timeout=10
    )
    try:
        try:
            connection.connect()
        except OSError:
            raise CollectorUnavailable(
                "collector unavailable before sending; safe to retry"
            ) from None
        connection.request(
            "POST", path, json.dumps(payload),
            {"Content-Type": "application/json", **headers},
        )
        response = connection.getresponse()
        if retry_rate_limit and response.status == 429:
            # Only enabled for a collector with a pre-admission rate limiter.
            retry = response.getheader("Retry-After", "")
            seconds = min(int(retry), 86400) if retry.isascii() and retry.isdigit() and len(retry) <= 6 else 0
            raise CollectorUnavailable("collector rate limited before delivery", retry_after=seconds)
        if response.status != status:
            # HTTP status alone is not proof of nonacceptance of every hit.
            raise PendingDelivery(
                f"collector returned HTTP {response.status}; delivery unresolved"
            )
        # Bound and never log collector bodies (may contain visitor data).
        body = response.read(1024 * 1024 + 1)
        if len(body) > 1024 * 1024:
            raise PendingDelivery("collector response too large; delivery unresolved")
        if response.length:
            raise PendingDelivery("collector response incomplete; delivery unresolved")
        return body
    except (OSError, http.client.HTTPException):
        raise PendingDelivery(
            "collector response unavailable; delivery unresolved"
        ) from None
    finally:
        connection.close()


def cli(run_adapter, validate, *, key_required=False):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--config", type=Path, required=True)
    parser.add_argument("--state", type=Path, required=True)
    if key_required:
        parser.add_argument("--key-file", type=Path)
    actions = parser.add_mutually_exclusive_group()
    actions.add_argument("--retry-held", type=int, metavar="ID", help="resend a held batch; may duplicate views")
    actions.add_argument("--discard-held", type=int, metavar="ID", help="remove a held batch without sending")
    args = parser.parse_args()
    action = None
    if args.retry_held is not None:
        action = ("retry", args.retry_held)
    elif args.discard_held is not None:
        action = ("discard", args.discard_held)
    os.umask(0o077)
    config = {}
    try:
        config = json.loads(args.config.read_text())
        address = ipaddress.ip_address(config["address"])
        networks = ("127.0.0.1/32", "10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16")
        if not any(address in ipaddress.ip_network(network) for network in networks):
            raise ImportFailure("collector address must be explicit private IPv4")
        if type(config["port"]) is not int or not 1 <= config["port"] <= 65535:
            raise ImportFailure("invalid private collector port")
        validate(config)
        run_adapter(config, args.state, getattr(args, "key_file", None), action)
    except (ImportFailure, OSError, ValueError, KeyError, TypeError) as error:
        message = (
            str(error)
            if isinstance(error, ImportFailure)
            else "import failed; inspect local inputs"
        )
        print(message, file=sys.stderr)
        # Structural failures retain their checkpoint. Avoid a hot
        # path-activation loop under continuing writes to a faulted source.
        if not action and isinstance(config, dict) and config.get("background"):
            time.sleep(30)
        return 1
    return 0
