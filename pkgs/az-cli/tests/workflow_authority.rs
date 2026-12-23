use std::fs;
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::process::{Command, Output};

use tempfile::{TempDir, tempdir};

#[path = "../src/test_support.rs"]
mod test_support;

const CONFIG: &str = "standalone.json";

fn fixture() -> TempDir {
    let dir = tempdir().unwrap();
    let root = dir.path();
    for file in [
        "flake.nix",
        "pkgs/manifest.nix",
        "hosts/default.nix",
        "hosts/nixbot.nix",
        "data/secrets/default.nix",
    ] {
        let path = root.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "{}\n").unwrap();
    }
    test_support::write_executable(&root.join("nix"), r#"#!/bin/sh
printf '%s\n' '{"hosts":{"ci":{"target":"192.0.2.1"}},"config":{"controller":"ci","transferBroker":"ci"}}'
"#).unwrap();
    test_support::write_executable(&root.join("ssh"), "#!/bin/sh\n: > \"$0.called\"\nexit 97\n")
        .unwrap();
    let config = serde_json::json!({
        "schema_version": 1, "ssh": {"program": root.join("ssh")},
        "hosts": {"standalone": {"address": "192.0.2.2"}}
    });
    fs::write(root.join(CONFIG), config.to_string()).unwrap();
    dir
}

fn command(root: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_az"));
    cmd.current_dir(root)
        .env_clear()
        .env("HOME", root)
        .env("TMPDIR", root)
        .env("PATH", root)
        .env("XDG_STATE_HOME", root.join("xdg"))
        .env("NIXBOT_ROUTE", "default")
        .env("AZ_NIX", root.join("nix"))
        .env("AZ_SSH", root.join("ssh"));
    cmd
}

fn invoke(root: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
    let output = command(root)
        .envs(env.iter().copied())
        .arg("--json")
        .args(args)
        .output()
        .unwrap();
    for path in [
        "selected",
        "xdg",
        ".local/state",
        ".agents/runs",
        "ssh.called",
    ] {
        assert!(!root.join(path).exists(), "{args:?} {env:?} created {path}");
    }
    output
}

fn rejected(root: &Path, args: &[&str], env: &[(&str, &str)], hint: &str) {
    let output = invoke(root, args, env);
    assert!(
        !output.status.success(),
        "unexpected success: {args:?} {env:?}"
    );
    // Runtime errors use JSON stdout; argument conflicts may use Clap's stderr.
    let message = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        message.to_ascii_lowercase().contains(hint),
        "{args:?} {env:?}: {message}"
    );
}

#[test]
fn paths_do_not_select_a_workflow_controller() {
    let dir = fixture();
    let root = dir.path();
    rejected(
        root,
        &["--state-dir", "selected", "transaction", "list"],
        &[],
        "controller",
    );
    // Non-dry resume would open the journal and lock before looking up the ID.
    rejected(
        root,
        &["--config", CONFIG, "transaction", "resume", "missing"],
        &[],
        "controller",
    );
    for input in [("AZ_STATE_DIR", "selected"), ("AZ_CONFIG", CONFIG)] {
        rejected(root, &["transaction", "list"], &[input], "controller");
    }
    rejected(
        root,
        &[
            "--config", CONFIG, "host", "move", "--from", "source", "--to", "ci", "--dry",
        ],
        &[],
        "controller",
    );

    let authority = &[
        "--controller=local",
        "--state-dir=selected",
        "--config",
        CONFIG,
    ][..];
    let local = invoke(root, &[authority, &["transaction", "list"]].concat(), &[]);
    assert!(local.status.success(), "{local:?}");
    assert_eq!(local.stdout, b"[]\n");
    let backup = invoke(root, &[authority, &["backup", "list"]].concat(), &[]);
    assert!(backup.status.success(), "{backup:?}");
    assert_eq!(backup.stdout, b"[]\n");
    rejected(
        root,
        &[
            "--controller",
            "ci",
            "--state-dir",
            "selected",
            "backup",
            "list",
        ],
        &[],
        "local journal",
    );
    rejected(
        root,
        &["backup", "list"],
        &[("AZ_CONTROLLER", "ci")],
        "local journal",
    );
    rejected(
        root,
        &[authority, &["transaction", "show", "missing"]].concat(),
        &[],
        "selected/workflow-transactions/missing.json",
    );
    let direct = invoke(
        root,
        &["--config", CONFIG, "host", "show", "standalone"],
        &[],
    );
    assert!(direct.status.success(), "{direct:?}");
    let host: serde_json::Value = serde_json::from_slice(&direct.stdout).unwrap();
    assert_eq!(host["address"], "192.0.2.2");
}

