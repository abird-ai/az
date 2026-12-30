//! Local NixOS maintenance. Never infer a move from a routine deployment.

use std::fs::{self, File};
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, ensure};
use az_agent::desired_state::DesiredResourceStateManifest;
use az_agent::resource::ResourceManifest;
use az_agent::state::{binding_present, relocate_directory};
use serde_json::Value;

use super::deploy::{
    ACTIVATION_RESULT_DIR, CURRENT_SYSTEM, HOST_AGENT_CONFIG_DIR, HOST_LOCAL_ACTIVATION_LOCK,
    SYSTEM_PROFILE, SYSTEM_SYSTEMCTL, SystemGeneration,
};
use super::run_state::open_directory_no_follow;
use super::runtime::same_file;
use super::system_identity::effective_uid;

fn lock(path: &Path) -> Result<File> {
    let file = open_directory_no_follow(path)?;
    file.try_lock()
        .with_context(|| format!("another activation holds {}", path.display()))?;
    Ok(file)
}

fn binding(system: &Path) -> Result<(PathBuf, PathBuf)> {
    let config = system.join("etc/az/agent");
    let state = fs::read_to_string(config.join("state-directory"))
        .with_context(|| format!("{} does not support agent relocation", system.display()))?;
    let desired = DesiredResourceStateManifest::load(&config.join("desired-resource-states.json"))?;
    ensure!(
        desired.resources.is_empty(),
        "drain desired operations first"
    );
    let resources = ResourceManifest::load(&config.join("resources.json"))?;
    Ok((PathBuf::from(state), resources.backup_root))
}

fn installed(system: &Path) -> bool {
    same_file(system, Path::new(CURRENT_SYSTEM))
        && same_file(
            &system.join("etc/az/agent/authority"),
            &Path::new(HOST_AGENT_CONFIG_DIR).join("authority"),
        )
        && !Path::new("/run/az/agent-ready/pending").exists()
}

fn run(command: &mut Command) -> Result<()> {
    // Keep child diagnostics separate from the CLI's one JSON result.
    let status = command
        .stdout(Stdio::from(std::io::stderr()))
        .status()
        .with_context(|| format!("run {command:?}"))?;
    ensure!(status.success(), "{command:?} failed: {status}");
    Ok(())
}

