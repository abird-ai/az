import contextlib
import importlib.util
import io
import os
import shutil
import fcntl
import http.server
import threading
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

SPEC = importlib.util.spec_from_file_location(
    "import_logs", Path(__file__).resolve().parents[1] / "adapters/goatcounter/import_logs.py"
)
import maintenance

importer = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(importer)
reader = importer.log_reader
umami_path = Path(os.environ.get(
    "UMAMI_IMPORT_SCRIPT",
    Path(__file__).resolve().parents[1] / "adapters/umami/import_logs.py",
))
umami_spec = importlib.util.spec_from_file_location("umami_import_logs", umami_path)
umami = importlib.util.module_from_spec(umami_spec)
umami_spec.loader.exec_module(umami)
WEBSITE_ID = "e4064c47-53c3-4d31-8572-5c08390cae56"


def record(path="/docs/"):
    return (
        json.dumps(
            {
                "time": "2026-11-30T10:20:30+00:00",
                "path": path,
                "ip": "192.0.2.1",
                "user_agent": "Test Browser",
                "referrer": "https://example.test/path?private=value",
            }
        ).encode()
        + b"\n"
    )


def browser_record(*paths):
    row = json.loads(record())
    stamp = int(reader.parse_stamp(row["time"]).timestamp())
    return json.dumps(row | {
        "kind": "pageview.batch", "language": "FR",
        "batch": json.dumps([[path, stamp] for path in paths]),
    }).encode() + b"\n"


class ImportTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        self.root = Path(self.directory.name)
        self.log = self.root / "access.jsonl"
        self.log.write_bytes(record())
        self.key = self.root / "key"
        self.key.write_text("private-test-key\n")
        self.state = self.root / "state"
        self.config = {
            "logFile": str(self.log),
            "siteHost": "stats.localhost",
            "address": "127.0.0.1",
            "port": 39320,
        }
        self.sent = []

    def run_import(self, delivery=None, **kwargs):
        def accept(config, hits, key):
            self.assertEqual(key, "private-test-key")
            self.sent.extend(hits)

        with patch.object(importer, "deliver", delivery or accept):
            importer.run(self.config, self.state, self.key, **kwargs)

    def background_slice(self, deliver):
        config = self.config | {"background": True}
        return reader.drain_slice(config, self.state, reader.cursor_source("goatcounter", config),
                                  deliver, batch_size=1)

    def ambiguous(self, hits):
        self.sent.extend(hits)
        raise reader.PendingDelivery("collector response unavailable")

    def assert_archive(self, directory, number, source, log, start, *rows, routes=()):
        path = directory / f"unconfirmed-{number}.json"
        self.assertEqual(path.stat().st_mode & 0o777, 0o600)
        entry = json.loads(path.read_text())
        self.assertEqual(entry["source"], source)
        self.assertEqual(entry["file"], reader.file_identity(log.stat()))
        self.assertEqual((entry["start"], entry["end"]), (start, start + sum(map(len, rows))))
        self.assertEqual(entry["hits"], [hit for row in rows for hit in reader.pageviews(row, routes)])
        return entry

    def assert_umami_cli(self, config, state, status, diagnostic=None, *args):
        path = self.root / "umami.json"
        path.write_text(json.dumps(config))
        argv = ["import", "--config", str(path), "--state", str(state), *args]
        output = io.StringIO()
        with patch.object(reader.sys, "argv", argv), patch.object(reader.os, "umask"), \
                patch.object(reader, "pressure_high", return_value=False), \
                patch.object(reader.time, "sleep", side_effect=[None] * 4), \
                contextlib.redirect_stdout(output), contextlib.redirect_stderr(output):
            try:
                result = reader.cli(umami.run, umami.validate)
            except SystemExit as error:  # argparse rejects removed options before dispatch.
                result = error.code
            self.assertEqual(result, status, output.getvalue())
        if diagnostic is not None:
            self.assertIn(diagnostic, output.getvalue())
        for private in ("192.0.2.1", "Test Browser", "example.test", "/docs/", "/first/",
                        "/second/", "/third/", "private=value", "private-test-key"):
            self.assertNotIn(private, output.getvalue())

    def test_cursor_source_is_stable_for_reader_and_maintenance(self):
        # Non-identity settings must neither reset a reader nor veto safe pruning.
        original = dict(self.config)
        self.config["runtimeOption"] = "not part of the v1 cursor"
        self.run_import()
        fact = {"adapter": "goatcounter", "statePath": "state", "settings": self.config}
        state = maintenance.state_for(fact, self.root)
        self.assertEqual(state["source"], original)
        self.run_import()
        self.assertEqual(len(self.sent), 1)
        self.config["siteHost"] = "other.localhost"
        self.assertIsNone(maintenance.state_for(fact, self.root))
        with self.assertRaises(reader.ImportFailure):
            self.run_import()

    def test_resume_and_referrer_minimization(self):
        self.run_import()
        self.run_import()
        with self.log.open("ab") as stream:
            stream.write(record("/second/"))
        self.run_import()
        self.assertEqual([hit["path"] for hit in self.sent], ["/docs/", "/second/"])
        self.assertEqual(self.sent[0]["referrer"], "https://example.test")
        self.assertNotIn("private-test-key", (self.state / "state.json").read_text())

    def test_optional_language_metadata_and_collector_opt_in(self):
        original = json.loads(record())
        self.assertNotIn("language", reader.pageview(json.dumps(original)))
        for value in ("", None, 1, "en-US", "en;q=0.5", "en,ko", "en\x00", "x" * 100):
            self.assertNotIn("language", reader.pageview(json.dumps(original | {"language": value})))
        hit = reader.pageview(json.dumps(original | {"language": "EN"}))
        self.assertEqual(hit["language"], "en")
        with patch.object(reader, "post_json") as post:
            importer.deliver(self.config, [hit], "test-key")
            self.assertNotIn("language", post.call_args.args[2]["hits"][0])
            importer.deliver(self.config | {"collectLanguage": True}, [hit, reader.pageview(record())], "test-key")
            hits = post.call_args.args[2]["hits"]
            self.assertEqual(hits[0]["language"], "en")
            self.assertNotIn("language", hits[1])

    def test_browser_batches_expand_without_splitting_source_records(self):
        original = json.loads(record())
        received = int(reader.parse_stamp(original["time"]).timestamp())
        routes = ["/az", "/az/why"]
        self.config["browserRoutes"] = routes
        row = original | {
            "kind": "pageview.batch",
            "batch": json.dumps([
                ["/az", received - 100, "https://example.test/private?secret=value"],
                ["/az/why", received],
                ["/not-enrolled", received],
                ["/az", received - 86401],
                ["/az", True],
            ]),
        }
        encoded = json.dumps(row).encode() + b"\n"
        self.log.write_bytes(record() + encoded + record("/after"))
        identity = reader.cursor_source("goatcounter", self.config)
        sent = []
        reader.run(self.config, self.state, identity, sent.append, batch_size=2)
        self.assertEqual([len(batch) for batch in sent], [1, 2, 1])
        hits = [hit for batch in sent for hit in batch]
        self.assertEqual([hit["path"] for hit in hits], ["/docs/", "/az", "/az/why", "/after"])
        self.assertEqual(hits[1]["time"], reader.datetime.datetime.fromtimestamp(
            received - 100, reader.datetime.timezone.utc).isoformat())
        self.assertEqual(hits[1]["referrer"], "https://example.test")
        self.assertTrue(hits[1]["delayed"])
        self.assertNotIn("delayed", hits[2])
        reader.run(self.config, self.state, identity, sent.append, batch_size=2)
        self.assertEqual(len(sent), 3)
        with patch.object(reader, "post_json") as post:
            importer.deliver(self.config, hits, "test-key")
            self.assertNotIn("ip", post.call_args.args[2]["hits"][1])
        state = json.loads((self.state / "state.json").read_text())
        self.assertEqual(sum(c["skipped"] for c in state["cursors"].values()), 0)
        for malformed in ("{", "[]", "[1]", json.dumps([["/az", received]] * 17)):
            self.assertEqual(reader.pageviews(json.dumps(row | {"batch": malformed}), set(routes)), [])

    def test_browser_screen_width_is_optional_and_retained_for_offline_hits(self):
        row = json.loads(record())
        now = int(reader.parse_stamp(row["time"]).timestamp())
        batch = [["/az", now], ["/az", now, "https://example.test"],
                 ["/az", now, 390], ["/az", now - 300, "https://example.test", 1920],
                 ["/az", now, 32767], ["/az", now, 32768]]
        def read(events):
            return reader.pageviews(json.dumps(row | {
                "kind": "pageview.batch", "batch": json.dumps(events),
            }), {"/az"})
        hits = read(batch)
        self.assertEqual([hit.get("width") for hit in hits], [None, None, 390, 1920, 32767, None])
        self.assertEqual(read([["/az", now, True], ["/az", now, 390, 844]]), [])
        with patch.object(reader, "post_json") as post:
            importer.deliver(self.config, [reader.pageview(record()), *hits], "test-key")
            counts = post.call_args.args[2]["hits"]
        self.assertEqual([hit.get("size") for hit in counts], [None, None, None, "390", "1920", "32767", None])
        self.assertNotIn("ip", counts[4])
        self.assertEqual(counts[4]["ref"], "https://example.test")

    def test_telemetry_admission_uses_budget_without_pruning_data(self):
        marker = self.log.with_name("." + self.log.name + ".telemetry-paused")
        log = {"pauseFile": str(marker)}
        settings = {"maxBytes": 100, "minFreeBytes": 1}
        self.assertTrue(maintenance.update_admission(log, settings, 100))
        self.assertTrue(marker.is_file())
        self.assertTrue(self.log.is_file())
        self.assertFalse(maintenance.update_admission(log, settings, 99))
        self.assertFalse(marker.exists())

    def test_background_pressure_backoff_releases_lock_and_drains(self):
        self.config["background"] = True
        self.log.write_bytes(record() * 4)
        identity = reader.cursor_source("goatcounter", self.config)
        sent = []
        sleeps = []
        def wait(seconds):
            sleeps.append(seconds)
            if (self.state / "lock").exists():
                with (self.state / "lock").open("rb") as lock:
                    fcntl.flock(lock, fcntl.LOCK_SH | fcntl.LOCK_NB)
        with patch.object(reader, "pressure_high", side_effect=[True, True, False, False]), \
                patch.object(reader.time, "sleep", side_effect=wait):
            reader.run(self.config, self.state, identity, sent.append, batch_size=2)
        self.assertEqual([len(batch) for batch in sent], [2, 2])
        self.assertEqual(sleeps[:3], [2, 2, 4])
        self.assertIsNone(json.loads((self.state / "state.json").read_text())["pending"])

    def test_untrusted_referrer_cannot_poison_ingestion(self):
        for referrer in (
            "https://example.test:invalid",
            "https://[invalid",
            "https://user:secret@example.test/path",
            "https://@example.test/path",
            "https://example.test:0",
            "https://bad host.test/path",
            "https://example..test/path",
            "https://example.test\\@other.test/path",
        ):
            row = json.loads(record())
            row["referrer"] = referrer
            self.assertEqual(reader.pageview(json.dumps(row))["referrer"], "")
        row["referrer"] = "http://[::1]:8080/path?secret=value"
        self.assertEqual(reader.pageview(json.dumps(row))["referrer"], "http://[::1]:8080")

    def test_client_fields_fit_upstream_limits(self):
        self.assertIsNone(reader.pageview(record("/" + "x" * 3000)))
        row = json.loads(record("/" + "x" * 2047))
        row["user_agent"] = "é" * 1000
        row["referrer"] = "https://" + "x" * 3000 + ".test/path"
        hit = reader.pageview(json.dumps(row))
        self.assertEqual(len(hit["path"].encode()), 2048)
        self.assertEqual(len(hit["user_agent"].encode()), 512)
        self.assertEqual(hit["referrer"], "")
        row["user_agent"] = "bad\x00agent\x7f"
        self.assertEqual(reader.pageview(json.dumps(row))["user_agent"], "bad agent ")
        self.assertIn(
            "�",
            reader.pageview(record().replace(b"Test Browser", b"Browser \xff"))[
                "user_agent"
            ],
        )

    def test_renamed_logs_resume_and_old_writer_caught_up(self):
        self.run_import()
        rotated = self.log.with_suffix(".jsonl.1")
        self.log.rename(rotated)
        self.log.write_bytes(record("/new/"))
        with rotated.open("ab") as stream:
            stream.write(record("/late/"))
        self.run_import()
        self.run_import()
        self.assertEqual(
            [hit["path"] for hit in self.sent], ["/docs/", "/late/", "/new/"]
        )

    def test_scans_hold_and_continue_without_eviction_or_replay(self):
        rows = [record(f"/{i}") for i in range(17)]  # More than the old 16-slot ring.
        self.log.write_bytes(b"".join(rows) + record("/ok"))
        source = reader.cursor_source("goatcounter", self.config)

        def deliver(hits):
            if hits[0]["path"] != "/ok":
                self.ambiguous(hits)
            self.sent.extend(hits)

        for background in (False, True):
            config = self.config | {"background": background}
            state = self.root / f"state-{background}"
            self.sent.clear()
            with self.subTest(background=background), patch.object(reader, "pressure_high", return_value=False), \
                    patch.object(reader.time, "sleep", side_effect=[None] * 8), contextlib.redirect_stderr(io.StringIO()):
                reader.run(config, state, source, deliver, batch_size=1)
                self.assertEqual(self.sent, [reader.pageview(row) for row in [*rows, record("/ok")]])
                for path in state.glob("unconfirmed-*.json"):
                    os.utime(path, (123, 123))
                reader.run(config | {"background": True}, state, source, self.fail, batch_size=1)
                self.assertEqual(len(list(state.glob("unconfirmed-*.json"))), len(rows))
                start = 0
                for number, row in enumerate(rows):
                    self.assert_archive(state, number, source, self.log, start, row)
                    start += len(row)

    def test_held_actions_use_saved_hits_without_advancing_scan(self):
        rotated = self.log.with_suffix(".jsonl.1")
        self.log.rename(rotated)
        rotated.write_bytes(record("/first/") + record("/second/"))
        self.log.touch()
        self.background_slice(self.ambiguous)
        rotated.unlink()  # Retry must work even after the input has been retired.
        self.log.write_bytes(record("/later/"))
        self.sent.clear()
        checkpoint = self.state / "state.json"
        cursors = json.loads(checkpoint.read_text())["cursors"]
        fact = {"adapter": "goatcounter", "settings": self.config, "statePath": "state"}

        def check(held):
            self.assertEqual(json.loads(checkpoint.read_text())["cursors"], cursors)
            health = maintenance.health(fact, self.root)
            self.assertEqual((health["unconfirmed_batches_total"], health["unconfirmed_views_total"],
                              health["held_batches"]), (2, 2, held))

        first, second = [self.state / f"unconfirmed-{n}.json" for n in (0, 1)]
        untouched, retry = first.read_bytes(), second.read_bytes()
        with patch.object(importer, "deliver", side_effect=reader.CollectorUnavailable("offline")) as offline:
            with self.assertRaises(reader.ImportFailure):
                importer.run(self.config, self.state, self.key, action=("retry", 1))
            offline.assert_called_once()
        self.assertEqual(second.read_bytes(), retry)
        marker = self.state / "last-success"
        self.assertFalse(marker.exists())
        check(2)
        self.run_import(action=("retry", 1))
        self.assertTrue(marker.is_file())
        os.utime(marker, (123, 123))
        check(1)
        self.assertEqual(first.read_bytes(), untouched)
        self.assertFalse(second.exists())
        self.run_import(action=("discard", 0))
        check(0)
        self.assertFalse(first.exists())
        self.assertEqual(marker.stat().st_mtime, 123)
        self.assertEqual(self.sent, [reader.pageview(record("/second/"))])

        self.background_slice(self.ambiguous)
        self.assert_archive(self.state, 2, reader.cursor_source("goatcounter", self.config),
                            self.log, 0, record("/later/"))

    def test_interruption_between_archive_and_cursor_commit_is_idempotent(self):
        self.config.update(browserRoutes=["/old"], collectLanguage=True)
        row = browser_record("/old", "/new")  # Both selections yield one hit, but different paths.
        self.log.write_bytes(row)
        checkpoint = self.state / "state.json"
        source = reader.cursor_source("goatcounter", self.config)
        save = reader.save

        def interrupt(path, value):
            if path == checkpoint and value["cursors"][value["active"]]["offset"] > 0:
                self.assert_archive(self.state, 0, source, self.log, 0, row, routes=["/old"])
                raise KeyboardInterrupt
            save(path, value)

        with patch.object(reader, "save", interrupt), self.assertRaises(KeyboardInterrupt):
            self.background_slice(self.ambiguous)
        before = json.loads(checkpoint.read_text())
        self.assertEqual(before["pending"]["count"], 1)
        self.assertEqual(before["cursors"][before["pending"]["file"]]["offset"], 0)
        self.assertEqual(before.get("unconfirmed_batches", 0), 0)
        self.assertEqual(before["pending"]["browserRoutes"], ["/old"])
        self.assertTrue(before["pending"]["collectLanguage"])
        self.config.update(browserRoutes=["/new"], collectLanguage=False)
        self.background_slice(self.fail)
        after = json.loads(checkpoint.read_text())
        self.assertIsNone(after["pending"])
        self.assertEqual(after["cursors"][after["active"]]["offset"], len(row))
        self.assertEqual((after["unconfirmed_batches"], after["unconfirmed_views"]), (1, 1))
        held = self.assert_archive(self.state, 0, source, self.log, 0, row, routes=["/old"])
        self.assertFalse(held["reconstructed_with_current_routes"])
        self.assertEqual(list(self.state.glob("unconfirmed-*.json")), [self.state / "unconfirmed-0.json"])
        self.assertFalse((self.state / "last-success").exists())
        with patch.object(reader, "post_json") as post:
            importer.run(self.config, self.state, self.key, action=("retry", 0))
            post.assert_called_once()
            hit, = post.call_args.args[2]["hits"]
            self.assertEqual(hit["path"], "/old")
            self.assertNotIn("language", hit)  # The retry honors today's opt-out.

    def test_interrupted_batch_survives_collector_batch_size_change(self):
        source = reader.cursor_source("goatcounter", self.config)
        self.log.write_bytes(record("//") + record("/a") + record("/b") + record("/c"))
        def interrupt(_):
            raise KeyboardInterrupt

        for before, after, expected, later in (
            (2, 4, ["/a"], ["/b", "/c"]), (3, 1, ["/a", "/b"], ["/c"]),
        ):
            with self.subTest(before=before, after=after):
                state = self.root / f"resize-{before}"
                with self.assertRaises(KeyboardInterrupt):
                    reader.drain_slice(self.config, state, source, interrupt, batch_size=before)
                sent = []
                reader.drain_slice(self.config, state, source, sent.extend, batch_size=after)
                held = json.loads((state / "unconfirmed-0.json").read_text())["hits"]
                self.assertEqual([h["path"] for h in held], expected)
                self.assertEqual([h["path"] for h in sent], later)

    def test_background_refuses_corrupt_pending_range(self):
        with patch.object(importer, "deliver", side_effect=KeyboardInterrupt), self.assertRaises(KeyboardInterrupt):
            importer.run(self.config, self.state, self.key)
        checkpoint = self.state / "state.json"
        state = json.loads(checkpoint.read_text())
        pending = state["pending"]
        for fault, row, marker in (
            ("changed prefix", record("/news/"), pending),  # Same inode, size and view count.
            ("wrong count", record(), pending | {"count": 2}),
            ("partial range", record(), pending | {"next": pending["next"] | {"offset": len(record()) - 1}}),
        ):
            with self.subTest(fault=fault):
                self.log.write_bytes(row)
                reader.save(checkpoint, state | {"pending": marker})
                with self.assertRaises(reader.ImportFailure) as raised:
                    self.background_slice(self.fail)
                self.assertNotIsInstance(raised.exception, reader.PendingDelivery)
                after = json.loads(checkpoint.read_text())
                self.assertEqual(after["pending"], marker)
                self.assertEqual(after["cursors"][marker["file"]]["offset"], 0)
                self.assertFalse(list(self.state.glob("unconfirmed-*.json")))

    def test_connection_failure_before_sending_can_retry(self):
        def offline(hits):
            raise reader.CollectorUnavailable("collector unavailable before sending")

        with self.assertRaises(reader.CollectorUnavailable):
            self.background_slice(offline)
        state = json.loads((self.state / "state.json").read_text())
        self.assertIsNone(state["pending"])
        self.assertEqual(state["cursors"][state["active"]]["offset"], 0)
        self.assertEqual(state.get("unconfirmed_batches", 0), 0)
        self.assertFalse(list(self.state.glob("unconfirmed-*.json")))
        self.background_slice(self.sent.extend)
        self.assertEqual(self.sent, [reader.pageview(record())])

    def test_actions_refuse_missing_id_and_mismatched_source(self):
        self.background_slice(self.ambiguous)
        self.sent.clear()
        path = self.state / "unconfirmed-0.json"
        original = json.loads(path.read_bytes())
        for action in ("retry", "discard"):
            with self.subTest(action=action):
                reader.save(path, original)
                with self.assertRaises(reader.ImportFailure):
                    self.run_import(action=(action, 99))
                with patch.dict(self.config, siteHost="other.test"), self.assertRaises(reader.ImportFailure):
                    self.run_import(action=(action, 0))
                self.assertEqual(json.loads(path.read_bytes()), original)
                foreign = original | {"source": original["source"] | {"siteHost": "other.test"}}
                reader.save(path, foreign)
                with self.assertRaises(reader.ImportFailure):
                    self.run_import(action=(action, 0))
                self.assertEqual(json.loads(path.read_bytes()), foreign)
                self.assertEqual(self.sent, [])

    def test_partial_record_waits_for_completion(self):
        self.log.write_bytes(record()[:-1])
        self.run_import()
        self.assertEqual(self.sent, [])
        with self.log.open("ab") as stream:
            stream.write(b"\n")
        self.run_import()
        self.assertEqual(len(self.sent), 1)

    def test_observed_partial_tail_must_survive(self):
        self.run_import()
        consumed = self.log.stat().st_size
        with self.log.open("ab") as stream:
            stream.write(record("/late/")[:-1])
        self.run_import()
        with self.log.open("r+b") as stream:
            stream.truncate(consumed)
        with self.assertRaisesRegex(reader.ImportFailure, "truncated"):
            self.run_import()

    def test_reboot_preserves_rotated_and_active_offsets(self):
        self.run_import()
        rotated = self.log.with_suffix(".jsonl.1")
        self.log.rename(rotated)
        self.log.write_bytes(record("/active"))
        self.run_import()
        path = self.state / "state.json"
        state = json.loads(path.read_text())
        inodes = {str(p.stat().st_ino) for p in (rotated, self.log)}
        self.assertEqual(set(state["cursors"]), inodes)
        state.update(version=1, active="167:" + state["active"],
                     cursors={"167:" + k: v for k, v in state["cursors"].items()})
        reader.save(path, state)
        with rotated.open("ab") as stream:
            stream.write(record("/late"))
        with self.log.open("ab") as stream:
            stream.write(record("/new"))
        self.sent.clear()
        self.run_import()
        self.run_import()
        self.assertEqual([h["path"] for h in self.sent], ["/late", "/new"])
        migrated = json.loads(path.read_text())
        self.assertEqual((migrated["version"], set(migrated["cursors"])), (2, inodes))
        fact = {"adapter": "goatcounter", "statePath": "state", "settings": self.config}
        self.assertEqual(maintenance.health(fact, self.root)["lag_bytes"], 0)
        self.assertEqual(maintenance.inspect_rotation(rotated, migrated["active"], [fact], True,
                                                      self.root, [], True), (True, False, False))

    def test_legacy_cursor_mismatch_preserves_checkpoint(self):
        self.run_import()
        path = self.state / "state.json"
        state = json.loads(path.read_text())
        inode = state["active"]
        key = f"167:{inode}"
        cursor = state["cursors"][inode]
        for old in ({key: cursor, f"168:{inode}": cursor}, {key: cursor | {"prefix": "wrong"}}):
            reader.save(path, state | {"version": 1, "active": key, "cursors": old})
            before = path.read_bytes()
            with self.assertRaises(reader.ImportFailure):
                self.run_import()
            self.assertEqual(path.read_bytes(), before)
        self.assertEqual(len(self.sent), 1)

    def test_rotation_to_idle_file_allows_acknowledged_cleanup(self):
        self.run_import()
        rotated = self.log.with_suffix(".jsonl.1")
        self.log.rename(rotated)
        self.log.touch()
        self.run_import()
        rotated.unlink()  # Reopened, fully consumed and no late writer.
        self.log.write_bytes(record("/new/"))
        self.run_import()
        self.assertEqual([hit["path"] for hit in self.sent], ["/docs/", "/new/"])

    def test_large_input_is_batched(self):
        self.log.write_bytes(record() * 501)
        self.run_import()
        self.run_import()
        self.assertEqual(len(self.sent), 501)

    def test_truncation_refused(self):
        self.run_import()
        self.log.write_bytes(b"")
        with self.assertRaisesRegex(reader.ImportFailure, "truncated"):
            self.run_import()

    def test_same_size_replacement_refused(self):
        self.run_import()
        self.log.write_bytes(record("/news/"))
        with self.assertRaisesRegex(reader.ImportFailure, "content changed"):
            self.run_import()

    def test_larger_replacement_does_not_poison_original_checkpoint(self):
        self.run_import()
        checkpoint = self.state / "state.json"
        before = checkpoint.read_bytes()
        self.log.write_bytes(record("/not-the-original/") * 3)
        with self.assertRaisesRegex(reader.ImportFailure, "content changed"):
            self.run_import()
        self.assertEqual(checkpoint.read_bytes(), before)
        self.log.write_bytes(record() + record("/later/"))
        self.run_import()
        self.assertEqual([hit["path"] for hit in self.sent], ["/docs/", "/later/"])

    def test_health_verifies_active_and_rotated_cursor_prefixes(self):
        fact = {"adapter": "goatcounter", "settings": self.config, "statePath": "state"}
        self.run_import()
        rotated = self.log.with_suffix(".jsonl.1")
        self.log.rename(rotated)
        self.log.write_bytes(record())
        self.run_import()
        state = self.state / "state.json"
        original = state.read_bytes()
        for path in (self.log, rotated):
            with self.subTest(path=path):
                path.write_bytes(record("/news/"))  # Same inode and byte count.
                health = maintenance.health(fact, self.root)
                self.assertEqual(health["state_valid"], 0)
                self.assertNotIn("lag_bytes", health)
                self.assertEqual(state.read_bytes(), original)
                path.write_bytes(record())
        with self.log.open("ab") as stream:
            stream.write(record("/next/"))
        health = maintenance.health(fact, self.root)
        self.assertEqual(health["state_valid"], 1)
        self.assertEqual(health["lag_bytes"], len(record("/next/")))

    def test_missing_active_reports_rotation_delivery_but_not_healthy_scan(self):
        self.run_import()
        marker = self.state / "last-success"
        os.utime(marker, (123, 123))
        rotated = self.log.with_suffix(".jsonl.1")
        self.log.rename(rotated)
        with rotated.open("ab") as stream:
            stream.write(record("/late/"))
        with self.assertRaisesRegex(reader.ImportFailure, "active log missing"):
            self.run_import()
        fact = {"adapter": "goatcounter", "settings": self.config, "statePath": "state"}
        report = maintenance.health(fact, self.root)
        self.assertEqual((report["active_present"], report["state_valid"]), (0, 0))
        self.assertNotIn("lag_bytes", report)
        self.assertGreater(report["last_success_timestamp_seconds"], 123)
        self.log.touch()
        self.run_import()
        report = maintenance.health(fact, self.root)
        self.assertEqual((report["active_present"], report["state_valid"], report["lag_bytes"]), (1, 1, 0))
        self.assertEqual([hit["path"] for hit in self.sent], ["/docs/", "/late/"])

    def test_malformed_cursor_cannot_request_an_unbounded_fingerprint(self):
        self.run_import()
        path = self.state / "state.json"
        state = json.loads(path.read_text())
        state["cursors"][state["active"]]["prefix_size"] = -1
        reader.save(path, state)
        fact = {"adapter": "goatcounter", "settings": self.config, "statePath": "state"}
        with patch.object(reader, "fingerprint", side_effect=AssertionError("unexpected read")):
            self.assertEqual(maintenance.health(fact, self.root)["state_valid"], 0)
            with self.assertRaisesRegex(reader.ImportFailure, "invalid cursor prefix"):
                self.run_import()

    def test_corrupt_line_does_not_advance(self):
        self.log.write_bytes(b"{invalid}\n")
        with self.assertRaisesRegex(reader.ImportFailure, "invalid telemetry record"):
            self.background_slice(self.sent.extend)
        state = json.loads((self.state / "state.json").read_text())
        self.assertEqual(state["cursors"][state["active"]]["offset"], 0)
        self.assertFalse(list(self.state.glob("unconfirmed-*.json")))
        self.assertEqual(self.sent, [])

    def test_config_cannot_retarget_existing_cursor(self):
        self.run_import()
        self.config["siteHost"] = "different.localhost"
        with self.assertRaisesRegex(reader.ImportFailure, "source differs"):
            self.run_import()

    def test_protected_routes_excluded(self):
        for path in (
            "/oauth2/callback",
            "/_uauth/authorize-approved",
            "/api/early-access",
            "/auth",
            "/internal/status",
        ):
            self.assertIsNone(reader.pageview(record(path)))
        self.assertIsNotNone(reader.pageview(record("/api-docs/")))

    def test_client_paths_do_not_stall_feed(self):
        invalid_paths = (
            "/?token=private", "/#token", "//example.test/", "/bad\npath",
            "/a/../api/report", "/%61pi/report", "/%2e%2e/internal/report",
            "/api%2Freport", "/foo//bar", "/%00", "/a%3Fb", "/bad%escape",
            "/a%5Cb", "/bad%FF", "/bad path", "/" + "x" * 3000,
        )
        for path in invalid_paths:
            self.assertIsNone(reader.pageview(record(path)), path)
        # Legacy log with many escapable header bytes: still bounded and valid.
        row = json.loads(record("/legacy/"))
        row["user_agent"] = "\x00" * 8000
        legacy = json.dumps(row).encode() + b"\n"
        self.assertGreater(len(legacy), 32768)
        data = record("/first/") + b"".join(record(path) for path in invalid_paths)
        data += legacy + record("/docs/%E6%97%A5")
        self.log.write_bytes(data)
        with contextlib.redirect_stderr(io.StringIO()) as messages:
            self.run_import()
            self.run_import()
        self.assertEqual([hit["path"] for hit in self.sent], ["/first/", "/legacy/", "/docs/%E6%97%A5"])
        self.assertIn(f"Skipped {len(invalid_paths)} ineligible", messages.getvalue())
        self.assertNotIn("token", messages.getvalue())
        cursor = next(iter(json.loads((self.state / "state.json").read_text())["cursors"].values()))
        self.assertEqual(cursor["offset"], len(data))
        self.assertEqual(cursor["skipped"], len(invalid_paths))

    def test_corrupt_producer_facts_still_stop(self):
        for field, value in (("time", "invalid"), ("ip", "invalid"), ("path", 42)):
            row = json.loads(record())
            row[field] = value
            with self.assertRaisesRegex(reader.ImportFailure, "invalid telemetry record"):
                reader.pageview(json.dumps(row))

    def test_oversized_structural_record_preserves_cursor(self):
        self.log.write_bytes(b"x" * (reader.MAX_LINE + 1) + b"\n")
        with self.assertRaisesRegex(reader.ImportFailure, "record too large"):
            self.run_import()
        state = json.loads((self.state / "state.json").read_text())
        self.assertEqual(next(iter(state["cursors"].values()))["offset"], 0)

    def test_active_file_removal_is_not_silently_skipped(self):
        self.run_import()
        self.log.rename(self.root / "unretained")  # Absent, without relying on inode reuse.
        self.log.write_bytes(record("/new/"))
        with self.assertRaisesRegex(reader.ImportFailure, "disappeared"):
            self.run_import()

    def test_private_destination_port_range(self):
        path = self.root / "collector.json"
        args = ["import", "--config", str(path), "--state", str(self.state)]
        cases = [(1, True), (80, True), (65535, True), (True, False), (0, False), (65536, False)]
        with patch.object(reader.sys, "argv", args), patch.object(reader.os, "umask"):
            for port, valid in cases:
                with self.subTest(port=port), contextlib.redirect_stderr(io.StringIO()):
                    path.write_text(json.dumps(self.config | {"port": port}))
                    status = reader.cli(lambda *args: None, lambda config: None)
                    self.assertEqual(status, 0 if valid else 1)

    def test_private_transport_and_no_redirect_following(self):
        captured = []

        class Collector(http.server.BaseHTTPRequestHandler):
            def do_POST(self):
                captured.append(
                    (
                        self.path,
                        dict(self.headers),
                        self.rfile.read(int(self.headers["Content-Length"])),
                    )
                )
                self.send_response(202 if len(captured) == 1 else 302)
                self.send_header("Location", "http://example.invalid/")
                self.end_headers()

            def log_message(self, *args):
                pass

        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Collector)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            config = self.config | {"port": server.server_port}
            importer.deliver(config, [reader.pageview(record())], "test-key")
            with self.assertRaisesRegex(reader.PendingDelivery, "HTTP 302"):
                importer.deliver(config, [], "test-key")
        finally:
            server.shutdown()
            server.server_close()
            thread.join()
        self.assertEqual(len(captured), 2)
        path, headers, body = captured[0]
        self.assertEqual(path, "/api/v0/count")
        self.assertEqual(headers["Host"], "stats.localhost")
        self.assertEqual(headers["Authorization"], "Bearer test-key")
        self.assertEqual(json.loads(body)["hits"][0]["path"], "/docs/")

    def test_umami_repeat_views_keep_observed_time_and_width(self):
        config = {"websiteId": WEBSITE_ID, "hostname": "site.test"}
        first = reader.pageview(record("/az/"))
        replayed = first | {"width": 390, "delayed": True, "time": "2026-11-30T08:00:00Z"}
        ack = json.dumps({"size": 2, "processed": 2, "errors": 0, "details": []})
        with patch.object(reader, "post_json", return_value=ack) as post:
            umami.deliver(config, [first, replayed])
        events = post.call_args.args[2]
        self.assertEqual([e["payload"]["url"] for e in events], ["/az/", "/az/"])
        self.assertNotIn("screen", events[0]["payload"])
        self.assertEqual(events[0]["payload"]["ip"], first["ip"])
        self.assertEqual(events[1]["payload"]["screen"], "390")
        self.assertEqual(events[1]["payload"]["timestamp"], 1796025600)
        self.assertNotIn("ip", events[1]["payload"])

    def test_umami_rejects_inconsistent_or_malformed_acks(self):
        config = {"websiteId": WEBSITE_ID, "hostname": "site.test"}
        hit = reader.pageview(record())
        ack = {"size": 1, "processed": 1, "errors": 0, "details": []}
        for body in (
            b"not json",
            json.dumps({k: v for k, v in ack.items() if k != "details"}),
            json.dumps(ack | {"details": [{"index": 0}]}),
            json.dumps(ack | {"size": True}),
            json.dumps(ack | {"processed": 1.0}),
            json.dumps(ack | {"errors": False}),
        ):
            with self.subTest(body=body), patch.object(reader, "post_json", return_value=body):
                with self.assertRaisesRegex(reader.PendingDelivery, "delivery unresolved"):
                    umami.deliver(config, [hit])

    def test_truncated_umami_ack_recovered_from_v1_range_without_reposting(self):
        requests = []

        class Collector(http.server.BaseHTTPRequestHandler):
            def do_POST(self):
                events = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                requests.append([event["payload"]["url"] for event in events])
                body = b'{"size":1,"processed":1,"errors":0,"details":[]}'
                self.send_response(200)
                self.send_header("Content-Length", str(len(body) + int(len(requests) > 1)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, *args):
                pass

        with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Collector) as server:
            thread = threading.Thread(target=server.serve_forever, daemon=True)
            thread.start()
            config = self.config | {
                "port": server.server_port,
                "hostname": "site.test",
                "websiteId": WEBSITE_ID,
                "browserRoutes": ["/first/"],
            }
            try:
                umami.run(config, self.state)  # Confirmed prefix; pending starts after it.
                os.utime(self.state / "last-success", (123, 123))
                rotated = self.log.with_suffix(".jsonl.1")
                self.log.rename(rotated)
                skipped, first, later = record("//"), browser_record("/first/", "/changed/"), record("/second/")
                with rotated.open("ab") as stream:
                    stream.write(skipped + first)
                self.log.touch()

                background = config | {"background": True}
                deliver = umami.deliver
                def interrupted(config, hits):
                    with self.assertRaisesRegex(reader.PendingDelivery, "response incomplete"):
                        deliver(config, hits)
                    raise KeyboardInterrupt  # Process stopped with no durable receipt.

                with patch.object(umami, "deliver", interrupted), self.assertRaises(KeyboardInterrupt):
                    umami.run(config, self.state)
                checkpoint = self.state / "state.json"
                pending = json.loads(checkpoint.read_text())
                # Exercise the deployed v1 shape, without new counters or payload metadata.
                marker = pending["pending"]
                pending["pending"] = {k: marker[k] for k in ("file", "next", "count")}
                for k in ("unconfirmed_batches", "unconfirmed_views"):
                    pending.pop(k, None)
                reader.save(checkpoint, pending)
                self.assert_umami_cli(config, self.state, 2, "--resolve", "--resolve", "accept")
                # A pending batch must not mask a structural failure.
                self.assert_umami_cli(background | {"hostname": "other.test"}, self.state,
                                      1, "source differs")
                self.assertEqual(json.loads(checkpoint.read_text()), pending)
                fact = {"adapter": "umami", "settings": config, "statePath": "state"}
                health = maintenance.health(fact, self.root)
                self.assertEqual(health["pending"], 1)
                self.assertEqual(health["lag_bytes"], len(skipped + first))
                self.assertEqual(health["last_success_timestamp_seconds"], 123)
                active = reader.file_identity(self.log.stat())
                self.assertEqual(maintenance.inspect_rotation(
                    rotated, active, [fact], True, self.root, [], True,
                ), (False, False, False))
                # Pre-upgrade reader used device:inode keys, including the in-flight range.
                pending.update(version=1, active="167:" + pending["active"],
                               cursors={"167:" + k: v for k, v in pending["cursors"].items()})
                pending["pending"]["file"] = "167:" + marker["file"]
                reader.save(checkpoint, pending)
                with rotated.open("ab") as stream:
                    stream.write(later)
                self.assert_umami_cli(config | {"browserRoutes": ["/changed/"]}, self.state, 0)
                self.assert_umami_cli(background, self.state, 0)
                source = reader.cursor_source("umami", config)
                start = len(record())
                held = self.assert_archive(self.state, 0, source, rotated, start, skipped, first, routes=["/changed/"])
                self.assertTrue(held["reconstructed_with_current_routes"])
                self.assert_archive(self.state, 1, source, rotated, start + len(skipped + first), later)
                state = json.loads(checkpoint.read_text())
                self.assertIsNone(state["pending"])
                cursor = state["cursors"][marker["file"]]
                self.assertEqual((cursor["offset"], cursor["skipped"]), (rotated.stat().st_size, 1))
                health = maintenance.health(fact, self.root)
                self.assertEqual((health["state_valid"], health["pending"], health["lag_bytes"]), (1, 0, 0))
                self.assertEqual((health["unconfirmed_batches_total"], health["unconfirmed_views_total"]), (2, 2))
                self.assertEqual(health["last_success_timestamp_seconds"], 123)
            finally:
                server.shutdown()
                thread.join()
        self.assertEqual(requests, [["/docs/"], ["/first/"], ["/second/"]])

    def test_shared_log_independent_collectors_and_partial_acceptance(self):
        self.log.write_bytes(record("/first/") + record("/second/"))
        captured = {"goatcounter": [], "umami": []}

        class Collector(http.server.BaseHTTPRequestHandler):
            def do_POST(self):
                data = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                if self.path == "/api/v0/count":
                    captured["goatcounter"].append(data["hits"])
                    self.send_response(202)
                    self.end_headers()
                elif self.path == "/api/batch":
                    captured["umami"].append(data)
                    partial = len(captured["umami"]) in (1, 3)  # Initial scan and explicit retry.
                    self.send_response(200)
                    self.end_headers()
                    error = {"message": "private-test-key", "code": "bad-request", "status": 400}
                    self.wfile.write(json.dumps({
                        "size": len(data),
                        "processed": len(data) - int(partial),
                        "errors": int(partial),
                        "details": [{"index": 1, "response": {"error": error}}] if partial else [],
                    }).encode())
                else:
                    self.send_response(404)
                    self.end_headers()

            def log_message(self, *args):
                pass

        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Collector)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            goat_config = self.config | {"port": server.server_port}
            umami_config = {
                "logFile": str(self.log),
                "address": "127.0.0.1",
                "port": server.server_port,
                "websiteId": WEBSITE_ID,
                "hostname": "site.test",
            }
            other_state = self.root / "umami-state"
            importer.run(goat_config, self.state, self.key)
            background = umami_config | {"background": True}
            self.assert_umami_cli(background, other_state, 0)
            self.assert_archive(other_state, 0, reader.cursor_source("umami", background), self.log,
                                0, record("/first/"), record("/second/"))
            checkpoint = json.loads((other_state / "state.json").read_text())
            self.assertIsNone(checkpoint["pending"])
            self.assertEqual(checkpoint["cursors"][checkpoint["active"]]["offset"], self.log.stat().st_size)
            self.assertEqual((checkpoint["unconfirmed_batches"], checkpoint["unconfirmed_views"]), (1, 2))
            self.assertFalse((other_state / "last-success").exists())
            with self.log.open("ab") as stream:
                stream.write(record("/third/"))
            importer.run(goat_config, self.state, self.key)
            self.assert_umami_cli(background, other_state, 0)
            self.assertTrue((other_state / "last-success").exists())
            held = other_state / "unconfirmed-0.json"
            original = held.read_bytes()
            self.assert_umami_cli(umami_config, other_state, 1, None, "--retry-held", "0")
            self.assertEqual(held.read_bytes(), original)
            self.assert_umami_cli(umami_config, other_state, 0, None, "--discard-held", "0")
            self.assertFalse(held.exists())
            fact = {"adapter": "umami", "settings": background, "statePath": other_state.name}
            health = maintenance.health(fact, self.root)
            self.assertEqual((health["unconfirmed_batches_total"], health["unconfirmed_views_total"]), (1, 2))
            self.assertEqual(
                [hit["path"] for batch in captured["goatcounter"] for hit in batch],
                ["/first/", "/second/", "/third/"],
            )
            self.assertEqual([[event["payload"]["url"] for event in batch] for batch in captured["umami"]],
                             [["/first/", "/second/"], ["/third/"], ["/first/", "/second/"]])
            self.assertEqual(captured["umami"][0], captured["umami"][2])
            first = captured["umami"][0][0]["payload"]
            self.assertEqual(first["url"], "/first/")
            self.assertEqual(first["hostname"], "site.test")
            self.assertEqual(first["ip"], "192.0.2.1")
            self.assertEqual(first["userAgent"], "Test Browser")
            self.assertEqual(first["referrer"], "https://example.test")
            self.assertEqual(first["timestamp"], 1796034030)  # UTC epoch seconds
        finally:
            server.shutdown()
            server.server_close()
            thread.join()

    def consumed_rotation(self, data=None):
        rotated = self.log.with_suffix(".jsonl.20261201")
        self.log.rename(rotated)
        self.log.touch()
        if data is not None:
            rotated.write_bytes(data)
        self.run_import()
        self.sent.clear()
        return rotated, {"statePath": self.state.name, "settings": self.config}

    def prune(self, path, *facts):
        return maintenance.inspect_rotation(
            path, reader.file_identity(self.log.stat()), facts, True, self.root, [], True,
        )

    def check_retired_inode_reuse(self, active):
        prefix = record("/" + "x" * reader.PREFIX_BYTES)
        old, new = (prefix + record(path) for path in ("/old", "/new"))
        self.assertEqual(len(old), len(new))
        self.assertEqual(old[:reader.PREFIX_BYTES], new[:reader.PREFIX_BYTES])
        rotated, fact = self.consumed_rotation(old)
        retired = reader.file_identity(rotated.stat())
        self.assertEqual(self.prune(rotated, fact), (True, False, False))
        self.assertFalse(rotated.exists())
        other = self.log.with_suffix(".jsonl.20261202")
        if active:
            self.log.rename(other)  # Keep the previous active accounted for.
        path = self.log if active else other
        path.write_bytes(new)
        # Force allocator reuse without relying on the filesystem's free list.
        inode = path.stat().st_ino
        original = reader.file_identity
        def identity(info):
            return retired if info.st_ino == inode else original(info)

        with patch.object(reader, "file_identity", identity), patch.object(maintenance, "file_identity", identity):
            if not active:
                self.assertEqual(self.prune(path, fact), (False, False, False))
            self.assertEqual(maintenance.health(fact, self.root)["lag_bytes"], len(new))
            self.run_import()
            self.run_import()
            self.assertEqual(self.sent, [reader.pageview(prefix), reader.pageview(record("/new"))])

    def test_retired_inode_reused_by_active_before_scan(self):
        self.check_retired_inode_reuse(active=True)

    def test_retired_inode_reused_by_rotation_before_scan(self):
        self.check_retired_inode_reuse(active=False)

    def test_retirement_crash_before_unlink_rescan_and_late_append(self):
        rotated, fact = self.consumed_rotation()
        unlink = Path.unlink
        def interrupt(path, *args, **kwargs):
            if path == rotated:
                raise SystemExit("crash before unlink")
            return unlink(path, *args, **kwargs)

        with patch.object(Path, "unlink", interrupt), self.assertRaises(SystemExit):
            self.prune(rotated, fact)
        self.run_import()
        self.assertEqual(self.sent, [])
        state = json.loads((self.state / "state.json").read_text())
        self.assertEqual(state["cursors"][reader.file_identity(rotated.stat())]["retired_name"], rotated.name)
        late = record("/late")
        with rotated.open("ab") as stream:
            stream.write(late[:-1])
        self.run_import()
        self.assertEqual(maintenance.health(fact, self.root)["lag_bytes"], len(late) - 1)
        self.assertEqual(self.prune(rotated, fact), (False, False, False))
        with rotated.open("ab") as stream:
            stream.write(b"\n")
        self.run_import()
        self.assertEqual(self.sent, [reader.pageview(late)])
        self.assertEqual(self.prune(rotated, fact), (True, False, False))

    def test_retirement_waits_for_all_reader_locks_and_proofs_before_marking(self):
        rotated, first = self.consumed_rotation()
        second = first | {"statePath": "second"}
        directory = self.root / second["statePath"]
        reader.run(self.config, directory, self.config, lambda _: None)
        checkpoint = self.state / "state.json"
        before = checkpoint.read_bytes()
        with (directory / "lock").open("rb") as lock:
            fcntl.flock(lock, fcntl.LOCK_SH)
            self.assertEqual(self.prune(rotated, first, second), (False, False, False))
        self.assertEqual(checkpoint.read_bytes(), before)
        with rotated.open("ab") as stream:
            stream.write(record("/late"))
        self.run_import()
        before = checkpoint.read_bytes()
        self.assertEqual(self.prune(rotated, first, second), (False, False, False))
        self.assertEqual(checkpoint.read_bytes(), before)
        reader.run(self.config, directory, self.config, lambda _: None)
        retired = reader.file_identity(rotated.stat())
        self.assertEqual(self.prune(rotated, first, second), (True, False, False))
        for fact in (first, second):
            state = json.loads((self.root / fact["statePath"] / "state.json").read_text())
            self.assertEqual(state["cursors"][retired]["retired_name"], rotated.name)

    def test_retention_requires_closed_writer_and_every_reader(self):
        first = self.root / "abird/goatcounter/first"
        second = self.root / "abird/umami/second"
        maintenance_state = self.root / "maintenance"
        umami_config = {
            "logFile": str(self.log),
            "websiteId": WEBSITE_ID,
            "hostname": "site.test",
            "address": "127.0.0.1",
            "port": 39321,
        }
        facts = {
            "first": {"adapter": "goatcounter", "statePath": str(first.relative_to(self.root)), "settings": self.config},
            "second": {"adapter": "umami", "statePath": str(second.relative_to(self.root)), "settings": umami_config},
        }
        cfg = self.root / "logrotate.conf"
        cfg.write_text(
            f'"{self.log}" {{\n daily\n maxsize 1\n rotate -1\n nocompress\n'
            ' dateext\n dateformat .%Y%m%d%H%M%S\n missingok\n notifempty\n create 0640\n}\n'
        )
        reopen = self.root / "reopen"
        settings = {
            "logs": {"page-fixture": {"path": str(self.log), "durable": True, "rotateConfig": str(cfg)}},
            "consumers": facts,
            "logrotate": shutil.which("logrotate"),
            "reopen": [reader.sys.executable, "-c", "from pathlib import Path; Path(__import__('sys').argv[1]).touch()", str(reopen)],
            "reclaim": [],
            "maxBytes": 1,
            "retainSeconds": 7 * 86400,
        }
        sent = []
        def consume(directory):
            if directory == first:
                with patch.object(importer, "deliver", lambda config, hits, key: sent.extend(hits)):
                    importer.run(self.config, directory, self.key)
            else:
                with patch.object(umami, "deliver", lambda config, hits: sent.extend(hits)):
                    umami.run(umami_config, directory)
            self.assertEqual(maintenance.health(
                facts["first" if directory == first else "second"], self.root,
            )["state_valid"], 1)
        def maintain():
            with contextlib.redirect_stderr(io.StringIO()):
                return maintenance.maintain(settings, maintenance_state, self.root)
        consume(first)
        consume(second)
        # An actual open writer survives the rename; no cursor equality
        # can establish that the writer has closed.
        with self.log.open("ab") as writer:
            ok, metrics = maintain()
            self.assertFalse(ok)
            rotations = list(self.root.glob("access.jsonl.*"))
            self.assertEqual(len(rotations), 1)
            rotated = rotations[0]
            self.assertTrue(reopen.exists())
            self.assertIn('website_log_writer_busy{source="page-fixture"} 1', maintenance.metric_lines(metrics))
            writer.write(record("/late/"))
            writer.flush()
            consume(first)
            consume(second)
            ok, metrics = maintain()
            self.assertFalse(ok)
            self.assertTrue(rotated.exists())
            writer.write(record("/last/"))
            writer.flush()
        consume(first)
        ok, metrics = maintain()
        self.assertFalse(ok)
        self.assertTrue(rotated.exists())
        self.assertIn(f'website_analytics_import_lag_bytes{{consumer="second"}} {len(record("/last/"))}', maintenance.metric_lines(metrics))
        consume(second)
        # An importer currently running holds its exclusive lock.
        with (second / "lock").open("rb") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            ok, _ = maintain()
            self.assertFalse(ok)
            self.assertTrue(rotated.exists())
        ok, metrics = maintain()
        self.assertTrue(ok)
        self.assertFalse(rotated.exists())
        self.assertIn('website_log_budget_exceeded{source="page-fixture"} 0', maintenance.metric_lines(metrics))
        consume(first)
        consume(second)
        self.assertEqual([hit["path"] for hit in sent].count("/last/"), 2)
        self.assertEqual([hit["path"] for hit in sent].count("/late/"), 2)
        metrics_path = self.root / "metrics.prom"
        maintenance.write_metrics(metrics_path, ok, metrics)
        self.assertIn("website_log_maintenance_ok 1", metrics_path.read_text())
        self.assertNotIn(str(self.log), metrics_path.read_text())

        # Additional jobs can share a textfile directory, even when their
        # source and consumer names coincide.
        named_path = self.root / "preview.prom"
        maintenance.write_metrics(named_path, ok, metrics, "preview")
        self.assertTrue(all('maintenance="preview"' in line for line in named_path.read_text().splitlines()))
        def series(path):
            return {line.rsplit(" ", 1)[0] for line in path.read_text().splitlines()}
        self.assertTrue(series(metrics_path).isdisjoint(series(named_path)))

    def test_rotation_fault_stays_in_its_own_family(self):
        bad = self.root / "other.jsonl"
        bad.touch()
        bad.with_suffix(".jsonl.1.gz").touch()
        conf = self.root / "healthy.conf"
        conf.write_text(f'"{self.log}" {{\n size 1\n rotate -1\n create 0640\n}}\n')
        rotations = self.root / "signals"
        settings = {
            "logs": {
                "bad": {"path": str(bad), "durable": False, "rotateConfig": "unused"},
                "good": {"path": str(self.log), "durable": False, "rotateConfig": str(conf)},
            },
            "consumers": {}, "logrotate": shutil.which("logrotate"),
            "reopen": ["touch", str(rotations)], "reclaim": [], "maxBytes": 1, "retainSeconds": 86400,
        }
        with contextlib.redirect_stderr(io.StringIO()):
            ok, metrics = maintenance.maintain(settings, self.root / "maintenance", self.root)
        self.assertFalse(ok)
        metrics = list(maintenance.metric_lines(metrics))
        self.assertIn('website_log_rotation_ok{source="bad"} 0', metrics)
        self.assertIn('website_log_rotation_ok{source="good"} 1', metrics)
        self.assertTrue(bad.with_suffix(".jsonl.1.gz").exists())
        self.assertEqual(self.log.stat().st_size, 0)
        self.assertFalse(self.log.with_suffix(".jsonl.1").exists())
        self.assertTrue(rotations.exists())

    def test_maintenance_budget_prioritizes_reopen_and_resumes(self):
        paths = {name: self.root / f"{name}.jsonl" for name in ("a", "b")}
        for path in paths.values():
            path.touch()
            for suffix in (".1", ".2"):
                path.with_suffix(".jsonl" + suffix).write_bytes(b"fixture")
        settings = {
            "logs": {name: {"path": str(path), "durable": True, "rotateConfig": name}
                     for name, path in paths.items()},
            "consumers": {"reader": {"settings": {"logFile": str(paths["a"])}}},
            "logrotate": "rotate", "reopen": ["reopen"], "reclaim": [],
            "maxBytes": 1024, "retainSeconds": 86400,
        }
        clock = [0]
        calls = []
        rotate_results = iter([False, True, True])

        def command(argv, *, deadline=None):
            calls.append((argv[0], argv[-1]))
            self.assertGreater(deadline, clock[0])
            if argv[0] == "rotate":
                clock[0] = deadline
                return next(rotate_results)
            return True

        def inspect(path, *args, deadline=None):
            calls.append(("retire", path.name))
            self.assertGreater(deadline, clock[0])
            clock[0] = deadline
            return False, False, False

        def health(*args, deadline=None):
            calls.append(("health", "reader"))
            self.assertGreater(deadline, clock[0])
            return {"state_valid": 1}

        with patch.object(maintenance.time, "monotonic", lambda: clock[0]), \
             patch.object(maintenance, "run_command", command), \
             patch.object(maintenance, "inspect_rotation", inspect), \
             patch.object(maintenance, "health", health), \
             contextlib.redirect_stderr(io.StringIO()):
            # Unknown, failed-but-deferred, then recovered rotation outcomes.
            for name, suffix, reopen, outcomes in (
                ("a", ".1", True, {"a": False}),
                ("b", ".1", True, {"a": False, "b": True}),
                ("a", ".2", False, {"a": True, "b": True}),
            ):
                calls.clear()
                ok, metrics = maintenance.maintain(settings, self.root / "maintenance", self.root)
                metrics = list(maintenance.metric_lines(metrics))
                self.assertEqual(ok, all(outcomes.values()))
                self.assertEqual(
                    {m for m in metrics if m.startswith("website_log_rotation_ok{")},
                    {f'website_log_rotation_ok{{source="{n}"}} {int(v)}' for n, v in outcomes.items()},
                )
                expected = [("rotate", name)]
                if reopen:
                    expected.append(("reopen", "reopen"))
                expected += [("retire", paths[name].name + suffix), ("health", "reader")]
                self.assertEqual(calls, expected)
                self.assertIn('website_log_maintenance_deferred{phase="rotate"} 1', metrics)
                self.assertIn('website_log_maintenance_deferred{phase="retire"} 2', metrics)
                self.assertIn('website_log_maintenance_deferred{phase="health"} 0', metrics)
                self.assertIn('website_analytics_import_state_valid{consumer="reader"} 1', metrics)

    def test_retention_pending_and_log_only_preserve_rotations(self):
        directory = self.root / "abird/goatcounter/first"
        reader.run(self.config, directory, self.config, lambda _: None)
        rotated = self.log.with_suffix(".jsonl.1")
        self.log.rename(rotated)
        self.log.touch()
        reader.run(self.config, directory, self.config, lambda _: None)
        active = reader.file_identity(self.log.stat())
        facts = [{"adapter": "goatcounter", "statePath": str(directory.relative_to(self.root)), "settings": self.config}]
        state_path = directory / "state.json"
        state = json.loads(state_path.read_text())
        state["pending"] = {"fixture": "ambiguous"}
        reader.save(state_path, state)
        self.assertEqual(maintenance.inspect_rotation(rotated, active, facts, True, self.root, [], True), (False, False, False))
        self.assertTrue(rotated.exists())
        del state["pending"]
        reader.save(state_path, state)
        self.assertEqual(maintenance.inspect_rotation(rotated, active, facts, True, self.root, [], True), (False, False, False))
        self.assertTrue(rotated.exists())
        # A manual log-only source has no acknowledgement authority.
        self.assertEqual(maintenance.inspect_rotation(rotated, active, [], True, self.root, [], True), (False, False, False))
        self.assertTrue(rotated.exists())
        # Best-effort operational logs have an explicit finite policy.
        self.assertEqual(maintenance.inspect_rotation(rotated, active, [], False, self.root, [], True), (True, False, False))
        self.assertFalse(rotated.exists())

    def test_compressed_rotation_is_not_silently_skipped(self):
        self.log.with_suffix(".jsonl.1.gz").write_bytes(b"compressed")
        with self.assertRaisesRegex(reader.ImportFailure, "compressed"):
            self.run_import()


if __name__ == "__main__":
    unittest.main()
