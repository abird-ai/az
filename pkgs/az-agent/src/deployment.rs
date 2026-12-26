use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

pub const UNCOMMITTED_CONTROLLER_REVISION: &str = "UNCOMMITTED-CONTROLLER-GENERATION";

/// In precedence order; neither input is allowed on controller deployments.
pub const OVERLAY_ENVIRONMENT: [&str; 2] = ["AZ_CONFIG_OVERRIDE", "NIXBOT_CONFIG_OVERRIDE_PATH"];

pub fn parse_nixbot_boolean(name: &str, value: &str) -> Result<bool> {
    match value {
        "1" | "true" | "TRUE" | "yes" | "YES" | "on" | "ON" => Ok(true),
        "" | "0" | "false" | "FALSE" | "no" | "NO" | "off" | "OFF" => Ok(false),
        _ => bail!("{name} has unsupported boolean value: {value}"),
    }
}

/// A move journals exit zero as a completed deployment. Never silently
/// override an operator's dry run to turn it into a real switch.
pub fn validate_move_environment(read: impl Fn(&str) -> Option<std::ffi::OsString>) -> Result<()> {
    if read("NIXBOT_NIX_CONFIG").is_some_and(|name| !name.is_empty()) {
        bail!("move deployment takes the Nix config from inventory; unset NIXBOT_NIX_CONFIG");
    }
    if read("NIXBOT_GOAL").is_some_and(|goal| !goal.is_empty() && goal != "switch") {
        bail!("move deployment requires NIXBOT_GOAL=switch");
    }
    for name in ["NIXBOT_DRY", "NIXBOT_NO_VERIFY"] {
        if let Some(value) = read(name)
            && parse_nixbot_boolean(name, value.to_str().context("invalid Nixbot boolean")?)?
        {
            bail!("move deployment requires a verified switch; unset {name}");
        }
    }
    Ok(())
}

pub fn validate_controller_deploy_environment() -> Result<()> {
    validate_move_environment(|name| std::env::var_os(name))?;
    reject_nixbot_deploy_overlay()
}

