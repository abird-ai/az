import os
import json
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path


SUPPORT = Path(__file__).resolve().parents[1]
POLICY_FILE = Path(__file__).with_name("policy.json").resolve()
TMP_ROOT = Path(tempfile.gettempdir())


class UpdateSourceDiscoveryTests(unittest.TestCase):
    def setUp(self):
        TMP_ROOT.mkdir(parents=True, exist_ok=True)
        self.temp_dir = tempfile.TemporaryDirectory(
            prefix="test-update-discovery.", dir=TMP_ROOT
        )
        self.repo = Path(self.temp_dir.name) / "repo"
        (self.repo / "lib/repo/update").mkdir(parents=True)
        (self.repo / "lib/ext").mkdir(parents=True)
        (self.repo / "pkgs/ext").mkdir(parents=True)
        for name in ("lib.sh", "update.sh", "helper.py", "source_files.py"):
            shutil.copy2(SUPPORT / name, self.repo / "lib/repo/update")
        subprocess.run(["git", "init", "-q", str(self.repo)], check=True)
        (self.repo / "flake.nix").write_text("{outputs = {...}: {};}")
        self.query = self.repo / "query.nix"
        self.query.write_text("configs: configs")
        self.bin = self.repo / "bin"
        self.bin.mkdir()
        # Only fixture commands; never consult the host's gh login.
        for name in ("basename", "bash", "dirname", "git", "jq", "python3", "realpath", "sort"):
            executable = shutil.which(name)
            self.assertIsNotNone(executable, f"missing test dependency: {name}")
            (self.bin / name).symlink_to(executable)

    def tearDown(self):
        self.temp_dir.cleanup()

    def add_unit(self, root, name, sources=False, updater=False):
        unit = self.repo / root / name
        unit.mkdir(parents=True)
        if sources:
            (unit / "sources.nix").write_text("{}\n")
        if updater:
            script = unit / "update.sh"
            script.write_text(f'#!{shutil.which("bash")}\nprintf invoked >"$TRACE"\n')
            script.chmod(0o755)
        return unit

    def add_command(self, name, body):
        command = self.bin / name
        command.write_text(f"#!{shutil.which('bash')}\n{body}\n")
        command.chmod(0o755)

    def stub_reporter(self, body):
        reporter = self.repo / "lib/repo/update/helper.py"
        reporter.unlink()
        reporter.write_text(
            f"import runpy, sys\nif sys.argv[1] == 'validate-policy':\n"
            f"    runpy.run_path({str(SUPPORT / 'helper.py')!r}, run_name='__main__')\n"
            + body
        )

    def run_update(self, *args, trace=None, env=None, xtrace=False, policy=POLICY_FILE):
        full_env = os.environ.copy()
        for name in ("GITHUB_TOKEN", "GH_TOKEN", "NIX_CONFIG"):
            full_env.pop(name, None)
        full_env["PATH"] = str(self.bin)
        full_env.update(env or {})
        if trace is not None:
            full_env["TRACE"] = str(trace)
        command = [self.bin / "bash"] + (["-x"] if xtrace else []) + [
            self.repo / "lib/repo/update/update.sh",
            policy, self.query, "--repo", self.repo,
        ]
        return subprocess.run(
            [*command, *args],
            check=False,
            capture_output=True,
            text=True,
            env=full_env,
        )

    def trace_github_token(self):
        trace = Path(self.temp_dir.name) / "trace"
        unit = self.add_unit("lib/ext", "example", sources=True, updater=True)
        (unit / "update.sh").write_text(
            f'#!{shutil.which("bash")}\nprintf "%s\\n%s\\n" '
            '"${GITHUB_TOKEN-}" "${NIX_CONFIG-}" >"$TRACE"\n'
        )
        return trace

    def assert_github_token(self, trace, token):
        self.assertEqual(
            trace.read_text().splitlines(),
            [token, "warn-dirty = false", f"extra-access-tokens = github.com={token}"],
        )

    def test_explicit_github_token_configures_reporters_and_nix_without_gh(self):
        trace = self.trace_github_token()
        self.add_command("gh", 'printf called >"$TRACE.gh"\nexit 1')
        for github_token, expected in [("github_test_token", "github_test_token"), ("", "gh_test_token")]:
            with self.subTest(github_token=github_token):
                result = self.run_update(
                    "--only-ext",
                    trace=trace,
                    env={
                        "GH_TOKEN": "gh_test_token",
                        "GITHUB_TOKEN": github_token,
                        "NIX_CONFIG": "warn-dirty = false",
                    },
                )
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assert_github_token(trace, expected)
                self.assertEqual(result.stderr, "GitHub auth: using token from environment\n")
                self.assertFalse(trace.with_suffix(".gh").exists())

    def test_gh_login_configures_reporters_and_nix_without_tracing_token(self):
        trace = self.trace_github_token()
        self.add_command(
            "gh",
            '[[ "$GH_PROMPT_DISABLED" == 1 && "$*" == "auth token --hostname github.com" ]] || exit 1\n'
            'printf "%s\\n" cached_test_token',
        )
        result = self.run_update(
            "--only-ext",
            trace=trace,
            env={"GH_HOST": "enterprise.example", "NIX_CONFIG": "warn-dirty = false"},
            xtrace=True,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assert_github_token(trace, "cached_test_token")
        self.assertIn("GitHub auth: using token from gh\n", result.stderr)
        self.assertNotIn("cached_test_token", result.stdout + result.stderr)
        self.assertIn("+ run_updates", result.stderr)

    def test_unavailable_gh_credentials_leave_nix_config_unchanged(self):
        trace = self.trace_github_token()
        for installed in (False, True):
            with self.subTest(installed=installed):
                if installed:
                    self.add_command("gh", "echo not-logged-in >&2\necho stray-output\nexit 1")
                result = self.run_update(
                    "--only-ext", trace=trace, env={"NIX_CONFIG": "warn-dirty = false"}
                )
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(result.stderr, "GitHub auth: public\n")
                self.assertEqual(trace.read_text().splitlines(), ["", "warn-dirty = false"])

    def test_explicit_source_layout_is_not_tied_to_repository_paths(self):
        layout = json.loads(POLICY_FILE.read_text())
        layout["sourceRoots"] = {"external": "vendor", "packages": "owned"}
        policy = self.repo / "alternate.json"
        policy.write_text(json.dumps(layout))
        self.add_unit("vendor", "example", sources=True, updater=True)
        trace = self.repo / "trace"
        result = self.run_update("--only-ext-example", trace=trace, policy=policy)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(trace.read_text(), "invoked")

    def test_sources_and_updater_participate_in_updates(self):
        trace = Path(self.temp_dir.name) / "trace"
        self.add_unit("lib/ext", "example", sources=True, updater=True)

        result = self.run_update("--only-ext", trace=trace)

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(trace.read_text(), "invoked")

    def test_sources_without_updater_are_report_only(self):
        unit = self.add_unit("pkgs/ext", "example", sources=True)
        trace = Path(self.temp_dir.name) / "trace"
        self.stub_reporter('import os, sys\nfrom pathlib import Path\nPath(os.environ["TRACE"]).write_text("\\n".join(sys.argv[1:]) + "\\n")\n')

        result = self.run_update("--report", "--only-pkgs-ext", trace=trace)

        self.assertEqual(result.returncode, 0, result.stderr)
        arguments = trace.read_text().splitlines()
        self.assertEqual(arguments[0], "report-sources")
        self.assertIn(str(unit / "sources.nix"), arguments)

        trace.unlink()
        result = self.run_update("--only-pkgs-ext", trace=trace)

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse(trace.exists())
        self.assertIn("No external update scripts selected", result.stdout)

    def test_policy_and_selection_fail_before_running_any_update(self):
        trace = self.repo / "trace"
        self.add_unit("lib/ext", "example", sources=True, updater=True)
        result = self.run_update("--only-flake", "--only-images", trace=trace)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("at most one", result.stderr)
        policy = self.repo / "bad.json"
        data = json.loads(POLICY_FILE.read_text())
        data["childFlakes"]["inputs"]["crane"]["required"] = "false"
        policy.write_text(json.dumps(data))
        result = self.run_update("--only-ext", trace=trace, policy=policy)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("invalid child input rule", result.stderr)
        self.assertFalse(trace.exists())

    def test_dry_run_cannot_start_a_write_phase(self):
        trace = self.repo / "trace"
        self.add_unit("lib/ext", "example", sources=True, updater=True)
        for options in ((), ("--only-ext",), ("--only-images", "--report")):
            with self.subTest(options=options):
                result = self.run_update("--dry-run", *options, trace=trace)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("--dry-run requires --only-images", result.stderr)
                self.assertFalse(trace.exists())

    def test_source_alias_fails_before_any_update(self):
        trace = self.repo / "trace"
        unit = self.add_unit("lib/ext", "example", sources=True, updater=True)
        alias = self.repo / "lib/ext/alias"
        alias.symlink_to(unit, target_is_directory=True)
        result = self.run_update("--only-ext", trace=trace)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Unsafe source unit alias", result.stderr)
        self.assertFalse(trace.exists())

    def test_units_run_from_selected_checkout(self):
        trace = self.repo / "trace"
        unit = self.add_unit("lib/ext", "example", sources=True, updater=True)
        (unit / "update.sh").write_text(
            f'#!{shutil.which("bash")}\n'
            'printf "%s" "$PWD" >"$TRACE"\n'
        )
        result = self.run_update("--only-ext", trace=trace)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(trace.read_text(), str(self.repo))

    def test_directory_without_convention_files_is_ignored(self):
        self.add_unit("lib/ext", "example")

        result = self.run_update("--only-ext")

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("No external update scripts selected", result.stdout)

    def test_updater_without_sources_is_rejected(self):
        self.add_unit("lib/ext", "example", updater=True)

        result = self.run_update("--only-ext")

        self.assertNotEqual(result.returncode, 0)
        self.assertIn("has no sibling sources.nix", result.stderr)

    def test_non_executable_updater_is_rejected(self):
        unit = self.add_unit("lib/ext", "example", sources=True, updater=True)
        (unit / "update.sh").chmod(0o644)

        result = self.run_update("--only-ext")

        self.assertNotEqual(result.returncode, 0)
        self.assertIn("is not executable", result.stderr)

    def test_named_update_and_report_use_input_paths_not_node_ids(self):
        shutil.copy2(SUPPORT / "images.py", self.repo / "lib/repo/update")
        self.query = ""
        policy = self.repo / "policy.json"
        policy.write_text(json.dumps({
            "sourceRoots": {}, "childFlakes": None,
            "images": {"sharedOnly": True, "sharedRoot": "lib"},
        }))
        lock = self.repo / "flake.lock"
        old = {
            "root": "entry", "version": 7,
            "nodes": {
                "entry": {"inputs": {"az": "az_2", "platform": "platform", "alias": ["az", "lib"]}},
                "az_2": {"locked": {"rev": "old"}, "inputs": {"lib": "lib"}},
                "lib": {"locked": {"rev": "old-lib"}},
                "platform": {"locked": {"rev": "stable"}, "inputs": {"az": "az"}},
                "az": {"locked": {"rev": "nested"}},
            },
        }
        lock.write_text(json.dumps(old))
        self.add_command("nix", r'''
set -eu
if [[ $1 == flake && $2 == update ]]; then
    [[ $5 == --output-lock-file && $7 == az ]]
    printf '%s' "$CANDIDATE" >"$6"
else
    [[ $3 == metadata ]]
    jq '{locks: .}' flake.lock
fi
''')
        report = self.run_update("--only-flake", "--report", policy=policy)
        self.assertEqual(report.returncode, 0, report.stderr)
        self.assertEqual(report.stdout.splitlines(), [
            "flake:", "- alias: follows az/lib", "- az: old", "- az/lib: old-lib",
            "- platform: stable", "- platform/az: nested",
        ])

        # Renumber both AZ nodes and change the selected dependency followed by alias.
        candidate = json.loads(lock.read_text())
        nodes = candidate["nodes"]
        nodes["entry"]["inputs"]["az"] = "az"
        nodes["platform"]["inputs"]["az"] = "az_2"
        nodes["az"], nodes["az_2"] = nodes["az_2"], nodes["az"]
        nodes["az"]["locked"]["rev"] = "new"
        nodes["lib"]["locked"]["rev"] = "new-lib"

        def update(nested):
            nodes["az_2"]["locked"]["rev"] = nested
            return self.run_update("--only-flake=az", policy=policy,
                                   env={"CANDIDATE": json.dumps(candidate)})

        refused = update("drift")
        self.assertNotEqual(refused.returncode, 0)
        self.assertIn("unrelated input: platform/az", refused.stderr)
        self.assertEqual(lock.read_text(), json.dumps(old))
        accepted = update("nested")
        self.assertEqual(accepted.returncode, 0, accepted.stderr)
        self.assertEqual(json.loads(lock.read_text()), candidate)

    def test_lock_update_preserves_held_deployment_without_local_image_pin(self):
        shutil.copy2(SUPPORT / "images.py", self.repo / "lib/repo/update")
        policy = self.repo / "policy.json"
        policy.write_text(json.dumps({"sourceRoots": {}, "childFlakes": None, "images": {}}))
        lock = self.repo / "flake.lock"
        old = '{"nodes":{"root":{"inputs":{"az":"az"}},"az":{"locked":{"rev":"old"}}},"root":"root","version":7}'
        lock.write_text(old)
        # Only Nix is stubbed. The selected lock supplies the rendered default.
        self.add_command("nix", r'''
set -eu
if [[ $1 == flake && $2 == update ]]; then
    [[ $5 == --output-lock-file && ${7-} == "$INPUT" ]]
    jq '.nodes.az.locked.rev = "new"' flake.lock >"$6"
else
    [[ $2 == eval ]]
    if [[ -z $INPUT ]]; then shift; fi
    [[ $3 == --reference-lock-file && $5 == --no-update-lock-file ]]
    image=example/db:1
    if [[ $(jq -r .nodes.az.locked.rev "$4") == new ]]; then image="$CANDIDATE"; fi
    jq -n --arg image "$image" '{node:{podmanSources:{stack:{main:{
        imageUpdateHolds:{db:"migration needed"},source:{services:{db:{image:$image}}}
    }}}}}'
fi
''')
        for selector, name in (("--only-flake=az", "az"), ("--only-flake", "")):
            result = self.run_update(selector, "--skip-images", policy=policy,
                                     env={"INPUT": name, "CANDIDATE": "example/db:2"})
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("node/stack/main/db: held image example/db:1 -> example/db:2", result.stderr)
            self.assertEqual(lock.read_text(), old)

        result = self.run_update("--only-flake=az", policy=policy,
                                 env={"INPUT": "az", "CANDIDATE": "example/db:1"})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(json.loads(lock.read_text())["nodes"]["az"]["locked"]["rev"], "new")

    def test_podman_images_report_and_update_use_same_tool(self):
        trace = Path(self.temp_dir.name) / "trace"
        updater = self.repo / "lib/repo/update/images.py"
        updater.write_text('import os, sys\nfrom pathlib import Path\nPath(os.environ["TRACE"]).write_text("\\n".join(sys.argv[1:]) + "\\n")\n')
        updater.chmod(0o755)

        result = self.run_update("--report", "--only-images", trace=trace)

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("--report", trace.read_text().splitlines())

        trace.unlink()
        result = self.run_update("--only-images", trace=trace)

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotIn("--report", trace.read_text().splitlines())
        self.assertNotIn("--dry-run", trace.read_text().splitlines())

        result = self.run_update("--only-images", "--dry-run", trace=trace)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("--dry-run", trace.read_text().splitlines())

    def test_report_footer_names_failed_updaters_with_serial_and_parallel_jobs(self):
        for name, status in [("bad-a", 7), ("bad-b", 9), ("good", 0)]:
            unit = self.add_unit("lib/ext", name, sources=True, updater=True)
            (unit / "update.sh").write_text(f"#!{shutil.which('bash')}\nexit {status}\n")
        for jobs in [1, 4]:
            with self.subTest(jobs=jobs):
                result = self.run_update("--only-ext", "--report", "--jobs", str(jobs))
                self.assertEqual(result.returncode, 9, result.stderr)
                self.assertIn("Report failures:", result.stderr)
                self.assertIn("lib/ext/bad-a/update.sh (exit 7)", result.stderr)
                self.assertIn("lib/ext/bad-b/update.sh (exit 9)", result.stderr)
                self.assertNotIn("lib/ext/good/update.sh", result.stderr)

    def test_report_footer_names_failed_source_reporter(self):
        self.add_unit("pkgs/ext", "example", sources=True)
        self.stub_reporter("raise SystemExit(5)\n")
        result = self.run_update("--only-pkgs-ext", "--report")
        self.assertEqual(result.returncode, 5, result.stderr)
        self.assertIn("pkgs/ext source report", result.stderr)
        self.assertIn("update/helper.py", result.stderr)
        self.assertIn("exit 5", result.stderr)

    def test_report_footer_names_failed_image_reporter(self):
        reporter = self.repo / "lib/repo/update/images.py"
        reporter.write_text("raise SystemExit(6)\n")
        reporter.chmod(0o755)
        result = self.run_update("--only-images", "--report")
        self.assertEqual(result.returncode, 6, result.stderr)
        self.assertIn("Report failures:", result.stderr)
        self.assertIn("update/images.py (exit 6)", result.stderr)

    def test_earlier_failure_is_reported_after_successful_image_report(self):
        unit = self.add_unit("lib/ext", "nvidia", sources=True, updater=True)
        (unit / "update.sh").write_text(f"#!{shutil.which('bash')}\nexit 1\n")
        reporter = self.repo / "lib/repo/update/images.py"
        reporter.write_text("print('image report completed')\n")
        reporter.chmod(0o755)
        result = self.run_update("--report", "--skip-flake", "--skip-pkgs-ext")
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn("image report completed", result.stdout)
        self.assertIn("lib/ext/nvidia/update.sh (exit 1)", result.stderr)
        self.assertNotIn("images.py", result.stderr)

    def test_report_footer_names_failed_flake_metadata(self):
        self.add_command("nix", "printf '{}\\n'\nexit 3")
        result = self.run_update("--only-flake", "--report")
        self.assertEqual(result.returncode, 3, result.stderr)
        self.assertIn("flake metadata (exit 3)", result.stderr)


if __name__ == "__main__":
    unittest.main()
