#[path = "../src/fleet/deploy.rs"]
mod deploy;
#[path = "../src/test_support.rs"]
mod test_support;
#[allow(dead_code)]
#[path = "../src/fleet/transport.rs"]
mod transport;

use std::collections::VecDeque;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixListener;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use deploy::{
    ActivationAdmissionMode, ActivationCommand, ActivationExecutor, ActivationGoal,
    ActivationResult, ActivationSample, ActivationStatus, BootEnvironment, CancellationAction,
    CancellationController, DeployDecision, GenerationAdmissionPaths, GenerationSnapshot,
    LockContentionEvidence, ObserverFailure, SnapshotRequirement, SystemGeneration,
    VerificationDecision, acquire_candidate_lease_command, activation_command,
    activation_verification_command, boot_is_container_command, deploy_unit_name,
    generation_admission_command, generation_admission_script, observer_failure,
    parent_readiness_commands, pre_activation_image_pull_command,
    pre_activation_model_prefetch_command, release_candidate_lease_command, rollback_command,
    rollback_unit_name, rollback_waves, snapshot_command, verify_activation,
};
use test_support::write_executable;

fn generation(name: &str) -> SystemGeneration {
    SystemGeneration::parse(&format!("/nix/store/abc123-nixos-system-{name}")).unwrap()
}

fn assert_bash_syntax(script: &str) {
    let mut child = Command::new("bash")
        .arg("-n")
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(script.as_bytes())
        .unwrap();
    assert!(child.wait().unwrap().success());
}

fn executable(path: &Path, contents: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    write_executable(path, contents).unwrap();
}

fn admission_paths(root: &Path) -> GenerationAdmissionPaths {
    GenerationAdmissionPaths {
        current_system: root.join("current-system").display().to_string(),
        host_agent_config_dir: root.join("live-config").display().to_string(),
        system_state_dir: root.join("live-state").display().to_string(),
        host_agent_runtime_dir: root.join("live-runtime").display().to_string(),
    }
}

fn run_admission(script: &str) -> std::process::Output {
    Command::new("bash").arg("-c").arg(script).output().unwrap()
}

fn run_admission_and_switch(script: &str, switch: &Path) -> std::process::Output {
    Command::new("bash")
        .arg("-c")
        .arg(format!("{script}\n\"$TEST_TARGET_SWITCH\""))
        .env("TEST_TARGET_SWITCH", switch)
        .env("AZ_AGENT_CURRENT_SYSTEM", "/inherited/current-system")
        .env("NIXOS_NO_CHECK", "1")
        .output()
        .unwrap()
}

#[test]
fn snapshots_accept_exactly_one_generation_and_tolerate_warnings() {
    let snapshot = GenerationSnapshot::parse(
        "warning: remote host is busy\n/nix/store/abc123-nixos-system-abird-corp\n",
    )
    .unwrap();
    assert_eq!(
        snapshot.generation().unwrap().as_str(),
        "/nix/store/abc123-nixos-system-abird-corp"
    );

    assert!(GenerationSnapshot::parse("warning only").is_err());
    assert!(
        GenerationSnapshot::parse("/nix/store/abc-nixos-system-a\n/nix/store/def-nixos-system-b\n")
            .is_err()
    );
    assert!(SystemGeneration::parse("/tmp/not-a-generation").is_err());
    assert!(SystemGeneration::parse("/nix/store/a-nixos-system-b extra").is_err());

    assert_bash_syntax(&snapshot_command().args[1]);
    let drift = GenerationSnapshot::parse(
        "AZ-PROFILE-DRIFT /nix/store/xyz-nixos-system-old\n/nix/store/abc123-nixos-system-new\n",
    )
    .unwrap();
    assert!(matches!(
        drift.deploy_decision(SnapshotRequirement::Required, &generation("new"), true),
        DeployDecision::Deploy { .. }
    ));
}

#[test]
fn snapshot_policy_skips_matches_and_treats_required_and_optional_missing_differently() {
    let old = generation("old");
    let desired = generation("new");

    assert_eq!(
        GenerationSnapshot::captured(desired.clone()).deploy_decision(
            SnapshotRequirement::Required,
            &desired,
            true,
        ),
        DeployDecision::SkipUnchanged
    );
    assert_eq!(
        GenerationSnapshot::captured(old.clone()).deploy_decision(
            SnapshotRequirement::Required,
            &desired,
            true,
        ),
        DeployDecision::Deploy {
            rollback_generation: Some(old)
        }
    );
    assert_eq!(
        GenerationSnapshot::missing().deploy_decision(
            SnapshotRequirement::Optional,
            &desired,
            true,
        ),
        DeployDecision::SkipOptionalMissing
    );
    assert_eq!(
        GenerationSnapshot::missing().deploy_decision(
            SnapshotRequirement::Required,
            &desired,
            true,
        ),
        DeployDecision::RefuseRequiredMissing
    );
    assert_eq!(
        GenerationSnapshot::not_requested().deploy_decision(
            SnapshotRequirement::Required,
            &desired,
            true,
        ),
        DeployDecision::Deploy {
            rollback_generation: None
        }
    );
    assert!(matches!(
        GenerationSnapshot::captured(desired.clone()).deploy_decision(
            SnapshotRequirement::Required,
            &desired,
            false,
        ),
        DeployDecision::Deploy { .. }
    ));
}

#[test]
fn activation_goals_define_profile_and_bootloader_persistence() {
    assert!(ActivationGoal::Switch.persists_profile());
    assert!(ActivationGoal::Boot.persists_profile());
    assert!(!ActivationGoal::Test.persists_profile());
    assert!(!ActivationGoal::DryActivate.persists_profile());

    assert_eq!(
        ActivationGoal::Switch.post_promote_bootloader_goal(BootEnvironment::Physical),
        Some(ActivationGoal::Boot)
    );
    assert_eq!(
        ActivationGoal::Boot.post_promote_bootloader_goal(BootEnvironment::Physical),
        Some(ActivationGoal::Boot)
    );
    assert_eq!(
        ActivationGoal::Switch.post_promote_bootloader_goal(BootEnvironment::Container),
        None
    );
    assert_eq!(
        ActivationGoal::Test.post_promote_bootloader_goal(BootEnvironment::Physical),
        None
    );
    assert_eq!(ActivationGoal::DryActivate.as_str(), "dry-activate");
}

#[test]
fn boot_container_probe_is_a_strict_read_only_flake_evaluation() {
    let command = boot_is_container_command(
        "nix",
        &["--option".into(), "eval-cache".into(), "false".into()],
        "proxy-target",
    );
    assert_eq!(command.program, "nix");
    assert_eq!(command.args[0], "eval");
    assert!(
        command
            .args
            .windows(2)
            .any(|pair| pair == ["--json", "--no-write-lock-file"])
    );
    assert_eq!(
        command.args.last().unwrap(),
        ".#nixosConfigurations.proxy-target.config.boot.isContainer"
    );
    assert_eq!(
        BootEnvironment::parse_nix_json("true\n").unwrap(),
        BootEnvironment::Container
    );
    assert_eq!(
        BootEnvironment::parse_nix_json("false").unwrap(),
        BootEnvironment::Physical
    );
    assert!(BootEnvironment::parse_nix_json("null").is_err());
}

#[test]
fn unit_names_are_stable_sanitized_and_attempt_scoped() {
    assert_eq!(
        deploy_unit_name("/tmp/run-2026_09.05 bad", "root@gap3", 1),
        "nixbot-switch-to-configuration-2026_09.05-bad-f82ddb6430d35e3d"
    );
    assert_eq!(
        deploy_unit_name("/tmp/run-2026_09.05 bad", "root@gap3", 3),
        "nixbot-switch-to-configuration-2026_09.05-bad-f82ddb6430d35e3d-retry3"
    );
    let run = "a".repeat(32);
    let unit = rollback_unit_name(&run, "gap3");
    assert_eq!(
        deploy::deployment_identity(&unit, "gap3").unwrap(),
        (run.as_str(), true)
    );
    assert!(deploy::deployment_identity(&unit, "other").is_err());
}