#[test]
fn remote_read_and_dry_run_forward_one_result_without_a_publication_agent() {
    let dir = fixture();
    let root = dir.path();
    test_support::write_executable(
        &root.join("ssh"),
        "#!/bin/sh\nprintf '%s\\n' \"$@\" >> \"$0.log\"\nprintf '%s\\n' '{\"error\":\"remote\"}'\nexit 17\n",
    )
    .unwrap();
    for args in [
        &["transaction", "list"][..],
        &["transaction", "resume", "example", "--dry"][..],
        &[
            "--state-dir",
            "trial",
            "--controller",
            "ci",
            "host",
            "move",
            "--from",
            "a",
            "--to",
            "b",
            "--dry",
        ],
    ] {
        let result = invoke(root, args, &[("SSH_AUTH_SOCK", "/must-not-be-inspected")]);
        assert!(!result.status.success());
        assert_eq!(result.stdout, b"{\"error\":\"remote\"}\n", "{result:?}");
        assert!(result.stderr.is_empty(), "{result:?}");
        let log = root.join("ssh.log");
        let wire = fs::read_to_string(&log).unwrap();
        assert!(wire.lines().any(|arg| arg == "-a"));
        assert!(!wire.lines().any(|arg| arg == "-A"));
        let endpoint = "'/etc/az/controller'";
        let child = if args.contains(&"--state-dir") {
            "trial"
        } else {
            "."
        };
        assert_eq!(wire.matches(endpoint).count(), 1, "{wire}");
        assert!(wire.contains(&format!("{endpoint} '{child}'")), "{wire}");
        assert!(!wire.contains("--state-dir") && !wire.contains("--controller"));
        assert!(!wire.contains("--operator="));
        fs::remove_file(log).unwrap();
    }
}

#[test]
fn forwarding_rejects_first_contact_on_the_controller_or_any_jump_before_ssh() {
    let dir = fixture();
    let root = dir.path();
    let socket = root.join("dummy-agent");
    let _listener = UnixListener::bind(&socket).unwrap();
    test_support::write_executable(&root.join("git"), "#!/bin/sh\nexit 0\n").unwrap();
    let git = root.join("git");
    let env = [
        ("SSH_AUTH_SOCK", socket.to_str().unwrap()),
        ("AZ_GIT", git.to_str().unwrap()),
        ("AZ_PROJECTION_BRANCH", "dev"),
    ];
    rejected(
        root,
        &["transaction", "prepare", "example"],
        &env,
        "knownhosts for",
    );
    test_support::write_executable(
        &root.join("nix"),
        r#"#!/bin/sh
echo '{"hosts":{
  "ci":{"target":"192.0.2.1","proxyJump":"parent","knownHosts":"ci-key"},
  "parent":{"target":"192.0.2.2","proxyJump":"outer","knownHosts":"parent-key"},
  "outer":{"target":"192.0.2.3"}
},"config":{"controller":"ci","transferBroker":"ci"}}'
"#,
    )
    .unwrap();
    rejected(root, &["transaction", "resume", "example"], &env, "outer");
    test_support::write_executable(
        &root.join("nix"),
        r#"#!/bin/sh
echo '{"hosts":{
  "ci":{"target":"192.0.2.1","proxyCommand":"opaque %h","knownHosts":"ci-key"}
},"config":{"controller":"ci","transferBroker":"ci"}}'
"#,
    )
    .unwrap();
    rejected(
        root,
        &["transaction", "resume", "example"],
        &env,
        "named proxyjump",
    );
}