fn switch(system: &Path, tree: &File) -> Result<()> {
    let mut command = Command::new(system.join("bin/switch-to-configuration"));
    let fd = tree.as_raw_fd();
    command
        .arg("switch")
        .env_remove("NIXOS_NO_CHECK")
        .env_remove("AZ_AGENT_CURRENT_SYSTEM")
        .env("AZ_AGENT_HANDOFF_FD", fd.to_string())
        .env("NIXOS_INSTALL_BOOTLOADER", "0");
    // Only this switch inherits the directory opened before the rename.
    // SAFETY: fcntl is async-signal-safe and tree stays open through spawn.
    unsafe {
        command.pre_exec(move || {
            if libc::fcntl(fd, libc::F_SETFD, 0) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    run(&mut command)
}

pub fn agent(new_system: &Path) -> Result<Value> {
    ensure!(
        effective_uid() == 0,
        "run az agent relocate as root on the target host"
    );
    let next = new_system
        .canonicalize()
        .context("resolve the new NixOS system")?;
    SystemGeneration::parse(next.to_str().context("invalid system path")?)?;
    let host_lock = Path::new(HOST_LOCAL_ACTIVATION_LOCK);
    let create = !binding_present(host_lock)?;
    if create {
        fs::create_dir(host_lock)?;
    }
    let host = lock(host_lock)?;
    if create {
        host.set_permissions(fs::Permissions::from_mode(0o755))?;
    }
    // A detached supervisor can outlive its launcher.
    let results = Path::new(ACTIVATION_RESULT_DIR);
    let _supervisor = binding_present(results)?
        .then(|| lock(results))
        .transpose()?;
    let current = fs::canonicalize(CURRENT_SYSTEM)?;
    let profile = Path::new(SYSTEM_PROFILE);
    ensure!(
        installed(&current) && same_file(&current, profile),
        "running system and profile must match"
    );
    ensure!(
        same_file(
            Path::new("/run/az/agent-ready/current"),
            Path::new("/run/az/agent-ready/ready")
        ),
        "agent not ready"
    );
    ensure!(
        fs::read(current.join("etc/hostname"))? == fs::read(next.join("etc/hostname"))?,
        "different host"
    );
    let (from, before) = binding(&current)?;
    let (to, after) = binding(&next)?;
    ensure!(
        !binding_present(&to)?,
        "expected an absent destination: {}",
        to.display()
    );
    ensure!(
        (before == from.join("backups") && after == to.join("backups"))
            || (before == after && !before.starts_with(&from) && !after.starts_with(&to)),
        "unrelated backup root change"
    );

    let tree = open_directory_no_follow(&from)?;
    let original = PathBuf::from(format!("/proc/self/fd/{}", tree.as_raw_fd()));
    let mut watchers = vec![
        "az-agent-jobs.path",
        "az-agent-desired-resource-states.path",
    ];
    if Command::new(SYSTEM_SYSTEMCTL)
        .args(["is-active", "--quiet", "az-agent-jobs.timer"])
        .status()?
        .success()
    {
        watchers.push("az-agent-jobs.timer");
    }
    let resume = || run(Command::new(SYSTEM_SYSTEMCTL).arg("start").args(&watchers));
    let activate = || -> Result<()> {
        run(Command::new(SYSTEM_SYSTEMCTL).arg("stop").args(&watchers))?;
        for unit in [
            "az-agent-jobs.service",
            "az-agent-desired-resource-states.service",
        ] {
            let state = Command::new(SYSTEM_SYSTEMCTL)
                .args(["show", "-p", "ActiveState", "-p", "Job", "--value", unit])
                .output()?;
            ensure!(
                state.status.success() && state.stdout.trim_ascii() == b"inactive",
                "drain {unit} first"
            );
        }
        relocate_directory(&from, &to)?;
        ensure!(same_file(&to, &original), "state identity changed");
        run(
            Command::new(current.join("sw/bin/az-agent-generation-preflight"))
                .env_remove("AZ_AGENT_CURRENT_SYSTEM")
                .arg("--quiet")
                .arg(&next)
                .arg("switch"),
        )?;
        switch(&next, &tree)
    };
    if let Err(error) = activate() {
        // Never undo a partially applied system or move a successor's writes.
        if !installed(&current) || !same_file(&current, profile) {
            return Err(error).context("activation changed the system; inspect it before recovery");
        }
        if !binding_present(&from)? && same_file(&to, &original) {
            relocate_directory(&to, &from).context("could not restore the previous state path")?;
        }
        ensure!(
            same_file(&from, &original),
            "original state unavailable; watchers remain stopped"
        );
        resume()?;
        return Err(error);
    }
    ensure!(installed(&next), "new generation not active");
    resume()?;
    for unit in watchers.into_iter().chain(["az-agent-holds.service"]) {
        run(Command::new(SYSTEM_SYSTEMCTL).args(["is-active", "--quiet", unit]))?;
    }
    run(Command::new(next.join("sw/bin/nix-env"))
        .arg("-p")
        .arg(profile)
        .arg("--set")
        .arg(&next))?;
    if !next.join("etc/is-container").exists() {
        run(Command::new(next.join("bin/switch-to-configuration"))
            .arg("boot")
            .env_remove("NIXOS_NO_CHECK")
            .env_remove("AZ_AGENT_CURRENT_SYSTEM")
            .env_remove("AZ_AGENT_HANDOFF_FD")
            .env("NIXOS_INSTALL_BOOTLOADER", "1"))?;
    }
    ensure!(
        same_file(&next, profile) && !binding_present(&from)? && same_file(&to, &original),
        "state or profile changed"
    );
    let status = Command::new(next.join("sw/bin/az-agent"))
        .args(["--json", "status"])
        .stderr(Stdio::inherit())
        .output()?;
    ensure!(status.status.success(), "new agent status failed");
    let status: Value = serde_json::from_slice(&status.stdout)?;
    Ok(serde_json::json!({
        "system": next,
        "state_directory": to,
        "agent": status["result"],
    }))
}