#[test]
fn activation_is_a_supervised_detached_attempt_with_an_authoritative_marker() {
    let command = activation_command(ActivationCommand {
        snapshot: GenerationSnapshot::NotRequested,
        run_id: "run-42".into(),
        host: "gap3".into(),
        attempt: 2,
        generation: generation("new"),
        goal: ActivationGoal::Switch,
        boot_environment: BootEnvironment::Physical,
        restart_managed: true,
        runtime_max: Duration::from_secs(1800),
        stop_timeout: Duration::from_secs(120),
        lock_wait: Duration::from_secs(900),
        acquire_host_lock: true,
    });

    assert_eq!(command.program, "systemd-run");
    assert_eq!(
        command.unit,
        "nixbot-switch-to-configuration-42-c16fc90f3a2862ea-retry2"
    );
    for expected in [
        "--no-block",
        "--collect",
        "--no-ask-password",
        "--service-type=exec",
        "--property=RuntimeMaxSec=1800s",
        "--property=TimeoutStopSec=120s",
        "--property=KillMode=control-group",
        "--property=CollectMode=inactive-or-failed",
    ] {
        assert!(
            command.args.iter().any(|arg| arg == expected),
            "missing {expected}"
        );
    }
    // Preparation is part of the same detached, admitted attempt, never
    // a separate mutation by the caller.
    let (_, preparing) = command
        .script
        .split_once("checkpoint preparation 0")
        .unwrap();
    let (preparing, _) = preparing.split_once("checkpoint switching 1").unwrap();
    assert!(preparing.contains("systemctl reset-failed"));
    assert!(preparing.contains("loginctl list-users"));
    assert!(preparing.contains("systemctl --user show-environment"));
    assert!(preparing.contains("systemctl --user list-units --failed"));
    assert!(preparing.contains("Pre-switch checks failed"));
    assert!(command.script.contains("Result=running"));
    assert!(command.script.contains("OutcomeSource=marker"));
    assert!(command.script.contains("NIXOS_INSTALL_BOOTLOADER=0"));
    assert!(command.script.contains(
        "NIXOS_INSTALL_BOOTLOADER=0 /nix/store/abc123-nixos-system-new/bin/switch-to-configuration switch"
    ));
    assert!(!command.script.contains("env NIXOS_INSTALL_BOOTLOADER="));
    assert!(command.script.contains("switch-to-configuration switch"));
    assert!(command.script.contains("/nix/var/nix/profiles/system"));
    assert!(command.script.contains("NIXOS_INSTALL_BOOTLOADER=1"));
    assert!(command.script.contains("switch-to-configuration boot"));
    assert!(command.script.contains("podman-composectl"));
    assert!(command.script.contains("restart-managed"));
    assert!(command.script.contains("admission_mode=normal"));
    assert!(command.script.contains("az-agent-generation-preflight"));
    assert!(command.script.contains("flock -w 900"));
    assert!(command.script.contains("/dev/shm/nixbot-host-local.lock.d"));
    assert!(command.script.contains("/run/current-system/sw/bin/bash"));
    assert_eq!(
        command.environment,
        vec![("NIXOS_INSTALL_BOOTLOADER".into(), "0".into())]
    );
    let observer = command.observer_script.as_deref().unwrap();
    assert!(observer.contains("activation-results"));
    assert!(observer.contains("ExecMainStatus"));
    assert!(observer.contains("--pid=\"$main_pid\" --lines=+1 --follow=name"));
    assert!(observer.contains("while [ ! -e \"$log_file\" ]"));
    assert!(observer.contains("A log follower is observational, never activation authority"));
    assert!(observer.contains("Catch the PID-exit/log-flush race"));
    assert!(
        observer.find("--follow=name").unwrap() < observer.rfind("read_result || true").unwrap()
    );
    assert_bash_syntax(&command.script);
    assert_bash_syntax(observer);
}

#[test]
fn activation_observer_streams_log_before_the_authoritative_result_is_terminal() {
    let command = activation_command(ActivationCommand {
        snapshot: GenerationSnapshot::NotRequested,
        run_id: "live-output".into(),
        host: "gap3".into(),
        attempt: 1,
        generation: generation("new"),
        goal: ActivationGoal::Switch,
        boot_environment: BootEnvironment::Physical,
        restart_managed: false,
        runtime_max: Duration::from_secs(5),
        stop_timeout: Duration::from_secs(1),
        lock_wait: Duration::from_secs(1),
        acquire_host_lock: true,
    });
    let temporary = tempfile::tempdir().unwrap();
    let result = temporary.path().join("activation.result");
    let log = temporary.path().join("activation.log");
    fs::write(
        &result,
        "OutcomeSource=marker\nResult=running\nExecMainStatus=255\nAdmitted=1\n",
    )
    .unwrap();
    fs::write(&log, "first-line\n").unwrap();

    let fake_systemctl = temporary.path().join("systemctl");
    executable(
        &fake_systemctl,
        r#"#!/bin/sh
case "$*" in
  *--property=MainPID*) printf '%s\n' "$TEST_MAIN_PID" ;;
  *--property=Job*) printf '\n' ;;
  *--property=LoadState*) printf 'loaded\n' ;;
  *--property=ActiveState*) printf 'active\n' ;;
esac
"#,
    );

    let mut writer = Command::new("bash")
        .arg("-c")
        .arg(format!(
            "sleep 0.5; printf 'final-line\\n' >> '{}'; printf 'OutcomeSource=marker\\nResult=success\\nExecMainStatus=0\\nAdmitted=1\\nPhase=complete\\n' > '{}'",
            log.display(),
            result.display()
        ))
        .spawn()
        .unwrap();

    let tool = |name: &str| {
        String::from_utf8(
            Command::new("sh")
                .args(["-c", &format!("command -v {name}")])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()
        .trim()
        .to_owned()
    };
    let observer = command
        .observer_script
        .unwrap()
        .replace(
            &format!("/var/lib/nixbot/activation-results/{}.result", command.unit),
            &result.display().to_string(),
        )
        .replace(
            &format!("/var/lib/nixbot/activation-results/{}.log", command.unit),
            &log.display().to_string(),
        )
        .replace(
            "/run/current-system/sw/bin/systemctl",
            &fake_systemctl.display().to_string(),
        )
        .replace("/run/current-system/sw/bin/tail", &tool("tail"))
        .replace("/run/current-system/sw/bin/sleep", &tool("sleep"))
        .replace("/run/current-system/sw/bin/cat", &tool("cat"))
        .replace(
            "/etc/systemd/user/*-managed.target",
            "/nonexistent-managed/*-managed.target",
        );
    let mut observer = Command::new("bash")
        .arg("-c")
        .arg(observer)
        .env("TEST_MAIN_PID", writer.id().to_string())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stdout = observer.stdout.take().unwrap();
    let (sender, receiver) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            sender.send(line.unwrap()).unwrap();
        }
    });

    assert_eq!(
        receiver.recv_timeout(Duration::from_secs(2)).unwrap(),
        "first-line"
    );
    assert!(observer.try_wait().unwrap().is_none());
    assert!(writer.wait().unwrap().success());
    assert_eq!(
        receiver.recv_timeout(Duration::from_secs(3)).unwrap(),
        "final-line"
    );
    let status = observer.wait().unwrap();
    reader.join().unwrap();
    let mut stderr = String::new();
    observer
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    assert!(status.success(), "{stderr}");
    assert!(stderr.contains("Result=success"));
    assert!(stderr.contains("ExecMainStatus=0"));
}

#[test]
fn activation_observer_keeps_polling_when_the_log_follower_fails() {
    let command = activation_command(ActivationCommand {
        snapshot: GenerationSnapshot::NotRequested,
        run_id: "failed-log-follower".into(),
        host: "gap3".into(),
        attempt: 1,
        generation: generation("new"),
        goal: ActivationGoal::Switch,
        boot_environment: BootEnvironment::Physical,
        restart_managed: false,
        runtime_max: Duration::from_secs(5),
        stop_timeout: Duration::from_secs(1),
        lock_wait: Duration::from_secs(1),
        acquire_host_lock: true,
    });
    let temporary = tempfile::tempdir().unwrap();
    let result = temporary.path().join("activation.result");
    let log = temporary.path().join("activation.log");
    fs::write(
        &result,
        "OutcomeSource=marker\nResult=running\nExecMainStatus=255\nAdmitted=1\n",
    )
    .unwrap();
    fs::write(&log, "first-line\n").unwrap();

    let fake_systemctl = temporary.path().join("systemctl");
    executable(
        &fake_systemctl,
        r#"#!/bin/sh
case "$*" in
  *--property=MainPID*) printf '%s\n' "$TEST_MAIN_PID" ;;
  *--property=Job*) printf '\n' ;;
  *--property=LoadState*) printf 'loaded\n' ;;
  *--property=ActiveState*) printf 'active\n' ;;
esac
"#,
    );
    let fake_tail = temporary.path().join("tail");
    executable(&fake_tail, "#!/bin/sh\nexit 42\n");

    let mut writer = Command::new("bash")
        .arg("-c")
        .arg(format!(
            "sleep 0.5; printf 'final-line\\n' >> '{}'; printf 'OutcomeSource=marker\\nResult=success\\nExecMainStatus=0\\nAdmitted=1\\nPhase=complete\\n' > '{}'",
            log.display(),
            result.display()
        ))
        .spawn()
        .unwrap();
    let sleep = String::from_utf8(
        Command::new("sh")
            .args(["-c", "command -v sleep"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    let observer_script = command
        .observer_script
        .unwrap()
        .replace(
            &format!("/var/lib/nixbot/activation-results/{}.result", command.unit),
            &result.display().to_string(),
        )
        .replace(
            &format!("/var/lib/nixbot/activation-results/{}.log", command.unit),
            &log.display().to_string(),
        )
        .replace(
            "/run/current-system/sw/bin/systemctl",
            &fake_systemctl.display().to_string(),
        )
        .replace(
            "/run/current-system/sw/bin/tail",
            &fake_tail.display().to_string(),
        )
        .replace("/run/current-system/sw/bin/sleep", sleep.trim())
        .replace(
            "/etc/systemd/user/*-managed.target",
            "/nonexistent-managed/*-managed.target",
        );
    let mut observer = Command::new("bash")
        .arg("-c")
        .arg(observer_script)
        .env("TEST_MAIN_PID", writer.id().to_string())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    std::thread::sleep(Duration::from_millis(150));
    assert!(observer.try_wait().unwrap().is_none());
    assert!(writer.wait().unwrap().success());
    let output = observer.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        vec!["first-line", "final-line"]
    );
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("Result=success"));
    assert!(stderr.contains("ExecMainStatus=0"));
}

const OBSERVER_TEST_TIMEOUT: Duration = Duration::from_secs(5);