#[test]
fn controller_gets_only_the_branch_used_by_operator_preflight() {
    let dir = fixture();
    let root = dir.path();
    rejected(
        root,
        &["transaction", "resume", "example"],
        &[],
        "publication requires",
    );
    let socket = root.join("dummy-agent");
    let _listener = UnixListener::bind(&socket).unwrap();
    test_support::write_executable(
        &root.join("git"),
        r#"#!/bin/sh
printf '%s\n' "$*" >> "$0.log"
case "$*" in
  *user.name) echo "Test Operator" ;;
  *user.email) echo "operator@example.invalid" ;;
  *user.signingKey) echo "/private/local/path" ;;
esac
"#,
    )
    .unwrap();
    test_support::write_executable(
        &root.join("ssh"),
        "#!/bin/sh\nprintf '%s\\n' \"$@\" >> \"$0.log\"\necho '{}'\n",
    )
    .unwrap();
    test_support::write_executable(
        &root.join("nix"),
        r#"#!/bin/sh
echo '{"hosts":{
  "ci":{"target":"192.0.2.1","proxyJump":"parent","knownHosts":"ci-key"},
  "parent":{"target":"192.0.2.2","knownHosts":"parent-key"}
},"config":{"controller":"ci","transferBroker":"ci"}}'
"#,
    )
    .unwrap();
    for (flags, branch) in [
        (&[][..], "from-env"),
        (&["--projection-branch=inline"][..], "inline"),
        (&["--projection-branch", "separate"][..], "separate"),
    ] {
        let output = command(root)
            .env("SSH_AUTH_SOCK", &socket)
            .env("AZ_GIT", root.join("git"))
            .env("AZ_PROJECTION_BRANCH", "from-env")
            .arg("--git-program")
            .arg(root.join("git"))
            .arg("--nix-program")
            .arg(root.join("nix"))
            .args(["--json", "transaction", "resume", "example"])
            .args(flags)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let git = fs::read_to_string(root.join("git.log")).unwrap();
        assert!(
            git.contains(&format!(
                "merge-base --is-ancestor HEAD refs/remotes/origin/{branch}\n"
            )),
            "{git}"
        );
        let wire = fs::read_to_string(root.join("ssh.log")).unwrap();
        assert_eq!(wire.matches("--projection-branch").count(), 1, "{wire}");
        assert!(wire.contains("--operator=") && wire.contains("operator@example.invalid"));
        assert!(!wire.contains("/private/local/path"));
        assert!(wire.lines().any(|arg| arg == "-A"), "{wire}");
        assert!(!wire.contains("accept-new"), "{wire}");
        assert_eq!(
            wire.matches("StrictHostKeyChecking=yes").count(),
            2,
            "{wire}"
        );
        assert_eq!(
            wire.matches("GlobalKnownHostsFile=/dev/null").count(),
            2,
            "{wire}"
        );
        assert_eq!(wire.matches("UserKnownHostsFile=").count(), 2, "{wire}");
        let proxy = wire
            .lines()
            .find(|s| s.starts_with("ProxyCommand="))
            .unwrap();
        assert!(
            proxy.contains("StrictHostKeyChecking=yes") && proxy.contains("'-a'"),
            "{wire}"
        );
        assert!(!proxy.contains("'-A'"), "{wire}");
        assert!(
            !wire.contains("--git-program") && !wire.contains("--nix-program"),
            "{wire}"
        );
        assert!(
            wire.contains(&format!("'--projection-branch={branch}'")),
            "{wire}"
        );
        fs::remove_file(root.join("git.log")).unwrap();
        fs::remove_file(root.join("ssh.log")).unwrap();
    }
}

#[test]
fn installed_controller_uses_the_same_portable_argument_boundary() {
    let dir = fixture();
    let root = dir.path();
    let run = |extra: &[&str]| {
        command(root)
            .arg("_controller")
            .arg(root)
            .arg(root.join(CONFIG))
            .arg(root.join("selected"))
            .arg("dev")
            .args(["--json", "transaction", "list"])
            .args(extra)
            .output()
            .unwrap()
    };
    let output = run(&[]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"[]\n");
    for override_args in [
        &["--state-dir=/wrong"][..],
        &["--controller", "local"][..],
        &["--local"][..],
        &["--local-run", "other"][..],
        &["--repo-root", "/wrong"][..],
        &["--config=/wrong"][..],
        &["--git-program=/wrong"][..],
        &["--nix-program", "/wrong"][..],
        &["--privilege-program=/wrong"][..],
        &["--nixos-install-program=/wrong"][..],
        &["--publish-git-ssh-command=/wrong"][..],
    ] {
        let output = run(override_args);
        assert!(!output.status.success(), "{override_args:?}: {output:?}");
        let message = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            message.contains("cannot override installed controller"),
            "{message}"
        );
    }
    assert!(!root.join("selected").exists());
    assert!(!root.join("ssh.called").exists());
}

