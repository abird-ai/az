"""Abird-owned Nixbot coverage; discovered beneath the repository prefix."""

import re
import unittest
from pathlib import Path


class AbirdRustParityLedgerTest(unittest.TestCase):
    def test_rust_parity_ledger_covers_every_legacy_test_once(self):
        test_dir = Path(__file__).parents[1]
        ledger_path = Path(__file__).with_name("TEST-DISPOSITION.md")
        source = "\n".join(
            path.read_text(encoding="utf-8")
            for path in (test_dir / "test_nixbot.py", Path(__file__))
        )
        legacy_tests = re.findall(
            r"^\s+def (test_[A-Za-z0-9_]+)\(", source, re.MULTILINE
        )
        ledger_rows = re.findall(
            r"^\|\s*(\d+)\s*\|\s*`(test_[A-Za-z0-9_]+)`\s*\|",
            ledger_path.read_text(encoding="utf-8"),
            re.MULTILINE,
        )
        ledger_tests = [name for _, name in ledger_rows]
        self.assertEqual(len(legacy_tests), len(set(legacy_tests)))
        self.assertEqual(len(ledger_tests), len(set(ledger_tests)))
        self.assertEqual(sorted(legacy_tests), sorted(ledger_tests))