fn wait_for_observer_fixture(mut ready: impl FnMut() -> bool, what: &str) {
    let deadline = Instant::now() + OBSERVER_TEST_TIMEOUT;
    while !ready() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

struct UserJobsObserver {
    root: tempfile::TempDir,
    _manager: UnixListener,
    script: String,
}

impl UserJobsObserver {
    fn new() -> Self {
        let command = activation_command(ActivationCommand {
            snapshot: GenerationSnapshot::NotRequested,
            run_id: "user-jobs".into(),
            host: "gap3".into(),
            attempt: 1,
            generation: generation("new"),
            goal: ActivationGoal::Switch,
            boot_environment: BootEnvironment::Physical,
            restart_managed: false,
            runtime_max: Duration::from_secs(5),
            stop_timeout: Duration::from_secs(1),
            lock_wait: Duration::from_secs(1),
            acquire_host_lock: true,
        });
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        let runtime = path.join("run/1234/systemd");
        fs::create_dir_all(&runtime).unwrap();
        let manager = UnixListener::bind(runtime.join("private")).unwrap();
        fs::write(
            path.join("test-managed.target"),
            "[Unit]\nConditionUser=test\n",
        )
        .unwrap();
        fs::write(path.join("log"), "first-line\n").unwrap();
        let script = command
            .observer_script
            .unwrap()
            .replace(
                &format!("/var/lib/nixbot/activation-results/{}.result", command.unit),
                "\"$FIXTURE/result\"",
            )
            .replace(
                &format!("/var/lib/nixbot/activation-results/{}.log", command.unit),
                "\"$FIXTURE/log\"",
            )
            .replace(
                "/etc/systemd/user/*-managed.target",
                "\"$FIXTURE\"/*-managed.target",
            )
            .replace(
                "user_runtime_root=/run/user",
                "user_runtime_root=$FIXTURE/run",
            )
            .replace("/run/current-system/sw/bin/", "");
        let fixture = Self {
            root,
            _manager: manager,
            script,
        };
        fixture.marker("running", 255, 1);
        fixture.tool(
            "getent",
            r#"
[ "$*" = 'passwd test' ] || exit 1
printf 'test:x:1234:1234::/nonexistent:/bin/sh\n'
"#,
        );
        fixture.tool(
            "setpriv",
            r#"
[ "$1 $2 $3" = '--reuid=1234 --regid=1234 --init-groups' ] || exit 1
shift 3
exec "$@"
"#,
        );
        fixture.tool(
            "systemctl",
            r#"
case "$*" in
  *list-jobs*) exec "$FIXTURE/jobs" ;;
  *--property=MainPID*) printf '1\n' ;;
  *--property=LoadState*) printf 'loaded\n' ;;
  *--property=ActiveState*) printf 'active\n' ;;
esac
"#,
        );
        fixture.tool("jobs", "exit 0");
        fixture.tool(
            "tail",
            r#"
printf 'first-line\n'
for ((i=0; i<250; i++)); do
    [ ! -f "$FIXTURE/done" ] || exit 0
    sleep 0.02
done
exit 1
"#,
        );
        fixture
    }

    fn tool(&self, file: &str, body: &str) {
        executable(
            &self.root.path().join(file),
            &format!(
                "#!/bin/sh\nexec bash -c '{}' -- \"$@\"\n",
                body.replace('\'', "'\\''")
            ),
        );
    }

    fn marker(&self, result: &str, status: u8, admitted: u8) {
        let next = self.root.path().join("result.tmp");
        fs::write(&next, format!("OutcomeSource=marker\nResult={result}\nExecMainStatus={status}\nAdmitted={admitted}\nPhase=complete\n")).unwrap();
        fs::rename(next, self.root.path().join("result")).unwrap();
    }

    fn done(&self) {
        fs::write(self.root.path().join("log"), "first-line\nfinal-line\n").unwrap();
        self.marker("success", 0, 1);
        fs::write(self.root.path().join("done"), "").unwrap();
    }

    fn spawn(&self) -> ObserverRun {
        let path = self.root.path();
        let path_env = std::env::join_paths(
            std::iter::once(path.to_path_buf())
                .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
        )
        .unwrap();
        let mut child = Command::new("bash")
            .args(["-c", &self.script])
            .env("FIXTURE", path)
            .env("PATH", path_env)
            .process_group(0)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let (send, streams) = mpsc::channel();
        for (index, mut stream) in [
            Box::new(child.stdout.take().unwrap()) as Box<dyn Read + Send>,
            Box::new(child.stderr.take().unwrap()),
        ]
        .into_iter()
        .enumerate()
        {
            let send = send.clone();
            std::thread::spawn(move || {
                let mut text = String::new();
                stream.read_to_string(&mut text).unwrap();
                let _ = send.send((index, text));
            });
        }
        ObserverRun {
            child,
            streams,
            sampling: None,
        }
    }

    fn block_query(&self, tool: &str) {
        self.tool(
            tool,
            r#"
# Hold the command substitution open even after the direct command is killed.
trap '' TERM
sleep 8 &
printf '%s\n' "$!" > "$FIXTURE/blocked"
wait
"#,
        );
    }
}

struct ObserverRun {
    child: Child,
    streams: Receiver<(usize, String)>,
    sampling: Option<(libc::pid_t, libc::pid_t)>,
}

impl ObserverRun {
    fn await_blocked_query(&mut self, fixture: &UserJobsObserver) -> libc::pid_t {
        let pid_file = fixture.root.path().join("blocked");
        let mut pid = 0;
        wait_for_observer_fixture(
            || {
                pid = fs::read_to_string(&pid_file)
                    .ok()
                    .and_then(|text| text.trim().parse().ok())
                    .unwrap_or(0);
                pid > 0
            },
            "blocked query",
        );
        let group = unsafe { libc::getpgid(pid) };
        assert!(group > 0 && group != unsafe { libc::getpgrp() });
        self.sampling = Some((pid, group));
        pid
    }

    fn terminate(&self) {
        // Only the observer receives TERM; its trap must clean up the sampler.
        let id = self.child.id() as libc::pid_t;
        assert_eq!(unsafe { libc::kill(id, libc::SIGTERM) }, 0);
    }

    fn finish(&mut self) -> (ExitStatus, String, String) {
        let mut output = [String::new(), String::new()];
        for _ in 0..2 {
            let (index, text) = self
                .streams
                .recv_timeout(Duration::from_secs(2))
                .expect("observer and its descendants must close both output streams promptly");
            output[index] = text;
        }
        let mut status = None;
        wait_for_observer_fixture(
            || {
                status = self.child.try_wait().unwrap();
                status.is_some()
            },
            "observer to exit",
        );
        let [stdout, stderr] = output;
        (status.unwrap(), stdout, stderr)
    }
}

impl Drop for ObserverRun {
    fn drop(&mut self) {
        if let Some((pid, group)) = self.sampling
            && unsafe { libc::getpgid(pid) } == group
        {
            unsafe { libc::kill(-group, libc::SIGKILL) };
        }
        if self.child.try_wait().is_ok_and(|status| status.is_none()) {
            // Best-effort cleanup after a failing assertion, never signal the test group.
            unsafe { libc::kill(-(self.child.id() as libc::pid_t), libc::SIGKILL) };
            let _ = self.child.wait();
        }
    }
}

#[test]
fn activation_observer_reports_changed_pending_job_snapshots() {
    let mut fixture = UserJobsObserver::new();
    // Advance sample ticks without coupling the test to wall-clock polling.
    fixture.script = fixture.script.replace("sleep 0.5", "sleep 0.01");
    fixture.tool(
        "jobs",
        r#"
file=$FIXTURE/sample
n=0
[ ! -f "$file" ] || read -r n < "$file"
n=$((n + 1))
printf '%s\n' "$n" > "$file"
case "$n" in
    9) exit 0 ;;
    11) : > "$FIXTURE/sampled" ;;
esac
if (( n < 11 )); then
    printf '%s\n' \
        '1 foo--blue:worker.service restart running' \
        '2 mnt-data\x2dhold.mount stop waiting' \
        '3 database.service start waiting' \
        '4 unexpected/name.service reload running' \
        '5 not-reported.service verify-active waiting'
fi
"#,
    );
    let mut observer = fixture.spawn();
    wait_for_observer_fixture(|| fixture.root.path().join("sampled").exists(), "11th poll");
    fixture.done();
    let (status, stdout, stderr) = observer.finish();
    assert!(status.success(), "{stderr}");
    assert!(stderr.contains("Result=success"), "{stderr}");
    assert!(stdout.contains("final-line\n"), "{stdout}");
    for (kind, units) in [
        ("restart", "foo--blue:worker.service"),
        ("stop", r"mnt-data\x2dhold.mount"),
        ("start", "database.service"),
        ("reload", ""),
    ] {
        let line = format!("[user-jobs] user=test action={kind} count=1 units=\"{units}\"");
        assert_eq!(stdout.lines().filter(|s| *s == line).count(), 2, "{stdout}");
    }
    assert_eq!(stdout.matches("[user-jobs]").count(), 8, "{stdout}");
}

fn query_process_is_alive(pid: libc::pid_t) -> bool {
    match fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => !stat
            .rsplit_once(") ")
            .is_some_and(|(_, fields)| fields.starts_with("Z ")),
        // A reaped task can disappear before procfs open (ENOENT) or read (ESRCH).
        Err(error) if matches!(error.raw_os_error(), Some(libc::ENOENT | libc::ESRCH)) => false,
        Err(error) => panic!("read query process state: {error}"),
    }
}

#[test]
fn activation_observer_kills_in_flight_sampling_on_completion_and_term() {
    for (tool, cancelled, launching) in [
        ("getent", false, false),
        ("jobs", false, false),
        ("jobs", true, false),
        ("getent", true, true),
    ] {
        let mut fixture = UserJobsObserver::new();
        if launching {
            // Widen the launch window while leaving $! untouched.
            fixture.script = fixture.script.replace(
                "    progress_pid=$!\n",
                "    while [ ! -f \"$FIXTURE/assigned\" ]; do sleep 0.02; done\n    progress_pid=$!\n",
            );
        }
        fixture.block_query(tool);
        let mut observer = fixture.spawn();
        let pid = observer.await_blocked_query(&fixture);
        if cancelled {
            observer.terminate();
        } else {
            fixture.done();
        }
        let (status, stdout, stderr) = observer.finish();
        if cancelled {
            // Release the fake log follower, which did not receive TERM.
            fixture.done();
        }
        assert_eq!(
            status.code(),
            Some(if cancelled { 143 } else { 0 }),
            "{stderr}"
        );
        assert_eq!(stderr.contains("Result=success"), !cancelled, "{stderr}");
        assert!(!stdout.contains("[user-jobs]"), "{stdout}");
        wait_for_observer_fixture(
            || !query_process_is_alive(pid),
            "blocked descendant to exit",
        );
    }
}