pub fn reject_nixbot_deploy_overlay() -> Result<()> {
    for name in OVERLAY_ENVIRONMENT {
        if std::env::var_os(name).is_some_and(|value| !value.is_empty()) {
            bail!("controller deployment forbids {name}");
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivationMode {
    Switch,
    Test,
    Boot,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DeploymentDefinition {
    pub system: PathBuf,
    pub mode: ActivationMode,
}

#[derive(Debug, Serialize)]
pub struct DeploymentResult {
    pub system: PathBuf,
    pub program: PathBuf,
    pub mode: ActivationMode,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NixbotDeployPolicy {
    pub program: PathBuf,
    pub runuser_program: PathBuf,
    pub env_program: PathBuf,
    pub user: String,
    pub home: PathBuf,
    pub repository_url: String,
    pub repository_path: PathBuf,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repository_ssh_key_paths: Vec<PathBuf>,
    pub revision: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NixbotDeployRequest {
    pub host: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    #[serde(default)]
    pub nix_config: Option<String>,
    #[serde(default)]
    pub exclude_hosts: Vec<String>,
    /// Additional required hosts. The primary host is always required.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_hosts: Vec<String>,
}

impl NixbotDeployRequest {
    /// The caller supplies the revision and route/overlay policy. All move
    /// entry points use the same bounded selection and serial execution.
    pub fn deploy_arguments(&self) -> Result<Vec<String>> {
        validate_nixbot_deploy_request(self)?;
        let hosts = self.host_selectors();
        let mut arguments = match hosts.as_slice() {
            [host] => vec!["--host".to_owned(), host.clone()],
            _ => vec!["--hosts".to_owned(), hosts.join(",")],
        };
        if let Some(nix_config) = &self.nix_config {
            arguments.extend(["--nix-config".to_owned(), nix_config.clone()]);
        }
        // Exclusions follow the positive selectors. A dependency alone must
        // never stand in for a skipped move endpoint.
        let required = &hosts[..hosts.len() - self.exclude_hosts.len()];
        arguments.extend(["--require-hosts".to_owned(), required.join(",")]);
        arguments.extend(
            [
                "--build-plan-jobs",
                "1",
                "--build-jobs",
                "1",
                "--deploy-jobs",
                "1",
                "--verify-jobs",
                "1",
                "--no-rollback",
            ]
            .into_iter()
            .map(str::to_owned),
        );
        Ok(arguments)
    }

    pub fn host_selectors(&self) -> Vec<String> {
        let mut selected = vec![self.host.clone()];
        selected.extend(
            self.required_hosts
                .iter()
                .filter(|host| *host != &self.host)
                .cloned(),
        );
        selected.extend(self.exclude_hosts.iter().map(|host| format!("-{host}")));
        selected
    }
}

pub fn validate_deployment(deployment: &DeploymentDefinition) -> Result<()> {
    if !deployment.system.is_absolute()
        || !deployment.system.starts_with("/nix/store")
        || deployment.system == Path::new("/nix/store")
    {
        bail!("deployment system must be a concrete absolute /nix/store path");
    }
    Ok(())
}

pub fn validate_nixbot_deploy_policy(policy: &NixbotDeployPolicy) -> Result<()> {
    for (label, path) in [
        ("Nixbot", &policy.program),
        ("runuser", &policy.runuser_program),
        ("env", &policy.env_program),
        ("home", &policy.home),
        ("repository", &policy.repository_path),
    ] {
        if !path.is_absolute() {
            bail!("{label} path must be absolute");
        }
    }
    if !is_safe_name(&policy.user) {
        bail!("Nixbot deployment user is invalid");
    }
    if policy.repository_url.trim().is_empty() || policy.repository_url.contains(['\0', '\r', '\n'])
    {
        bail!("Nixbot repository URL is invalid");
    }
    for path in &policy.repository_ssh_key_paths {
        if !path.is_absolute() || path.as_os_str().as_encoded_bytes().contains(&b':') {
            bail!("Nixbot repository SSH identity path must be absolute and cannot contain ':'");
        }
    }
    if !is_commit_revision(&policy.revision) && policy.revision != UNCOMMITTED_CONTROLLER_REVISION {
        bail!("Nixbot deployment revision must be a commit ID or the fail-closed sentinel");
    }
    Ok(())
}

/// An uncommitted generation can expose a manifest, but cannot run moves.
pub fn validate_nixbot_controller(policy: &NixbotDeployPolicy) -> Result<()> {
    validate_nixbot_deploy_policy(policy)?;
    if policy.revision == UNCOMMITTED_CONTROLLER_REVISION {
        bail!(
            "controller generation is uncommitted; deploy a committed controller generation first"
        );
    }
    Ok(())
}

pub fn validate_nixbot_deploy_request(request: &NixbotDeployRequest) -> Result<()> {
    validate_nixbot_deploy_record(request)?;
    // Even a single host becomes --hosts when there are exclusions.
    if request.host == "all"
        || request
            .required_hosts
            .iter()
            .chain(&request.exclude_hosts)
            .any(|host| host == "all")
    {
        bail!("Nixbot deployment requires concrete hosts, not the fleet selector 'all'");
    }
    if let Some(config) = &request.nix_config {
        if !is_nixbot_host_name(config) {
            bail!("Nixbot deployment Nix config is invalid");
        }
        if request
            .required_hosts
            .iter()
            .any(|host| host != &request.host)
        {
            bail!("--nix-config requires one positive, exact host selector");
        }
    }
    Ok(())
}

/// The v1 wire grammar remains readable even when a selection is no longer runnable.
pub(crate) fn validate_nixbot_deploy_record(request: &NixbotDeployRequest) -> Result<()> {
    if !is_nixbot_host_name(&request.host) {
        bail!("Nixbot deployment host is invalid");
    }
    if request
        .nix_config
        .as_ref()
        .is_some_and(|nix_config| !is_safe_name(nix_config))
    {
        bail!("Nixbot deployment Nix config is invalid");
    }
    if request
        .revision
        .as_deref()
        .is_some_and(|revision| !is_commit_revision(revision))
    {
        bail!("Nixbot deployment request revision must be a commit ID");
    }
    for host in &request.exclude_hosts {
        if !is_nixbot_host_name(host) || host == &request.host {
            bail!("Nixbot deployment exclusion is invalid");
        }
    }
    let mut exclusions = request.exclude_hosts.clone();
    exclusions.sort();
    exclusions.dedup();
    if exclusions.len() != request.exclude_hosts.len() {
        bail!("Nixbot deployment exclusions cannot contain duplicates");
    }
    for host in &request.required_hosts {
        if !is_nixbot_host_name(host) || request.exclude_hosts.contains(host) {
            bail!("Nixbot required deployment host is invalid or excluded");
        }
    }
    let mut required = request.required_hosts.clone();
    required.sort();
    required.dedup();
    if required.len() != request.required_hosts.len() {
        bail!("Nixbot required deployment hosts cannot contain duplicates");
    }
    Ok(())
}

pub fn activate(deployment: &DeploymentDefinition) -> Result<DeploymentResult> {
    validate_deployment(deployment)?;
    let program = deployment.system.join("bin/switch-to-configuration");
    let mode = match deployment.mode {
        ActivationMode::Switch => "switch",
        ActivationMode::Test => "test",
        ActivationMode::Boot => "boot",
    };
    let output = Command::new(&program)
        .arg(mode)
        .output()
        .with_context(|| format!("activate NixOS system {}", deployment.system.display()))?;
    let result = DeploymentResult {
        system: deployment.system.clone(),
        program,
        mode: deployment.mode,
        exit_code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    };
    if !output.status.success() {
        bail!(
            "NixOS activation failed with {:?}: {}",
            result.exit_code,
            result.stderr.trim()
        );
    }
    Ok(result)
}

fn is_safe_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 253
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        && value
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && value
            .as_bytes()
            .last()
            .is_some_and(u8::is_ascii_alphanumeric)
}

/// Nixbot inventory keys are logical host identifiers, not DNS names or SSH
/// targets. Keep this grammar aligned with Nixbot's exact-host selector so a
/// request accepted by the agent cannot fail later at deployment selection.
pub fn is_nixbot_host_name(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        && value
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && value
            .as_bytes()
            .last()
            .is_some_and(u8::is_ascii_alphanumeric)
}

fn is_commit_revision(value: &str) -> bool {
    (7..=64).contains(&value.len()) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_store_activation() {
        assert!(
            validate_deployment(&DeploymentDefinition {
                system: PathBuf::from("/tmp/system"),
                mode: ActivationMode::Switch,
            })
            .is_err()
        );
    }

    #[test]
    fn validates_separate_nixbot_host_and_nix_config() {
        let policy = NixbotDeployPolicy {
            program: PathBuf::from("/nix/store/nixbot/bin/nixbot"),
            runuser_program: PathBuf::from("/run/current-system/sw/bin/runuser"),
            env_program: PathBuf::from("/run/current-system/sw/bin/env"),
            user: "nixbot".to_owned(),
            home: PathBuf::from("/var/lib/nixbot"),
            repository_url: "ssh://git@example.test/repo".to_owned(),
            repository_path: PathBuf::from("/var/lib/nixbot/repo"),
            repository_ssh_key_paths: vec![PathBuf::from("/var/lib/nixbot/.ssh/repo-example")],
            revision: "0123456789abcdef".to_owned(),
        };
        let request = NixbotDeployRequest {
            host: "abird-gondor-proxy".to_owned(),
            revision: None,
            nix_config: Some("abird-gondor-proxy-zulip-target".to_owned()),
            exclude_hosts: vec!["gap3-gondor".to_owned()],
            required_hosts: vec!["abird-gondor-proxy".to_owned()],
        };
        validate_nixbot_deploy_policy(&policy).unwrap();
        validate_nixbot_deploy_request(&request).unwrap();
        let mut invalid = request.clone();
        invalid.nix_config = Some("not.a-configuration".into());
        assert!(validate_nixbot_deploy_request(&invalid).is_err());
        let mut invalid = request.clone();
        invalid.required_hosts.push("another-target".into());
        assert!(validate_nixbot_deploy_request(&invalid).is_err());
        let mut invalid = request;
        invalid.revision = Some("not-a-commit".to_owned());
        assert!(validate_nixbot_deploy_request(&invalid).is_err());
    }

    #[test]
    fn nixbot_host_names_match_exact_inventory_selectors() {
        for valid in ["host", "abird-gondor-proxy", "h1"] {
            assert!(is_nixbot_host_name(valid), "{valid}");
        }
        for invalid in ["", "-host", "host-", "host.name", "host_name", "host:name"] {
            assert!(!is_nixbot_host_name(invalid), "{invalid}");
        }
    }
}