#[test]
fn remote_create_forwards_operator_spec_on_stdin_only() {
    let dir = fixture();
    let root = dir.path();
    let path = root.join("operator's spec.json");
    let spec = b" {\"fixture\":\"private payload\"}\n\n";
    fs::write(&path, spec).unwrap();
    test_support::write_executable(
        &root.join("ssh"),
        r#"#!/bin/sh
printf '%s\n' "$@" >> "$0.log"
while IFS= read -r line; do printf '%s\n' "$line"; done
echo 'controller diagnostic' >&2
exit "$STATUS"
"#,
    )
    .unwrap();
    for (args, json) in [
        (&["--json", "--spec", "-"][..], true),
        (&["--spec=operator's spec.json"][..], false),
    ] {
        let mut cmd = command(root);
        if json {
            cmd.stdin(fs::File::open(&path).unwrap());
        }
        let output = cmd
            .env("SSH_AUTH_SOCK", "/must-not-be-inspected")
            .env("STATUS", if json { "0" } else { "17" })
            .args(["transaction", "create", "--dry"])
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.success(), json, "{output:?}");
        assert_eq!(output.stdout, spec, "{output:?}");
        if json {
            assert!(output.stderr.is_empty(), "{output:?}");
        } else {
            assert_eq!(output.stderr, b"controller diagnostic\n", "{output:?}");
        }
        let wire = fs::read_to_string(root.join("ssh.log")).unwrap();
        assert_eq!(wire.matches("'/etc/az/controller'").count(), 1);
        assert!(wire.contains("'--spec=-'"), "{wire}");
        assert!(
            !wire.contains("operator") && !wire.contains("private payload"),
            "{wire}"
        );
        assert!(wire.lines().any(|arg| arg == "-T"));
        assert!(wire.lines().any(|arg| arg == "-a"));
        assert!(!wire.lines().any(|arg| arg == "-A"));
        fs::remove_file(root.join("ssh.log")).unwrap();
    }
}

#[test]
fn remote_create_bounds_input_and_does_not_retry_missing_endpoint() {
    let dir = fixture();
    let root = dir.path();
    let path = root.join("spec.json");
    let file = fs::File::create(&path).unwrap();
    let limit = 4 * 1024 * 1024;
    // Simulate a pre-transition controller: exits without reading the pipe.
    test_support::write_executable(
        &root.join("ssh"),
        "#!/bin/sh\necho called >> \"$0.log\"\necho 'endpoint not installed' >&2\nexit 127\n",
    )
    .unwrap();
    let create = [
        "--json",
        "--projection-branch",
        "dev",
        "transaction",
        "create",
        "--spec",
    ];
    for (source, size, hint) in [
        ("spec.json", limit, "endpoint not installed"),
        ("spec.json", limit + 1, "4 MiB"),
        ("-", limit + 1, "4 MiB"),
    ] {
        file.set_len(size).unwrap();
        let output = command(root)
            .args(create)
            .arg(source)
            .stdin(fs::File::open(&path).unwrap())
            .output()
            .unwrap();
        assert!(!output.status.success());
        let doc: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(
            doc["error"]["message"].as_str().unwrap().contains(hint),
            "{output:?}"
        );
        assert!(output.stderr.is_empty(), "{output:?}");
        assert_eq!(
            fs::read_to_string(root.join("ssh.log")).unwrap(),
            "called\n"
        );
    }
}