#[test]
fn activation_observer_query_timeout_stops_sampling_not_activation() {
    let fixture = UserJobsObserver::new();
    fixture.block_query("jobs");
    let mut observer = fixture.spawn();
    let pid = observer.await_blocked_query(&fixture);
    wait_for_observer_fixture(
        || !query_process_is_alive(pid),
        "query timeout to kill its descendants",
    );
    assert!(observer.child.try_wait().unwrap().is_none());
    fixture.done();
    let (status, stdout, stderr) = observer.finish();
    assert!(status.success(), "{stderr}");
    assert_eq!(stdout, "first-line\nfinal-line\n");
    assert!(stderr.contains("Result=success"), "{stderr}");
}

#[test]
fn activation_observer_does_not_sample_terminal_reattachment() {
    let mut fixture = UserJobsObserver::new();
    fixture.done();
    fixture.script = fixture
        .script
        .replace("    progress_start\n", "    exit 42\n");
    let (status, stdout, stderr) = fixture.spawn().finish();
    assert!(status.success(), "{stderr}");
    assert_eq!(stdout, "first-line\nfinal-line\n");
    assert!(stderr.contains("Result=success"), "{stderr}");
}

#[test]
fn self_target_activation_reuses_the_controller_action_mutex() {
    let command = activation_command(ActivationCommand {
        snapshot: GenerationSnapshot::NotRequested,
        run_id: "run-self".into(),
        host: "pvl-l5".into(),
        attempt: 1,
        generation: generation("new"),
        goal: ActivationGoal::Switch,
        boot_environment: BootEnvironment::Physical,
        restart_managed: false,
        runtime_max: Duration::from_secs(60),
        stop_timeout: Duration::from_secs(10),
        lock_wait: Duration::from_secs(30),
        acquire_host_lock: false,
    });

    assert!(!command.script.contains("flock -w"));
    assert!(command.script.contains("Admitted=0"));
    assert!(command.script.contains("checkpoint switching 1"));
    assert!(
        command.script.find("checkpoint preparation 0").unwrap()
            < command.script.find("reset_system_failed_state()").unwrap()
    );
    assert!(
        command.script.find("checkpoint switching 1").unwrap()
            < command.script.find("checkpoint promotion 1").unwrap()
    );
    assert!(command.script.contains("switch-to-configuration switch"));
    assert_bash_syntax(&command.script);
}

#[test]
fn test_activation_does_not_persist_or_touch_the_bootloader_or_managed_services() {
    let command = activation_command(ActivationCommand {
        snapshot: GenerationSnapshot::NotRequested,
        run_id: "r".into(),
        host: "h".into(),
        attempt: 1,
        generation: generation("test"),
        goal: ActivationGoal::Test,
        boot_environment: BootEnvironment::Physical,
        restart_managed: false,
        runtime_max: Duration::from_secs(10),
        stop_timeout: Duration::from_secs(2),
        lock_wait: Duration::from_secs(3),
        acquire_host_lock: true,
    });
    assert!(command.script.contains("switch-to-configuration test"));
    assert!(!command.script.contains("nix-env"));
    assert!(!command.script.contains("NIXOS_INSTALL_BOOTLOADER=1"));
    assert!(!command.script.contains("restart-managed"));
}

#[test]
fn rollback_is_switch_activation_with_projection_admission_and_profile_persistence() {
    let command = rollback_command(
        "run-42",
        "gap3",
        generation("old"),
        BootEnvironment::Container,
        Duration::from_secs(90),
        Duration::from_secs(10),
        Duration::from_secs(30),
        true,
    );
    assert_eq!(command.program, "systemd-run");
    assert!(
        command
            .unit
            .starts_with("nixbot-rollback-to-configuration-")
    );
    assert!(command.script.contains("az-agent-generation-preflight"));
    assert!(command.script.contains("admission_mode=rollback"));
    assert!(command.script.contains(" rollback"));
    assert!(command.script.contains("switch-to-configuration switch"));
    assert!(command.script.contains(
        "NIXOS_INSTALL_BOOTLOADER=0 /nix/store/abc123-nixos-system-old/bin/switch-to-configuration switch"
    ));
    assert!(!command.script.contains("env NIXOS_INSTALL_BOOTLOADER="));
    assert!(command.script.contains("/nix/var/nix/profiles/system"));
    assert!(!command.script.contains("NIXOS_INSTALL_BOOTLOADER=1"));
    assert!(!command.script.contains("restart-managed"));
    assert_bash_syntax(&command.script);
}

