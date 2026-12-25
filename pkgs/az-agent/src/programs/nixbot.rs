use anyhow::Result;

use crate::cmd;
use crate::command::{CommandResult, CommandStream};
use crate::deployment::{NixbotDeployPolicy, NixbotDeployRequest, validate_nixbot_controller};

pub fn deploy(policy: &NixbotDeployPolicy, request: &NixbotDeployRequest) -> Result<CommandResult> {
    deploy_with_lines(policy, request, |_, _| {})
}

pub fn deploy_with_lines(
    policy: &NixbotDeployPolicy,
    request: &NixbotDeployRequest,
    on_line: impl FnMut(CommandStream, &str),
) -> Result<CommandResult> {
    crate::deployment::validate_controller_deploy_environment()?;
    validate_nixbot_controller(policy)?;
    let arguments = request.deploy_arguments()?;

    let mut command = cmd!(
        &policy.runuser_program,
        "-u",
        &policy.user,
        "--",
        &policy.env_program,
        format!("HOME={}", policy.home.display()),
        format!("NIXBOT_REPO_URL={}", policy.repository_url),
        format!("NIXBOT_REPO_PATH={}", policy.repository_path.display()),
        "NIXBOT_EXECUTOR_KIND=managed",
    );
    if !policy.repository_ssh_key_paths.is_empty() {
        command = command.arg(format!(
            "NIXBOT_REPO_SSH_KEY_PATHS={}",
            policy
                .repository_ssh_key_paths
                .iter()
                .map(|path| path.to_string_lossy())
                .collect::<Vec<_>>()
                .join(":")
        ));
    }
    let revision = request.revision.as_deref().unwrap_or(&policy.revision);
    command
        .arg(&policy.program)
        .args(["deploy", "--no-override", "--sha", revision])
        .args(arguments)
        .output_with_lines(on_line)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use super::*;
    use crate::test_support::write_executable;

    #[test]
    fn keeps_connection_host_and_nix_config_separate() {
        let temp = tempfile::tempdir().unwrap();
        let capture = temp.path().join("capture");
        let fake = temp.path().join("runuser");
        write_executable(
            &fake,
            format!("#!/bin/sh\nprintf '%s\\n' \"$@\" >{}\n", capture.display()),
        )
        .unwrap();
        let mut policy = NixbotDeployPolicy {
            program: PathBuf::from("/nix/store/nixbot/bin/nixbot"),
            runuser_program: fake,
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
            revision: Some("fedcba9876543210".to_owned()),
            nix_config: Some("abird-gondor-proxy-zulip-target".to_owned()),
            exclude_hosts: vec!["gap3-gondor".to_owned()],
            required_hosts: vec!["abird-gondor-proxy".to_owned()],
        };
        deploy(&policy, &request).unwrap();
        let argv = fs::read_to_string(&capture).unwrap();
        assert!(argv.contains("NIXBOT_REPO_SSH_KEY_PATHS=/var/lib/nixbot/.ssh/repo-example"));
        assert!(!argv.contains("CONTROLLER_EXECUTION="));
        assert!(argv.contains("NIXBOT_EXECUTOR_KIND=managed"));
        assert!(!argv.contains("NIXBOT_CONFIG_OVERRIDE_PATH="));
        assert!(argv.contains("deploy\n--no-override\n--sha\n"));
        assert!(argv.contains("abird-gondor-proxy,-gap3-gondor"));
        assert!(argv.contains("abird-gondor-proxy-zulip-target"));
        assert!(argv.contains("--require-hosts\nabird-gondor-proxy"));
        assert!(argv.contains("--sha\nfedcba9876543210"));
        assert!(argv.contains("--build-plan-jobs\n1\n"));
        assert!(argv.contains("--build-jobs\n1\n"));
        assert!(argv.contains("--deploy-jobs\n1\n"));
        assert!(argv.contains("--verify-jobs\n1\n"));

        policy.repository_ssh_key_paths.clear();
        deploy(&policy, &request).unwrap();
        let argv = fs::read_to_string(&capture).unwrap();
        assert!(!argv.contains("NIXBOT_REPO_SSH_KEY_PATHS="));
        assert!(!argv.contains("NIXBOT_CONFIG_OVERRIDE_PATH="));

        fs::remove_file(&capture).unwrap();
        let mut wildcard = request.clone();
        wildcard.nix_config = None;
        wildcard.host = "all".into();
        assert!(deploy(&policy, &wildcard).is_err());
        assert!(!capture.exists(), "expanded a move into a fleet selection");

        policy.revision = crate::deployment::UNCOMMITTED_CONTROLLER_REVISION.into();
        assert!(deploy(&policy, &request).is_err());
        assert!(!capture.exists(), "used an uncommitted controller");
    }
}