#[test]
fn contradictory_selectors_and_public_execution_markers_cannot_select_a_journal() {
    let dir = fixture();
    let root = dir.path();
    for (flags, hint) in [
        (&["--controller", "ci", "--config", CONFIG][..], "config"),
        (&["--local", "--controller", "ci"][..], "local"),
        (&["--local", "--state-dir", "selected"][..], "local"),
    ] {
        rejected(root, &[flags, &["transaction", "list"]].concat(), &[], hint);
    }
    // The old installed command supplied both paths and this marker. A public caller cannot adopt it.
    rejected(
        root,
        &[
            "--config",
            CONFIG,
            "--state-dir=selected",
            "transaction",
            "list",
        ],
        &[("ABIRD_HOST_MANAGER_CONTROLLER_EXECUTION", "1")],
        "controller",
    );
    // Reject or ignore the marker; never turn the missing remote into a successful local read.
    for marker in [
        "ABIRD_HOST_MANAGER_CONTROLLER_EXECUTION",
        "AZ_CONTROLLER_EXECUTION",
    ] {
        rejected(
            root,
            &["--controller", "absent", "transaction", "list"],
            &[(marker, "1")],
            "controller",
        );
    }
}

#[test]
fn configured_publication_branch_is_authority_not_a_default() {
    let dir = fixture();
    let root = dir.path();
    test_support::write_executable(&root.join("nix"), r#"#!/bin/sh
printf '%s\n' '{"hosts":{"ci":{"target":"192.0.2.1"}},"config":{"controller":"ci","transferBroker":"ci","projectionBranch":"dev"}}'
"#).unwrap();
    test_support::write_executable(
        &root.join("ssh"),
        "#!/bin/sh\nprintf '%s\\n' \"$@\" >> \"$0.log\"\necho '{}'\n",
    )
    .unwrap();

    let output = command(root)
        .args(["--json", "transaction", "resume", "example"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let wire = fs::read_to_string(root.join("ssh.log")).unwrap();
    assert!(wire.contains("'--projection-branch=dev'"), "{wire}");
    fs::remove_file(root.join("ssh.log")).unwrap();
    rejected(
        root,
        &[
            "--projection-branch",
            "master",
            "transaction",
            "resume",
            "example",
        ],
        &[],
        "configured authority",
    );
    assert!(!root.join("ssh.log").exists());

    let installed = |args: &[&str]| {
        command(root)
            .arg("_controller")
            .arg(root)
            .arg(root.join(CONFIG))
            .arg(root.join("selected"))
            .args(["dev", "--json"])
            .args(args)
            .output()
            .unwrap()
    };
    let output = installed(&["--projection-branch", "master", "transaction", "list"]);
    assert!(!output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("configured authority"),
        "{output:?}"
    );
    let output = installed(&["legacy", "transaction", "prepare", "example"]);
    assert!(!output.status.success(), "{output:?}");
    assert!(!root.join("selected").exists());
    let mut inventory: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join(CONFIG)).unwrap()).unwrap();
    inventory["projection_branch"] = "master".into();
    fs::write(root.join(CONFIG), inventory.to_string()).unwrap();
    for args in [
        &["transaction", "prepare", "example"][..],
        &["transaction", "resume", "example"],
        &[
            "transaction",
            "_reconcile",
            "example",
            "--expected-projection-sha256",
            &"a".repeat(64),
        ],
        &[
            "transaction",
            "_close-reconcile",
            "example",
            "--expected-projection-sha256",
            &"a".repeat(64),
        ],
    ] {
        let output = installed(args);
        assert!(!output.status.success(), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("configured authority"),
            "{output:?}"
        );
        assert!(!root.join("selected").exists());
    }
    let output = installed(&["transaction", "list"]);
    assert!(output.status.success(), "{output:?}");
    assert!(!root.join("selected").exists());
}

#[test]
fn inventory_overlay_cannot_change_publication_authority() {
    let dir = fixture();
    let root = dir.path();
    let overlay = root.join("overlay.nix");
    fs::write(&overlay, "{}").unwrap();
    test_support::write_executable(&root.join("nix"), r#"#!/bin/sh
case "$*" in
  *overlay.nix*) printf '%s\n' '{"config":{"projectionBranch":"master"}}' ;;
  *) printf '%s\n' '{"hosts":{"ci":{"target":"192.0.2.1"}},"config":{"controller":"ci","transferBroker":"ci","projectionBranch":"dev"}}' ;;
esac
"#).unwrap();
    rejected(
        root,
        &["transaction", "list"],
        &[("AZ_CONFIG_OVERRIDE", overlay.to_str().unwrap())],
        "inventory overlay cannot change the repository projection branch",
    );
}