#[test]
fn supervisor_fences_the_snapshot_and_only_reverses_its_own_completed_switch() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let local = |path: &str| dir.join(path).display().to_string();
    for name in ["loginctl", "systemctl"] {
        executable(&dir.join(name), "#!/bin/sh\nexit 0\n");
    }
    for name in ["old", "new"] {
        let system = dir.join(name);
        executable(
            &system.join("bin/switch-to-configuration"),
            "#!/bin/sh\necho switch >>events\nln -sfn \"$(dirname \"$(dirname \"$0\")\")\" current\n",
        );
        executable(
            &system.join("sw/bin/nix-env"),
            "#!/bin/sh\nln -sfn \"$4\" \"$2\"\n",
        );
        executable(
            &system.join("sw/bin/az-agent-generation-preflight"),
            "#!/bin/sh\nexit 0\n",
        );
        fs::write(system.join("nixos-version"), "test").unwrap();
        std::os::unix::fs::symlink(
            dir.join("old"),
            dir.join(if name == "old" { "current" } else { "profile" }),
        )
        .unwrap();
    }
    let run = |script: &str| {
        let script = script
            .replace("/run/current-system/sw/bin/", "")
            .replace("/run/current-system", &local("current"))
            .replace("/nix/var/nix/profiles/system", &local("profile"))
            .replace("/var/lib/nixbot/activation-results", &local("results"))
            .replace(deploy::HOST_LOCAL_ACTIVATION_LOCK, &local("host-lock"))
            .replace(
                "/run/nixos/switch-to-configuration.lock",
                &local("switch-lock"),
            )
            .replace("/etc/systemd/user/", &local("unused/"))
            .replace(generation("old").as_str(), &local("old"))
            .replace(generation("new").as_str(), &local("new"));
        Command::new("bash")
            .current_dir(dir)
            .env(
                "PATH",
                format!("{}:{}", dir.display(), std::env::var("PATH").unwrap()),
            )
            .arg("-c")
            .arg(script)
            .output()
            .unwrap()
    };
    let timeout = Duration::from_secs(5);
    let switch_from = |id: &str, snapshot| {
        activation_command(ActivationCommand {
            run_id: id.repeat(32),
            host: "app".into(),
            attempt: 1,
            snapshot,
            generation: generation("new"),
            goal: ActivationGoal::Switch,
            boot_environment: BootEnvironment::Container,
            restart_managed: false,
            runtime_max: timeout,
            stop_timeout: timeout,
            lock_wait: timeout,
            acquire_host_lock: false,
        })
    };
    let switch = |id: &str, expected: &str| {
        switch_from(id, GenerationSnapshot::captured(generation(expected)))
    };
    let rollback = |id: &str| {
        rollback_command(
            &id.repeat(32),
            "app",
            generation("old"),
            BootEnvironment::Container,
            timeout,
            timeout,
            timeout,
            false,
        )
    };
    let latest = dir.join("results/latest");
    let bootstrap = run(&deploy::snapshot_command_for(true).args[1]);
    assert!(bootstrap.status.success());
    assert!(String::from_utf8_lossy(&bootstrap.stdout).starts_with("AZ-ADMISSION-FENCE "));
    assert!(!dir.join("results").exists());
    assert!(!run(&switch("a", "new").script).status.success());
    assert!(!latest.exists());
    let lock = fs::File::open(dir.join("results")).unwrap();
    lock.lock().unwrap();
    assert!(!run(&switch("b", "old").script).status.success());
    drop(lock);
    let changed_profile = switch("f", "old");
    fs::remove_file(dir.join("profile")).unwrap();
    std::os::unix::fs::symlink(dir.join("new"), dir.join("profile")).unwrap();
    assert!(!run(&changed_profile.script).status.success());
    assert!(!latest.exists());
    fs::remove_file(dir.join("profile")).unwrap();
    std::os::unix::fs::symlink(dir.join("old"), dir.join("profile")).unwrap();
    // logind can retain a manager after the service account was removed.
    executable(
        &dir.join("loginctl"),
        "#!/bin/sh\necho '2501 retired-app no closing'\n",
    );
    let orphan = switch("3", "old");
    assert!(!run(&orphan.script).status.success());
    let log = dir.join(format!("results/{}.log", orphan.unit));
    assert!(
        fs::read_to_string(log)
            .unwrap()
            .contains("[pre-switch] user=retired-app primary-group=unresolved")
    );
    assert!(!dir.join("events").exists());
    // The dispatcher accepts the snapshot but changes its answer during
    // preparation. No switch or reversal is permitted; fresh admission is.
    executable(&dir.join("loginctl"), "#!/bin/sh\ntouch prepared\n");
    executable(
        &dir.join("old/sw/bin/az-agent-generation-preflight"),
        "#!/bin/sh\ntest ! -e prepared\n",
    );
    assert!(!run(&switch("2", "old").script).status.success());
    assert!(
        fs::read_to_string(&latest)
            .unwrap()
            .contains("Phase=preparation")
    );
    assert!(!dir.join("events").exists());
    executable(
        &dir.join("old/sw/bin/az-agent-generation-preflight"),
        "#!/bin/sh\nexit 0\n",
    );
    let out = run(&switch("c", "old").script);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let record = fs::read_to_string(&latest).unwrap();
    assert!(record.contains("Phase=complete") && record.contains("Promotion=profile-only"));
    assert!(!run(&switch("c", "new").script).status.success());
    assert_eq!(fs::read_to_string(&latest).unwrap(), record);
    assert!(run(&snapshot_command().args[1]).status.success());
    fs::write(&latest, record.replace("Phase=complete", "Phase=switching")).unwrap();
    assert!(!run(&snapshot_command().args[1]).status.success());
    assert!(!run(&switch("d", "new").script).status.success());
    fs::write(&latest, &record).unwrap();
    assert!(!run(&rollback("d").script).status.success());
    assert_eq!(fs::read_to_string(&latest).unwrap(), record);
    let verify = activation_verification_command(
        &switch("c", "old").unit,
        &generation("new"),
        ActivationGoal::Switch,
    );
    assert!(run(&verify.script).status.success());
    fs::remove_file(dir.join("profile")).unwrap();
    std::os::unix::fs::symlink(dir.join("old"), dir.join("profile")).unwrap();
    assert!(!run(&verify.script).status.success());
    fs::remove_file(dir.join("profile")).unwrap();
    std::os::unix::fs::symlink(dir.join("new"), dir.join("profile")).unwrap();
    for invalid in [
        format!("{record}Admitted=0\n"),
        format!("{record}Admitted=0"),
        record.replace("Result=success", "Result=suc\0cess"),
        record.replace("Result=success", "Result=success="),
        record.replace("SchemaVersion=2", "SchemaVersion=3"),
        record.replace("Result=success", "Result=exit-code"),
    ] {
        fs::write(&latest, invalid).unwrap();
        assert!(!run(&verify.script).status.success());
        assert!(!run(&snapshot_command().args[1]).status.success());
    }
    fs::write(&latest, &record).unwrap();
    let out = run(&rollback("c").script);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        fs::canonicalize(dir.join("profile")).unwrap(),
        dir.join("old")
    );
    assert_eq!(
        fs::read_to_string(dir.join("events")).unwrap(),
        "switch\nswitch\n"
    );

    executable(
        &dir.join("new/bin/switch-to-configuration"),
        "#!/bin/sh\nln -sfn new current\nexit 4\n",
    );
    let failed = switch("e", "old");
    assert_eq!(run(&failed.script).status.code(), Some(4));
    let receipt = fs::read_to_string(&latest).unwrap();
    assert!(receipt.contains("Phase=switching") && receipt.contains("ExecMainStatus=4"));
    assert!(run(&rollback("e").script).status.success());
    assert_eq!(
        fs::canonicalize(dir.join("current")).unwrap(),
        dir.join("old")
    );

    // A terminal agent veto is still blocked without an exact operator review.
    executable(
        &dir.join("new/bin/switch-to-configuration"),
        "#!/bin/sh\necho \"Pre-switch check 'az-agent-generation' failed\" >&2\necho 'Pre-switch checks failed' >&2\nexit 1\n",
    );
    let veto = switch("4", "old");
    assert_eq!(run(&veto.script).status.code(), Some(1));
    let original = fs::read_to_string(&latest).unwrap();
    let review = deploy::acknowledge_rejection_command(
        &veto.unit,
        &generation("new"),
        &generation("old"),
        timeout,
    )
    .unwrap();
    let review = review.args.last().unwrap();
    assert_bash_syntax(review);
    assert!(!run(&snapshot_command().args[1]).status.success());
    assert!(!run(review).status.success()); // unknown writer
    for body in [
        "echo inactive; exit 1",
        "if [ \"$3\" = ActiveState ]; then echo inactive; else echo queued; fi",
    ] {
        executable(&dir.join("systemctl"), &format!("#!/bin/sh\n{body}\n"));
        let observation = run(&deploy::observation_command().args[1]);
        assert!(observation.status.success());
        assert!(String::from_utf8_lossy(&observation.stdout).contains("ActiveState=unknown"));
        assert!(!run(review).status.success());
    }
    executable(
        &dir.join("systemctl"),
        "#!/bin/sh\nif [ \"$3\" = ActiveState ]; then echo inactive; fi\n",
    );
    let log = dir.join(format!("results/{}.log", veto.unit));
    let log_content = fs::read(&log).unwrap();
    fs::write(&log, b"some other switch failure\n").unwrap();
    assert!(!run(review).status.success());
    fs::write(&log, log_content).unwrap();
    let lock = fs::File::open(dir.join("results")).unwrap();
    lock.lock().unwrap();
    assert!(!run(review).status.success());
    drop(lock);
    assert!(
        !run(&review.replace(&veto.unit, &switch("5", "old").unit))
            .status
            .success()
    );
    let result = run(review);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(run(review).status.success());
    assert_eq!(fs::read_to_string(&latest).unwrap(), original);
    assert!(run(&snapshot_command().args[1]).status.success());
    let marker = dir.join(format!("results/{}.result.reviewed-rejection", veto.unit));
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&marker, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(!run(&snapshot_command().args[1]).status.success());
    fs::set_permissions(&marker, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(&latest, original.replace(&local("new"), &local("other"))).unwrap();
    assert!(!run(&snapshot_command().args[1]).status.success());
    fs::write(&latest, &original).unwrap();
    assert_eq!(
        fs::read_to_string(dir.join("events")).unwrap(),
        "switch\nswitch\nswitch\n"
    );

    // Both physical boot calls preserve current. Only the second may install
    // the loader, and it must see the promoted profile.
    executable(
        &dir.join("new/bin/switch-to-configuration"),
        r#"#!/bin/sh
set -eu
test "$1" = boot
test current -ef old
case "$NIXOS_INSTALL_BOOTLOADER" in
    0) test profile -ef old ;;
    1) test profile -ef new ;;
    *) exit 1 ;;
esac
echo "$NIXOS_INSTALL_BOOTLOADER" >>boots
"#,
    );
    let boot = activation_command(ActivationCommand {
        run_id: "6".repeat(32),
        host: "app".into(),
        attempt: 1,
        snapshot: GenerationSnapshot::captured(generation("old")),
        generation: generation("new"),
        goal: ActivationGoal::Boot,
        boot_environment: BootEnvironment::Physical,
        restart_managed: false,
        runtime_max: timeout,
        stop_timeout: timeout,
        lock_wait: timeout,
        acquire_host_lock: false,
    });
    assert!(!boot.script.contains("reset-failed"));
    assert!(!boot.script.contains("loginctl list-users"));
    let result = run(&boot.script);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(fs::read_to_string(dir.join("boots")).unwrap(), "0\n1\n");
    assert_eq!(
        fs::canonicalize(dir.join("current")).unwrap(),
        dir.join("old")
    );
    assert_eq!(
        fs::canonicalize(dir.join("profile")).unwrap(),
        dir.join("new")
    );
    assert!(!run(&rollback("6").script).status.success());
    fs::remove_file(dir.join("profile")).unwrap();
    std::os::unix::fs::symlink(dir.join("old"), dir.join("profile")).unwrap();

    executable(
        &dir.join("new/bin/switch-to-configuration"),
        "#!/bin/sh\nln -sfn new current\nexit 2\n",
    );
    assert_eq!(run(&switch("1", "old").script).status.code(), Some(2));
    assert!(!run(&rollback("1").script).status.success());

    // Failed switch, drifted profile, then incomplete history. Admission is
    // tied to the snapshot, not a recognized previous exit code.
    let prior = fs::canonicalize(&latest).unwrap();
    let capture = || {
        let out = run(&deploy::snapshot_command_for(true).args[1]);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let output = String::from_utf8(out.stdout)
            .unwrap()
            .replace(&local("old"), generation("old").as_str())
            .replace(&local("new"), generation("new").as_str());
        assert!(GenerationSnapshot::parse(&output).is_err());
        GenerationSnapshot::parse_for_deploy(&output, true).unwrap()
    };
    let stale = capture();
    fs::write(&prior, "interrupted\n").unwrap();
    assert!(!run(&switch_from("7", stale).script).status.success());
    assert!(!run(&snapshot_command().args[1]).status.success());
    let forced = capture();
    for (id, body) in [
        (
            "8",
            "if [ \"$1\" = list-jobs ]; then echo '21 old.service start waiting'; fi",
        ),
        (
            "9",
            "if [ \"$1\" = list-units ]; then echo 'other.service loaded active running'; fi",
        ),
        ("0", "exit 1"),
    ] {
        executable(&dir.join("systemctl"), &format!("#!/bin/sh\n{body}\n"));
        assert!(
            !run(&switch_from(id, forced.clone()).script)
                .status
                .success()
        );
        assert_eq!(fs::canonicalize(&latest).unwrap(), prior);
    }
    executable(&dir.join("systemctl"), "#!/bin/sh\nexit 0\n");
    let lock = fs::File::create(dir.join("switch-lock")).unwrap();
    lock.lock().unwrap();
    assert!(
        !run(&deploy::snapshot_command_for(true).args[1])
            .status
            .success()
    );
    drop(lock);
    let dispatcher = dir.join("new/sw/bin/az-agent-generation-preflight");
    executable(&dispatcher, "#!/bin/sh\nexit 42\n");
    assert_eq!(
        run(&switch_from("A", forced.clone()).script).status.code(),
        Some(42)
    );
    assert_eq!(fs::canonicalize(&latest).unwrap(), prior);
    executable(&dispatcher, "#!/bin/sh\nexit 0\n");
    executable(
        &dir.join("new/bin/switch-to-configuration"),
        "#!/bin/sh\ntest \"$1\" = switch\n",
    );
    let recovered = run(&switch_from("5", forced).script);
    assert!(
        recovered.status.success(),
        "{}",
        String::from_utf8_lossy(&recovered.stderr)
    );
    assert_eq!(fs::read_to_string(&prior).unwrap(), "interrupted\n");
    let record = fs::read_to_string(&latest).unwrap();
    assert!(record.contains("ForcedAdmission=1") && record.contains("Phase=complete"));
    assert!(run(&snapshot_command().args[1]).status.success());
    assert_eq!(
        fs::canonicalize(dir.join("profile")).unwrap(),
        dir.join("new")
    );
}

#[test]
fn profile_recovery_requires_current_locked_evidence_and_never_replays_switch() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path();
    let unit = deploy_unit_name(&"a".repeat(32), "app", 1);
    let desired = generation("new");
    let previous = generation("old");
    let promote = deploy::resume_promotion_command(
        &unit,
        &desired,
        &previous,
        &previous,
        Duration::from_secs(2),
    )
    .unwrap();
    let script = promote.args.last().unwrap();
    assert_bash_syntax(script);
    assert!(promote.program.ends_with("/bash"));
    assert!(!script.contains("/bin/switch-to-configuration"));
    let local = |name: &str| path.join(name).display().to_string();
    let script = script
        .replace("/var/lib/nixbot/activation-results", path.to_str().unwrap())
        .replace(deploy::HOST_LOCAL_ACTIVATION_LOCK, &local("host-lock"))
        .replace("/run/current-system/sw/bin/install", "install")
        .replace("/run/current-system/sw/bin/systemctl", &local("systemctl"))
        .replace("/run/current-system/sw/bin/readlink", "readlink")
        .replace("/run/current-system/sw/bin/mv", "mv")
        .replace("/run/current-system/sw/bin/flock", "flock")
        .replace("/run/current-system", &local("current"))
        .replace("/nix/var/nix/profiles/system", &local("profile"))
        .replace(desired.as_str(), &local("new"))
        .replace(previous.as_str(), &local("old"));
    fs::create_dir(path.join("old")).unwrap();
    executable(
        &path.join("new/sw/bin/nix-env"),
        "#!/bin/sh\necho promoted >>events\nln -sfn \"$4\" \"$2\"\n",
    );
    executable(
        &path.join("new/sw/bin/az-agent-generation-preflight"),
        "#!/bin/sh\nexit 0\n",
    );
    std::os::unix::fs::symlink(path.join("old"), path.join("profile")).unwrap();
    std::os::unix::fs::symlink(path.join("new"), path.join("current")).unwrap();
    let record = path.join(format!("{unit}.result"));
    std::os::unix::fs::symlink(record.file_name().unwrap(), path.join("latest")).unwrap();
    let receipt = format!(
        "OutcomeSource=marker\nSchemaVersion=2\nDeploymentUnit={unit}\nGoal=switch\nPhase=promotion\nPromotion=profile-only\nRequestedSystemPath={}\nPreviousSystemPath={1}\nPreviousProfilePath={1}\nAdmitted=1\nResult=running\nExecMainStatus=255\n",
        local("new"),
        local("old")
    );
    let systemctl = path.join("systemctl");
    let idle = "#!/bin/sh\nif [ \"$3\" = ActiveState ]; then echo inactive; fi\n";
    executable(&systemctl, idle);
    for invalid in [
        receipt.replace("Phase=promotion", "Phase=switching"),
        receipt.replace("Result=running", "Result=success"),
        receipt.replace("PreviousSystemPath=", "PreviousSystemPath=/drift"),
        format!("{receipt}Admitted=0\n"),
    ] {
        fs::write(&record, invalid).unwrap();
        assert!(!run_admission(&script).status.success());
        assert!(!path.join("events").exists());
    }
    fs::write(&record, &receipt).unwrap();
    assert!(path.join("host-lock").is_dir());
    for body in [
        "echo inactive; exit 1",
        "if [ \"$3\" = ActiveState ]; then echo inactive; else exit 1; fi",
        "if [ \"$3\" = ActiveState ]; then echo inactive; else echo queued; fi",
    ] {
        executable(&systemctl, &format!("#!/bin/sh\n{body}\n"));
        assert!(!run_admission(&script).status.success(), "{body}");
        assert!(!path.join("events").exists());
        assert_eq!(fs::read_to_string(&record).unwrap(), receipt);
    }
    executable(&systemctl, idle);
    let result = run_admission(&script);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(
        fs::read_to_string(&record)
            .unwrap()
            .contains("Phase=complete")
    );
    assert!(!run_admission(&script).status.success());
    assert_eq!(
        fs::read_to_string(path.join("events")).unwrap(),
        "promoted\n"
    );
}

#[test]
fn transition_observation_and_exact_admission_never_execute_candidate_code() {
    let observation = deploy::observation_command();
    assert_bash_syntax(&observation.args[1]);
    let temporary = tempfile::tempdir().unwrap();
    let paths = admission_paths(temporary.path());
    let current = Path::new(&paths.current_system);
    let target = temporary.path().join("candidate");
    let switched = temporary.path().join("switched");
    let switch = target.join("bin/switch-to-configuration");
    executable(
        &switch,
        &format!("#!/bin/sh\ntouch {}\n", switched.display()),
    );
    executable(
        &current.join("sw/bin/az-agent-generation-preflight"),
        "#!/bin/sh\nexit 0\n",
    );
    let binding = "etc/az/agent/authority";
    for root in [current, &target] {
        fs::create_dir_all(root.join("etc/az/agent")).unwrap();
        fs::write(root.join(binding), "a".repeat(64)).unwrap();
    }
    for mode in [
        ActivationAdmissionMode::Normal,
        ActivationAdmissionMode::Rollback,
    ] {
        let check = generation_admission_script(
            target.to_str().unwrap(),
            ActivationGoal::Switch,
            mode,
            &paths,
        );
        assert!(run_admission(&check).status.success());
        fs::write(target.join(binding), "b".repeat(64)).unwrap();
        let veto = run_admission_and_switch(&check, &switch);
        assert!(!veto.status.success());
        assert!(String::from_utf8_lossy(&veto.stderr).contains("authority binding changed"));
        assert!(!switched.exists());
        fs::write(target.join(binding), "a".repeat(64)).unwrap();
        // No cheap metadata, and neither generation advertises a digest.
        let controller = current.join("etc/az/controller");
        fs::write(&controller, "legacy").unwrap();
        assert!(!run_admission_and_switch(&check, &switch).status.success());
        assert!(!switched.exists());
        fs::remove_file(controller).unwrap();
    }
}

#[test]
fn generation_dispatcher_owns_normal_and_rollback_admission() {
    for mode in [
        ActivationAdmissionMode::Normal,
        ActivationAdmissionMode::Rollback,
    ] {
        for status in [0, 23, 255] {
            let temporary = tempfile::tempdir().unwrap();
            let paths = admission_paths(temporary.path());
            let current = PathBuf::from(&paths.current_system);
            let target = temporary.path().join("target-system");
            let calls = temporary.path().join("calls");
            fs::create_dir_all(&current).unwrap();
            executable(
                &current.join("sw/bin/abird-host-agent-generation-preflight"),
                "#!/bin/sh\nexit 43\n",
            );
            executable(
                &current.join("sw/bin/az-agent-generation-preflight"),
                &format!(
                    "#!/bin/sh\nprintf '{{\"ok\":true}}\\n'\nprintf '%s|%s\\n' \"${{AZ_AGENT_GENERATION_PREFLIGHT_OUTPUT-<unset>}}\" \"$*\" > {}\nexit {status}\n",
                    calls.display()
                ),
            );
            let script = generation_admission_script(
                &target.display().to_string(),
                ActivationGoal::Switch,
                mode,
                &paths,
            );
            let output = run_admission(&script);
            assert_eq!(output.status.code(), Some(status));
            assert_eq!(
                fs::read_to_string(&calls).unwrap(),
                format!(
                    "quiet|{} switch {}\n",
                    target.display(),
                    match mode {
                        ActivationAdmissionMode::Normal => "normal",
                        ActivationAdmissionMode::Rollback => "rollback",
                    }
                )
            );
            if status == 0 {
                assert!(output.stdout.is_empty());
                assert!(String::from_utf8_lossy(&output.stderr).contains(&format!(
                    "[generation-admission] mode={} admitted {}",
                    match mode {
                        ActivationAdmissionMode::Normal => "normal",
                        ActivationAdmissionMode::Rollback => "rollback",
                    },
                    target.display()
                )));
                assert!(!String::from_utf8_lossy(&output.stderr).contains("{\"ok\":true}"));
                assert!(
                    !String::from_utf8_lossy(&output.stderr).contains("rejected-before-switch")
                );
            } else {
                assert!(output.stdout.is_empty());
                assert!(String::from_utf8_lossy(&output.stderr).contains("{\"ok\":true}"));
                assert!(
                    String::from_utf8_lossy(&output.stderr)
                        .contains("[generation-admission] rejected-before-switch")
                );
            }
        }
    }
}

#[test]
fn switch_never_inherits_a_current_system_override() {
    let temporary = tempfile::tempdir().unwrap();
    let paths = admission_paths(temporary.path());
    let current = PathBuf::from(&paths.current_system);
    let target = temporary.path().join("target-system");
    let observed = temporary.path().join("observed-current-system");
    let switch = temporary.path().join("switch-to-configuration");
    executable(
        &current.join("sw/bin/az-agent-generation-preflight"),
        "#!/bin/sh\nexit 0\n",
    );
    executable(
        &switch,
        &format!(
            "#!/bin/sh\nprintf '%s|%s\\n' \"${{AZ_AGENT_CURRENT_SYSTEM-<unset>}}\" \"${{NIXOS_NO_CHECK-<unset>}}\" > {}\n",
            observed.display()
        ),
    );

    let rollback = generation_admission_script(
        &target.display().to_string(),
        ActivationGoal::Switch,
        ActivationAdmissionMode::Rollback,
        &paths,
    );
    assert!(
        run_admission_and_switch(&rollback, &switch)
            .status
            .success()
    );
    assert_eq!(fs::read_to_string(&observed).unwrap(), "<unset>|<unset>\n");

    let normal = generation_admission_script(
        &target.display().to_string(),
        ActivationGoal::Switch,
        ActivationAdmissionMode::Normal,
        &paths,
    );
    assert!(run_admission_and_switch(&normal, &switch).status.success());
    assert_eq!(fs::read_to_string(&observed).unwrap(), "<unset>|<unset>\n");
}

#[test]
fn admitted_switch_does_not_require_path_to_export_activation_environment() {
    let temporary = tempfile::tempdir().unwrap();
    let paths = admission_paths(temporary.path());
    let current = PathBuf::from(&paths.current_system);
    let target = temporary.path().join("target-system");
    let observed = temporary.path().join("activation-environment");
    let switch = temporary.path().join("switch-to-configuration");
    executable(
        &current.join("sw/bin/az-agent-generation-preflight"),
        "#!/bin/sh\nexit 0\n",
    );
    executable(
        &switch,
        &format!(
            "#!/bin/sh\nprintf '%s|%s\\n' \"${{NIXOS_INSTALL_BOOTLOADER-<unset>}}\" \"${{AZ_AGENT_CURRENT_SYSTEM-<unset>}}\" > {}\n",
            observed.display()
        ),
    );
    let bash = String::from_utf8(
        Command::new("sh")
            .args(["-c", "command -v bash"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();

    for mode in [
        ActivationAdmissionMode::Normal,
        ActivationAdmissionMode::Rollback,
    ] {
        let script = format!(
            "{}\nNIXOS_INSTALL_BOOTLOADER=0 \"$TEST_TARGET_SWITCH\" switch",
            generation_admission_script(
                &target.display().to_string(),
                ActivationGoal::Switch,
                mode,
                &paths,
            )
        );
        let output = Command::new(bash.trim())
            .arg("-c")
            .arg(script)
            .env("PATH", "/path/that/does/not/exist")
            .env("TEST_TARGET_SWITCH", &switch)
            .env("AZ_AGENT_CURRENT_SYSTEM", "/inherited/current-system")
            .output()
            .unwrap();
        assert!(output.status.success(), "mode={mode:?}: {output:?}");
        assert_eq!(fs::read_to_string(&observed).unwrap(), "0|<unset>\n");
    }
}

#[test]
fn rejected_current_dispatcher_never_runs_the_target_switch() {
    let temporary = tempfile::tempdir().unwrap();
    let paths = admission_paths(temporary.path());
    let current = PathBuf::from(&paths.current_system);
    let target = temporary.path().join("target-system");
    let switched = temporary.path().join("switched");
    let switch = temporary.path().join("switch-to-configuration");
    executable(
        &current.join("sw/bin/az-agent-generation-preflight"),
        "#!/bin/sh\nexit 23\n",
    );
    executable(
        &switch,
        &format!("#!/bin/sh\ntouch {}\n", switched.display()),
    );
    let rollback = generation_admission_script(
        &target.display().to_string(),
        ActivationGoal::Switch,
        ActivationAdmissionMode::Rollback,
        &paths,
    );
    let output = run_admission_and_switch(&rollback, &switch);
    assert_eq!(output.status.code(), Some(23));
    assert!(!switched.exists());
    assert!(String::from_utf8_lossy(&output.stderr).contains("rejected-before-switch"));
}

#[test]
fn retired_dispatcher_is_never_executed_or_treated_as_absent() {
    let temporary = tempfile::tempdir().unwrap();
    let paths = admission_paths(temporary.path());
    let current = PathBuf::from(&paths.current_system);
    let marker = temporary.path().join("ran");
    executable(
        &current.join("sw/bin/abird-host-agent-generation-preflight"),
        &format!("#!/bin/sh\ntouch {}\n", marker.display()),
    );
    for mode in [
        ActivationAdmissionMode::Normal,
        ActivationAdmissionMode::Rollback,
    ] {
        let script = generation_admission_script("/target", ActivationGoal::Switch, mode, &paths);
        let output = run_admission(&script);
        assert!(!output.status.success());
        assert!(!marker.exists());
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("current dispatcher is unavailable")
        );
    }
}

#[test]
fn rollback_admission_allows_only_truly_unmanaged_hosts_without_a_dispatcher() {
    let temporary = tempfile::tempdir().unwrap();
    let paths = admission_paths(temporary.path());
    let current = PathBuf::from(&paths.current_system);
    let target = temporary.path().join("target-system");
    fs::create_dir_all(&current).unwrap();
    let script = generation_admission_script(
        &target.display().to_string(),
        ActivationGoal::Switch,
        ActivationAdmissionMode::Rollback,
        &paths,
    );
    let unmanaged = run_admission(&script);
    assert!(unmanaged.status.success());
    assert!(
        String::from_utf8_lossy(&unmanaged.stderr).contains("no host-agent authority or state")
    );
    assert!(!String::from_utf8_lossy(&unmanaged.stderr).contains(" admitted "));

    for name in ["az/agent", "abird-host-agent"] {
        let state = Path::new(&paths.system_state_dir).join(name);
        fs::create_dir_all(&state).unwrap();
        let output = run_admission(&script);
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("host-agent evidence"));
        fs::remove_dir(state).unwrap();
    }

    fs::remove_dir(&current).unwrap();
    let missing_current = run_admission(&script);
    assert!(!missing_current.status.success());
    assert!(
        String::from_utf8_lossy(&missing_current.stderr)
            .contains("current generation is unavailable")
    );

    fs::create_dir_all(&current).unwrap();
    let evidence = target.join("sw/bin/abird-host-agent-projection-preflight");
    fs::create_dir_all(evidence.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(temporary.path().join("missing"), &evidence).unwrap();
    let retained = run_admission(&script);
    assert!(!retained.status.success());
    assert!(String::from_utf8_lossy(&retained.stderr).contains("rejected-before-switch"));
}

#[test]
fn rollback_never_uses_the_target_generation_dispatcher() {
    let temporary = tempfile::tempdir().unwrap();
    let paths = admission_paths(temporary.path());
    let current = PathBuf::from(&paths.current_system);
    let target = temporary.path().join("target-system");
    let marker = temporary.path().join("target-dispatcher-ran");
    fs::create_dir_all(&current).unwrap();
    executable(
        &target.join("sw/bin/az-agent-generation-preflight"),
        &format!("#!/bin/sh\ntouch {}\n", marker.display()),
    );
    let script = generation_admission_script(
        &target.display().to_string(),
        ActivationGoal::Switch,
        ActivationAdmissionMode::Rollback,
        &paths,
    );
    let output = run_admission(&script);
    assert!(!output.status.success());
    assert!(!marker.exists());
    assert!(String::from_utf8_lossy(&output.stderr).contains("current dispatcher is unavailable"));
}

#[test]
fn rollback_reverses_dependency_waves_but_preserves_order_within_each_wave() {
    let levels = vec![
        vec!["parent-a".to_owned(), "parent-b".to_owned()],
        vec!["child-a".to_owned(), "child-b".to_owned()],
    ];
    assert_eq!(
        rollback_waves(&levels),
        vec![levels[1].clone(), levels[0].clone()]
    );
}

fn sample(text: &str) -> ActivationSample {
    ActivationSample::parse(text).unwrap()
}

#[test]
fn transport_verification_requires_authority_target_state_and_profile_when_persistent() {
    let target = generation("new");
    let success = sample(
        "OutcomeSource=marker\nAdmitted=1\nPhase=complete\nResult=success\nExecMainStatus=0\nCurrentSystemPath=/nix/store/abc123-nixos-system-new\nSystemProfilePath=/nix/store/abc123-nixos-system-new\n",
    );
    assert_eq!(
        verify_activation(&success, &target, ActivationGoal::Switch),
        VerificationDecision::Succeeded
    );

    let wrong_profile = sample(
        "OutcomeSource=marker\nAdmitted=1\nPhase=complete\nResult=success\nExecMainStatus=0\nCurrentSystemPath=/nix/store/abc123-nixos-system-new\nSystemProfilePath=/nix/store/abc123-nixos-system-old\n",
    );
    assert!(matches!(
        verify_activation(&wrong_profile, &target, ActivationGoal::Switch),
        VerificationDecision::Failed(_)
    ));
    assert_eq!(
        verify_activation(&wrong_profile, &target, ActivationGoal::Test),
        VerificationDecision::Succeeded
    );

    let running = sample(
        "OutcomeSource=marker\nResult=running\nExecMainStatus=255\nCurrentSystemPath=/nix/store/abc123-nixos-system-new\n",
    );
    assert_eq!(
        verify_activation(&running, &target, ActivationGoal::Switch),
        VerificationDecision::Pending
    );

    let unauthoritative = sample(
        "ActiveState=inactive\nResult=success\nExecMainStatus=0\nCurrentSystemPath=/nix/store/abc123-nixos-system-new\nSystemProfilePath=/nix/store/abc123-nixos-system-new\n",
    );
    assert_eq!(
        verify_activation(&unauthoritative, &target, ActivationGoal::Switch),
        VerificationDecision::Pending
    );

    let mut booted_later = ActivationSample {
        previous_system: Some(generation("old")),
        current_system: Some(generation("old")),
        ..success
    };
    assert_eq!(
        verify_activation(&booted_later, &target, ActivationGoal::Boot),
        VerificationDecision::Succeeded
    );
    booted_later.current_system = Some(target.clone());
    assert!(matches!(
        verify_activation(&booted_later, &target, ActivationGoal::Boot),
        VerificationDecision::Failed(_)
    ));
    let probe = activation_verification_command(
        "nixbot-switch-to-configuration-run-host",
        &target,
        ActivationGoal::Switch,
    );
    assert!(probe.script.contains("/run/current-system"));
    assert!(probe.script.contains("/nix/var/nix/profiles/system"));
    assert!(probe.script.contains("/var/lib/nixbot/activation-results"));
    assert!(probe.script.contains("read_receipt"));
}

#[test]
fn settled_failed_activation_never_becomes_success_just_because_current_system_changed() {
    let failed = sample(
        "OutcomeSource=marker\nResult=exit-code\nExecMainStatus=1\nCurrentSystemPath=/nix/store/abc123-nixos-system-new\nSystemProfilePath=/nix/store/abc123-nixos-system-new\n",
    );
    assert!(matches!(
        verify_activation(&failed, &generation("new"), ActivationGoal::Switch),
        VerificationDecision::Failed(_)
    ));
}

#[test]
fn activation_samples_reject_duplicate_or_malformed_authoritative_fields() {
    assert!(ActivationSample::parse("Result=success\nResult=exit-code\n").is_err());
    assert!(ActivationSample::parse("OutcomeSource=marker\nExecMainStatus=nope\n").is_err());
    assert!(ActivationSample::parse("OutcomeSource=other\n").is_err());
    assert!(ActivationSample::parse("Admitted=maybe\n").is_err());
    assert_eq!(
        ActivationSample::parse("OutcomeSource=marker\nAdmitted=0\n")
            .unwrap()
            .admitted,
        Some(false)
    );
}

#[test]
fn activation_observer_marker_is_framed_complete_and_uses_the_last_frame() {
    let sample = ActivationSample::parse_observer_marker(
        "Admitted=0\n--- abird-activation-result begin ---\nOutcomeSource=marker\nResult=exit-code\nExecMainStatus=1\nAdmitted=1\n--- abird-activation-result end ---\n",
    )
    .unwrap();
    assert_eq!(sample.admitted, Some(true));
    assert!(ActivationSample::parse_observer_marker("Admitted=0\n").is_err());
    assert!(ActivationSample::parse_observer_marker(
        "--- abird-activation-result begin ---\nOutcomeSource=marker\nAdmitted=0\n--- abird-activation-result end ---\n"
    )
    .is_err());
}

#[test]
fn observer_reconnect_is_limited_to_transport_loss() {
    use transport::ProcessStatus::{Code, Signal};
    let classify = |status, stderr| observer_failure(status, stderr, ActivationGoal::Switch);
    assert_eq!(classify(Code(255), ""), ObserverFailure::VerifyTarget);
    assert_eq!(classify(Code(124), ""), ObserverFailure::VerifyTarget);
    assert_eq!(
        classify(Code(1), "Connection closed by host port 22"),
        ObserverFailure::VerifyTarget
    );
    assert_eq!(
        classify(Code(255), "Host key verification failed"),
        ObserverFailure::Unconfirmed
    );
    assert_eq!(
        classify(Code(1), "Pre-switch checks failed"),
        ObserverFailure::Unconfirmed
    );
    for status in [Signal(2), Code(130), Code(143)] {
        assert_eq!(
            classify(status, "Broken pipe"),
            ObserverFailure::Unconfirmed
        );
    }
}

#[test]
fn lock_contention_evidence_combines_direct_output_and_retained_journal() {
    let direct = LockContentionEvidence::inspect(
        "Could not acquire lock /run/nixos/switch-to-configuration.lock",
        "",
    );
    assert!(direct.detected());
    assert!(direct.force_report());

    let journal = LockContentionEvidence::inspect(
        "activation failed",
        "Creating lock file /run/nixos/switch-to-configuration.lock",
    );
    assert!(journal.detected());
    assert!(!journal.force_report());
    assert!(!LockContentionEvidence::inspect("activation failed", "unrelated").detected());
}

#[test]
fn forced_cancellation_stops_waits_only_to_deadline_then_kills_running_units() {
    let mut cancellation = CancellationController::new(Duration::from_secs(3));
    assert_eq!(
        cancellation.next_action(Duration::ZERO, true),
        CancellationAction::Stop
    );
    assert_eq!(
        cancellation.next_action(Duration::from_secs(1), true),
        CancellationAction::Wait(Duration::from_secs(1))
    );
    assert_eq!(
        cancellation.next_action(Duration::from_secs(3), true),
        CancellationAction::Kill
    );
    assert_eq!(
        cancellation.next_action(Duration::from_secs(4), true),
        CancellationAction::Complete
    );

    let mut settled = CancellationController::new(Duration::from_secs(10));
    assert_eq!(
        settled.next_action(Duration::ZERO, true),
        CancellationAction::Stop
    );
    assert_eq!(
        settled.next_action(Duration::from_secs(1), false),
        CancellationAction::Complete
    );
}

#[derive(Default)]
struct FakeExecutor {
    results: VecDeque<ActivationResult>,
    units: Vec<String>,
}

impl ActivationExecutor for FakeExecutor {
    fn execute(&mut self, command: &deploy::RemoteCommand) -> ActivationResult {
        self.units.push(command.unit.clone());
        self.results.pop_front().unwrap()
    }
}

#[test]
fn activation_execution_is_injectable_and_does_not_hide_status() {
    let command = activation_command(ActivationCommand {
        snapshot: GenerationSnapshot::NotRequested,
        run_id: "run-x".into(),
        host: "h".into(),
        attempt: 1,
        generation: generation("new"),
        goal: ActivationGoal::DryActivate,
        boot_environment: BootEnvironment::Container,
        restart_managed: false,
        runtime_max: Duration::from_secs(10),
        stop_timeout: Duration::from_secs(2),
        lock_wait: Duration::from_secs(3),
        acquire_host_lock: true,
    });
    let mut executor = FakeExecutor {
        results: VecDeque::from([ActivationResult {
            status: ActivationStatus::Exited(7),
            output: "failure".into(),
        }]),
        ..FakeExecutor::default()
    };
    assert_eq!(
        executor.execute(&command).status,
        ActivationStatus::Exited(7)
    );
    assert_eq!(executor.units, vec![command.unit]);
    assert_eq!(
        ActivationStatus::Signalled(15),
        ActivationStatus::Signalled(15)
    );
}

#[test]
fn parent_readiness_defaults_and_templates_are_argv_safe() {
    let commands = parent_readiness_commands(
        "machine with ' quote",
        None,
        Some("settle {resource} {timeout}"),
        Duration::from_secs(42),
    )
    .unwrap();
    assert_eq!(
        commands.reconcile.program,
        "/run/current-system/sw/bin/bash"
    );
    assert!(commands.reconcile.args[1].contains("incus-machines-reconciler"));
    assert!(commands.reconcile.args[1].contains("--machine 'machine with '\\'' quote'"));
    assert_eq!(
        commands.settle.args[1],
        "settle 'machine with '\\'' quote' 42"
    );
    assert!(
        parent_readiness_commands(
            "machine",
            Some("command {unknown}"),
            None,
            Duration::from_secs(1)
        )
        .is_ok()
    );
    assert!(
        parent_readiness_commands(
            "machine",
            Some("command {resourceArgs"),
            None,
            Duration::from_secs(1)
        )
        .is_err()
    );
}

#[test]
fn pre_activation_image_pull_uses_the_built_generation_plan() {
    let generation = generation("app");
    let command = pre_activation_image_pull_command(&generation);
    assert_eq!(command.program, "/run/current-system/sw/bin/bash");
    assert_eq!(command.args.last().unwrap(), generation.as_str());
    assert!(command.args[1].contains("share/podman-compose/image-pulls.json"));
    assert!(command.args[1].contains("podman-compose-image-pull-all"));
    assert!(command.args[1].contains("ABIRD_ACQUIRE_PROGRESS=1"));
    assert!(command.args[1].contains("[prefetch-podman-image] start"));
    assert_bash_syntax(&command.args[1]);
}

#[test]
fn pre_activation_model_prefetch_uses_the_built_generation_runner() {
    let generation = generation("app");
    let command = pre_activation_model_prefetch_command(&generation);
    assert_eq!(command.program, "/run/current-system/sw/bin/bash");
    assert_eq!(command.args.last().unwrap(), generation.as_str());
    assert!(command.args[1].contains("ai-model-prefetch-all"));
    assert!(command.args[1].contains("ABIRD_ACQUIRE_PROGRESS=1"));
    assert!(!command.args[1].contains("AI_MODEL_PREFETCH_PLAN"));
    assert!(!command.args[1].contains("caching declared AI models with"));
    assert_bash_syntax(&command.args[1]);
}

#[test]
fn candidate_lease_commands_are_run_scoped_candidate_bound_and_syntax_valid() {
    let generation = generation("app");
    let acquire = acquire_candidate_lease_command("run-42", "app.example", &generation);
    let release = release_candidate_lease_command("run-42", "app.example", &generation);
    let other_host = acquire_candidate_lease_command("run-42", "db.example", &generation);
    let other_run = acquire_candidate_lease_command("run-43", "app.example", &generation);

    for command in [&acquire, &release] {
        assert_eq!(command.program, "/run/current-system/sw/bin/bash");
        assert_eq!(command.args[3], generation.as_str());
        assert_eq!(command.args[4].len(), 64);
        assert!(
            command.args[4]
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        );
        assert!(command.args[1].contains("/run/nixbot/acquired-candidates"));
        assert!(command.args[1].contains("readlink"));
        assert_bash_syntax(&command.args[1]);
    }
    assert_eq!(acquire.args[4], release.args[4]);
    assert_ne!(acquire.args[4], other_host.args[4]);
    assert_ne!(acquire.args[4], other_run.args[4]);
    assert!(acquire.args[1].contains("nix-store"));
    assert!(release.args[1].contains("rm -f"));
}

#[test]
fn candidate_generation_admission_uses_the_current_dispatcher_without_switching() {
    let generation = generation("app");
    let command = generation_admission_command(&generation, ActivationGoal::Switch);

    assert_eq!(command.program, "/run/current-system/sw/bin/bash");
    assert_eq!(command.args, ["-s"]);
    assert!(command.script.contains(generation.as_str()));
    assert!(command.script.contains("az-agent-generation-preflight"));
    assert!(!command.script.contains("switch-to-configuration"));
    assert!(
        command
            .script
            .contains("nixbot-candidate-acquisition=deferred")
    );
    assert_bash_syntax(&command.script);
}
