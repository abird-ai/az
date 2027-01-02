// Pure deployment command and verification contracts.
//
// This module does not open SSH connections, mutate profiles, sleep, or invoke
// systemd. It validates values at those boundaries and returns the commands and
// state transitions that a runtime adapter must execute.

use std::time::Duration;

use anyhow::{Result, bail};
use sha2::{Digest, Sha256};

use super::transport::{
    ProcessStatus, output_indicates_host_key_failure, output_indicates_transport_loss,
};

pub(super) const CURRENT_SYSTEM: &str = "/run/current-system";
pub(super) const SYSTEM_PROFILE: &str = "/nix/var/nix/profiles/system";
const SYSTEM_BASH: &str = "/run/current-system/sw/bin/bash";
const SYSTEM_CAT: &str = "/run/current-system/sw/bin/cat";
const SYSTEM_ENV: &str = "/run/current-system/sw/bin/env";
const SYSTEM_FLOCK: &str = "/run/current-system/sw/bin/flock";
const SYSTEM_GETENT: &str = "/run/current-system/sw/bin/getent";
const SYSTEM_INSTALL: &str = "/run/current-system/sw/bin/install";
const SYSTEM_MV: &str = "/run/current-system/sw/bin/mv";
const SYSTEM_READLINK: &str = "/run/current-system/sw/bin/readlink";
const SYSTEM_SETPRIV: &str = "/run/current-system/sw/bin/setpriv";
const SYSTEM_SLEEP: &str = "/run/current-system/sw/bin/sleep";
pub(super) const SYSTEM_SYSTEMCTL: &str = "/run/current-system/sw/bin/systemctl";
const SYSTEM_TAIL: &str = "/run/current-system/sw/bin/tail";
const SYSTEM_TIMEOUT: &str = "/run/current-system/sw/bin/timeout";
const SYSTEM_TEE: &str = "/run/current-system/sw/bin/tee";
/// Bounds for the observational user-unit progress lines: one line per user
/// and action per interval, a bounded name sample and a bounded line count,
/// so a host with many user stacks cannot flood the deployment log.
const PROGRESS_EMIT_TICKS: usize = 6;
const PROGRESS_LINE_BUDGET: usize = 16;
const PROGRESS_UNIT_NAMES: usize = 3;
const PROGRESS_SAMPLE_INTERVAL: &str = "0.5";
const PROGRESS_SAMPLE_SECONDS: usize = 3;
pub(super) const ACTIVATION_RESULT_DIR: &str = "/var/lib/nixbot/activation-results";
const ACTIVATION_LOCK: &str = "/run/nixos/switch-to-configuration.lock";
pub(super) const HOST_LOCAL_ACTIVATION_LOCK: &str = "/dev/shm/nixbot-host-local.lock.d";
const ACTIVATION_MARKER_BEGIN: &str = "--- abird-activation-result begin ---";
const ACTIVATION_MARKER_END: &str = "--- abird-activation-result end ---";
pub(super) const HOST_AGENT_CONFIG_DIR: &str = "/etc/az/agent";
const SYSTEM_STATE_DIR: &str = "/var/lib";
const HOST_AGENT_RUNTIME_DIR: &str = "/run/az/agent";
pub const GENERATION_ADMISSION_ACQUISITION_DEFERRED_MARKER: &str =
    "nixbot-candidate-acquisition=deferred";

pub use super::transport::CommandSpec;

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize)]
pub struct SystemGeneration(String);

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum GenerationChange {
    Unchanged,
    ChangeRequired,
    ProfileDrift,
    Unavailable,
}

impl SystemGeneration {
    pub fn parse(value: &str) -> Result<Self> {
        if value.is_empty() || value.contains(char::is_whitespace) {
            bail!("NixOS generation must be one non-empty path");
        }
        let Some(name) = value.strip_prefix("/nix/store/") else {
            bail!("NixOS generation is not a store path: {value}");
        };
        if !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"+._=-".contains(&byte))
        {
            bail!("NixOS generation has an invalid store name: {value}");
        }
        let Some((store_name, system_name)) = name.split_once("-nixos-system-") else {
            bail!("store path is not a NixOS system generation: {value}");
        };
        if store_name.is_empty() || system_name.is_empty() {
            bail!("store path is not a complete NixOS system generation: {value}");
        }
        Ok(Self(value.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// A switch is unchanged only if both installed generations match.
    pub(super) fn compare(&self, current: &Self, profile: Option<&Self>) -> GenerationChange {
        match profile {
            None => GenerationChange::Unavailable,
            Some(profile) if current != profile => GenerationChange::ProfileDrift,
            Some(_) if current == self => GenerationChange::Unchanged,
            Some(_) => GenerationChange::ChangeRequired,
        }
    }
}

/// Only a direct forced-admission snapshot can authorize superseding history.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdmissionFence(String);

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GenerationSnapshot {
    NotRequested,
    Captured {
        current: SystemGeneration,
        profile: Option<SystemGeneration>,
        admission_fence: Option<AdmissionFence>,
    },
    Missing,
}

impl GenerationSnapshot {
    /// Extract exactly one NixOS system path while tolerating diagnostic lines.
    pub fn parse(output: &str) -> Result<Self> {
        Self::parse_for_deploy(output, false)
    }

    pub(super) fn parse_for_deploy(output: &str, force_admission: bool) -> Result<Self> {
        let mut current = None;
        let mut profile = None;
        let mut admission_fence = None;
        for line in output.lines() {
            if let Some(token) = line.strip_prefix("AZ-ADMISSION-FENCE ") {
                anyhow::ensure!(
                    force_admission
                        && token.len() == 64
                        && token.bytes().all(|b| b.is_ascii_hexdigit()),
                    "invalid forced admission fence"
                );
                set_once(
                    &mut admission_fence,
                    AdmissionFence(token.into()),
                    "admission fence",
                )?;
            } else if let Some(path) = line.strip_prefix("AZ-PROFILE-DRIFT") {
                set_once(&mut profile, path.trim(), "profile")?;
            } else if let Ok(generation) = SystemGeneration::parse(line) {
                set_once(&mut current, generation, "generation")?;
            }
        }
        let Some(current) = current else {
            bail!("snapshot output contains no NixOS system generation");
        };
        let profile = match profile {
            None => Some(current.clone()),
            Some("-") => None,
            Some(path) => Some(SystemGeneration::parse(path)?),
        };
        anyhow::ensure!(
            !force_admission || admission_fence.is_some(),
            "missing forced admission fence"
        );
        Ok(Self::Captured {
            current,
            profile,
            admission_fence,
        })
    }

    pub fn captured(current: SystemGeneration) -> Self {
        Self::Captured {
            profile: Some(current.clone()),
            current,
            admission_fence: None,
        }
    }

    pub fn missing() -> Self {
        Self::Missing
    }

    pub fn not_requested() -> Self {
        Self::NotRequested
    }

    pub fn generation(&self) -> Option<&SystemGeneration> {
        match self {
            Self::Captured { current, .. } => Some(current),
            Self::NotRequested | Self::Missing => None,
        }
    }

    pub fn deploy_decision(
        &self,
        requirement: SnapshotRequirement,
        desired: &SystemGeneration,
        if_changed: bool,
    ) -> DeployDecision {
        match self {
            Self::NotRequested => DeployDecision::Deploy {
                rollback_generation: None,
            },
            Self::Captured {
                current,
                profile,
                admission_fence: None,
            } if if_changed
                && desired.compare(current, profile.as_ref()) == GenerationChange::Unchanged =>
            {
                DeployDecision::SkipUnchanged
            }
            Self::Captured {
                admission_fence: Some(_),
                ..
            } => DeployDecision::Deploy {
                rollback_generation: None,
            },
            Self::Captured { current, .. } => DeployDecision::Deploy {
                rollback_generation: Some(current.clone()),
            },
            Self::Missing if requirement == SnapshotRequirement::Optional => {
                DeployDecision::SkipOptionalMissing
            }
            Self::Missing => DeployDecision::RefuseRequiredMissing,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SnapshotRequirement {
    Required,
    Optional,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DeployDecision {
    Deploy {
        rollback_generation: Option<SystemGeneration>,
    },
    SkipUnchanged,
    SkipOptionalMissing,
    RefuseRequiredMissing,
}

/// A bounded read of installed facts only. Do not run candidate programs or
/// reconcile a parent, create credentials or enter the activation lock.
pub(super) fn observation_command() -> CommandSpec {
    observation_command_for(false)
}

pub(super) fn observation_command_for(force_admission: bool) -> CommandSpec {
    let observe = r#"set -eu
emit() { printf 'AZ-OBSERVE %s\n' "$1"; }
binding() {
    if [[ -e $1 || -L $1 ]]; then
        [[ -e $2 && -f $1 && -r $1 && $(stat -Lc %s -- "$1") == 64 ]]
        emit "$(<"$1")"
    elif [[ -e $2 || -L $2 ]]; then emit legacy
    else emit -; fi
}
current=$(readlink -e /run/current-system)
emit "$current"
emit "$(readlink -e /nix/var/nix/profiles/system || echo -)"
binding "$current/etc/az/agent/authority" "$current/etc/az/agent"
binding "$current/etc/az/controller-authority" "$current/etc/az/controller"
waiter=etc/systemd/user/az-agent-holds-ready.service
if [[ -e /$waiter || -L /$waiter || -e $current/$waiter || -L $current/$waiter ]]; then emit true; else emit false; fi
if [[ ( -d $current/etc/az/agent || -e $current/sw/bin/az-agent || -e $current/sw/bin/abird-host-agent ) && ! -x $current/sw/bin/az-agent-generation-preflight ]]; then emit true; else emit false; fi
latest=/var/lib/nixbot/activation-results/latest
admission_writer=
"#;
    let attempt = r#"if [[ -e $latest || -L $latest ]]; then
    read_receipt
    unit=${receipt[DeploymentUnit]}
    for key in "${!receipt[@]}"; do
        printf 'AZ-RESULT %s=%s\n' "$key" "${receipt[$key]}"
    done
    active=$(writer_state 2>/dev/null) || active=unknown
    printf 'AZ-RESULT ActiveState=%s\n' "$active"
    [[ $(readlink "$latest") == "$unit.result" ]]
fi
"#;
    let history = if force_admission {
        FORCE_ADMISSION
    } else {
        attempt
    };
    let end = r#"[[ $(readlink -e /run/current-system) == "$current" ]]"#;
    CommandSpec::new(
        SYSTEM_BASH,
        [
            "-c".to_owned(),
            [READ_RECEIPT, observe, history, end].concat(),
        ],
    )
}

// The target reads the receipt again under writer exclusion. Parse once: a
// collection of independent grep matches could authorize contradictory fields.
const READ_RECEIPT: &str = r#"
declare -A receipt=()
# Review is a separate operator decision, never inferred from output or exit 1.
rejected_switch() {
    local dir=${latest%/*}
    [[ ! -L $dir && $(stat -c '%u:%a' -- "$dir") == "$EUID:700" &&
       -O "$dir/${receipt[DeploymentUnit]}.result" &&
       ${receipt[DeploymentUnit]} == nixbot-switch-* && ${receipt[Goal]} == switch &&
       ${receipt[Promotion]} == profile-only && ${receipt[Phase]} == switching &&
       ${receipt[Admitted]} == 1 && ${receipt[Result]} == exit-code && ${receipt[ExecMainStatus]} == 1 &&
       ${receipt[PreviousSystemPath]} == "${receipt[PreviousProfilePath]}" &&
       ${receipt[PreviousSystemPath]} != "${receipt[RequestedSystemPath]}" ]]
}
writer_state() {
    local unit=${receipt[DeploymentUnit]} active job
    active=$(/run/current-system/sw/bin/systemctl show -p ActiveState --value "$unit") || return 1
    if [[ $active == inactive || $active == failed ]]; then
        job=$(/run/current-system/sw/bin/systemctl show -p Job --value "$unit") || return 1
        [[ -z $job ]] || return 1
    fi
    printf '%s\n' "$active"
}
writer_idle() {
    local active
    active=$(writer_state) && [[ $active == inactive || $active == failed ]]
}
receipt_name() {
    local name
    name=$(readlink "$latest") || return 1
    [[ $name =~ ^nixbot-(switch|rollback)-to-configuration-[a-fA-F0-9]{32}-[a-f0-9]{16}\.result$ ]] || return 1
    printf '%s\n' "$name"
}
read_receipt() {
    local name file record line key review
    name=$(receipt_name) || return 1
    file=${latest%/*}/$name
    [[ -f $file && ! -L $file && -s $file ]] || return 1
    # Reject embedded NULs and an unterminated last field, even after a valid prefix.
    if IFS= read -r -d '' record <"$file"; then return 1; fi
    [[ $record == *$'\n' ]] || return 1
    while IFS= read -r line; do
        key=${line%%=*}
        [[ $line == *=* && $key =~ ^[a-zA-Z]+$ && ! -v receipt[$key] ]] || return 1
        receipt[$key]=${line#*=}
    done <<<"${record%$'\n'}"
    [[ ${receipt[SchemaVersion]-} == 2 && ${receipt[OutcomeSource]-} == marker &&
       ${receipt[DeploymentUnit]-}.result == "$name" && ${receipt[RequestedSystemPath]-} &&
       ${receipt[PreviousSystemPath]-} && -v receipt[PreviousProfilePath] &&
       ${receipt[Goal]-} =~ ^(switch|boot|test|dry-activate)$ &&
       ${receipt[Promotion]-} =~ ^(supervisor|profile-only)$ ]] || return 1
    case ${receipt[Phase]-}:${receipt[Admitted]-} in
        complete:1) [[ ${receipt[Result]-} == success && ${receipt[ExecMainStatus]-} == 0 ]] ;;
        preparation:0|switching:1|promotion:1|bootloader:1|managed:1)
            [[ ( ${receipt[Result]-} == running && ${receipt[ExecMainStatus]-} == 255 ) ||
               ( ${receipt[Result]-} == exit-code && ${receipt[ExecMainStatus]-} =~ ^[1-9][0-9]{0,2}$ && ${receipt[ExecMainStatus]} -le 255 ) ]] ;;
        *) return 1 ;;
    esac || return 1
    [[ ! -v receipt[RejectionReview] ]] || return 1
    review=$file.reviewed-rejection
    if [[ -e $review || -L $review ]]; then
        rejected_switch && [[ -f $review && ! -L $review && ! $review -ef $file &&
            $(stat -c '%u:%a' -- "$review") == "$EUID:600" ]] &&
            cmp -s -- "$review" "$file" || return 1
        if writer_idle; then receipt[RejectionReview]=confirmed; fi
    fi
}
"#;

// Apply the same retry fence to snapshots and new switches.
const CHECK_PRIOR_ATTEMPT: &str = r#"
if [[ -e $latest || -L $latest ]]; then
    prior_settled() {
        read_receipt || return 1
        [[ ${receipt[Phase]} == complete ]] && return 0
        [[ ${receipt[PreviousSystemPath]} == "$previous" && ${receipt[PreviousProfilePath]} == "$profile" ]] || return 1
        [[ ${receipt[Phase]} == preparation && ${receipt[DeploymentUnit]} == nixbot-switch-* ]] && return 0
        [[ ${receipt[RejectionReview]-} == confirmed ]]
    }
    prior_settled || { echo 'unsettled prior activation; inspect az fleet status before retrying' >&2; exit 1; }
fi
"#;

// Trust live exclusion, not the previous attempt's outcome. Bind even an
// incomplete checkpoint to this snapshot; a newer attempt needs a fresh decision.
const FORCE_ADMISSION: &str = r#"
set -o pipefail
check_writers() {
    local units jobs unit load active rest
    local -a patterns=('nixbot-switch-to-configuration-*.service' 'nixbot-rollback-to-configuration-*.service')
    units=$(/run/current-system/sw/bin/systemctl list-units --all --no-legend --plain --full --no-pager "${patterns[@]}") || return 1
    while read -r unit load active rest; do
        [[ -z $unit || $unit == "$admission_writer" || $active == inactive || $active == failed ]] || return 1
    done <<<"$units"
    jobs=$(/run/current-system/sw/bin/systemctl list-jobs --no-legend --plain --full --no-pager "${patterns[@]}") || return 1
    [[ -z $jobs ]] || return 1
    if [[ -e /run/nixos/switch-to-configuration.lock ]]; then
        (exec 7</run/nixos/switch-to-configuration.lock && /run/current-system/sw/bin/flock -n 7) || return 1
    fi
}
prior_attempt() {
    local name file
    if [[ ! -L $latest ]]; then
        [[ ! -e $latest ]] || return 1
        printf 'absent\n'
        return
    fi
    name=$(receipt_name) || return 1
    file=${latest%/*}/$name
    printf '%s\n' "$name"
    [[ ! -L $file ]] || return 1
    if [[ -e $file ]]; then
        [[ -f $file ]] || return 1
        /run/current-system/sw/bin/sha256sum <"$file"
    fi
}
check_writers || { echo 'forced admission: deployment writer active, queued or unknown' >&2; exit 1; }
admission_fence=$(prior_attempt | /run/current-system/sw/bin/sha256sum)
admission_fence=${admission_fence%% *}
"#;

pub fn snapshot_command() -> CommandSpec {
    snapshot_command_for(false)
}

pub(super) fn snapshot_command_for(force_admission: bool) -> CommandSpec {
    let check = if force_admission {
        FORCE_ADMISSION
    } else {
        CHECK_PRIOR_ATTEMPT
    };
    let script = format!(
        r#"set -eu
if [[ -d {ACTIVATION_RESULT_DIR} ]]; then
    exec 9<{ACTIVATION_RESULT_DIR}
    {SYSTEM_FLOCK} -s -n 9
fi
latest={ACTIVATION_RESULT_DIR}/latest
admission_writer=
admission_fence=
previous=$({SYSTEM_READLINK} -e {CURRENT_SYSTEM})
profile=$({SYSTEM_READLINK} -e {SYSTEM_PROFILE} || true)
{READ_RECEIPT}
{check}
if [[ -n ${{admission_fence-}} ]]; then printf 'AZ-ADMISSION-FENCE %s\n' "$admission_fence"; fi
[[ $profile == "$previous" ]] || printf 'AZ-PROFILE-DRIFT %s\n' "${{profile:--}}"
printf '%s\n' "$previous"
"#
    );
    CommandSpec::new(SYSTEM_BASH, ["-c".to_owned(), script])
}

const DEFAULT_PARENT_RECONCILE: &str =
    "/run/current-system/sw/bin/incus-machines-reconciler{resourceArgs}";
const DEFAULT_PARENT_SETTLE: &str =
    "/run/current-system/sw/bin/incus-machines-settlement --timeout {timeout}{resourceArgs}";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParentReadinessCommands {
    pub reconcile: CommandSpec,
    pub settle: CommandSpec,
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn render_parent_template(template: &str, resource: &str, timeout: Duration) -> Result<String> {
    if template.is_empty() {
        bail!("parent readiness template cannot be empty");
    }
    let resource = shell_quote(resource);
    let resource_args = format!(" --machine {resource}");
    let rendered = template
        .replace("{resourceArgs}", &resource_args)
        .replace("{resource}", &resource)
        .replace("{timeout}", &timeout.as_secs().to_string());
    if rendered.contains("{resource") || rendered.contains("{timeout}") {
        bail!("parent readiness template contains an unresolved placeholder");
    }
    Ok(rendered)
}

pub fn parent_readiness_commands(
    resource: &str,
    reconcile_template: Option<&str>,
    settle_template: Option<&str>,
    timeout: Duration,
) -> Result<ParentReadinessCommands> {
    if resource.is_empty() {
        bail!("parent resource cannot be empty");
    }
    let command = |template: &str| -> Result<CommandSpec> {
        Ok(CommandSpec::new(
            SYSTEM_BASH,
            [
                "-c".to_owned(),
                render_parent_template(template, resource, timeout)?,
            ],
        ))
    };
    Ok(ParentReadinessCommands {
        reconcile: command(reconcile_template.unwrap_or(DEFAULT_PARENT_RECONCILE))?,
        settle: command(settle_template.unwrap_or(DEFAULT_PARENT_SETTLE))?,
    })
}

pub fn pre_activation_image_pull_command(generation: &SystemGeneration) -> CommandSpec {
    const SCRIPT: &str = r#"set -Eeuo pipefail
system_path="$1"
plan="${system_path}/share/podman-compose/image-pulls.json"
runner="${system_path}/sw/bin/podman-compose-image-pull-all"
if { [ ! -e "$plan" ] && [ ! -x "$runner" ]; } || [ ! -s "$plan" ]; then
    exit 0
fi
if [ ! -x "$runner" ]; then
    echo "podman compose image-pull plan exists but runner is missing: $runner" >&2
    exit 1
fi
echo "[prefetch-podman-image] start" >&2
ABIRD_ACQUIRE_PROGRESS=1 NIX_PODMAN_COMPOSE_IMAGE_PULL_PLAN="$plan" "$runner"
"#;
    CommandSpec::new(
        SYSTEM_BASH,
        [
            "-c".to_owned(),
            SCRIPT.to_owned(),
            "nixbot-pre-activation-image-pull".to_owned(),
            generation.as_str().to_owned(),
        ],
    )
}

pub fn pre_activation_model_prefetch_command(generation: &SystemGeneration) -> CommandSpec {
    const SCRIPT: &str = r#"set -Eeuo pipefail
system_path="$1"
runner="${system_path}/sw/bin/ai-model-prefetch-all"
if [ ! -x "$runner" ]; then
    exit 0
fi
ABIRD_ACQUIRE_PROGRESS=1 "$runner"
"#;
    CommandSpec::new(
        SYSTEM_BASH,
        [
            "-c".to_owned(),
            SCRIPT.to_owned(),
            "nixbot-pre-activation-model-prefetch".to_owned(),
            generation.as_str().to_owned(),
        ],
    )
}

fn candidate_lease_key(run_id: &str, host: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(run_id.as_bytes());
    digest.update([0]);
    digest.update(host.as_bytes());
    format!("{:x}", digest.finalize())
}

// Shell Nixbot implements the same target-side lease protocol in
// build_candidate_lease_cmd. Native hashes its stable invocation ID with the
// host; shell hashes its per-run runtime directory with the host.

/// Protect a distributed candidate from target-side garbage collection while
/// the fleet-wide acquisition barrier is open. The run-scoped, candidate-bound
/// root is additive and does not alter the active or booted generation.
pub fn acquire_candidate_lease_command(
    run_id: &str,
    host: &str,
    generation: &SystemGeneration,
) -> CommandSpec {
    const SCRIPT: &str = r#"set -Eeuo pipefail
system_path="$1"
lease_key="$2"
case "$lease_key" in
    ""|*[!A-Za-z0-9._-]*)
        echo "invalid candidate lease key: $lease_key" >&2
        exit 2
        ;;
esac
lease_dir="/run/nixbot/acquired-candidates"
lease_path="${lease_dir}/${lease_key}"
[ -d "$system_path" ] || {
    echo "acquired candidate is unavailable: $system_path" >&2
    exit 1
}
mkdir -p -- "$lease_dir"
if [ -L "$lease_path" ]; then
    [ "$(readlink -- "$lease_path")" = "$system_path" ] || {
        echo "candidate lease conflicts with another generation: $lease_path" >&2
        exit 1
    }
    exit 0
fi
[ ! -e "$lease_path" ] || {
    echo "candidate lease path is not a symlink: $lease_path" >&2
    exit 1
}
"/run/current-system/sw/bin/nix-store" \
    --add-root "$lease_path" \
    --indirect \
    -r "$system_path" >/dev/null
[ "$(readlink -- "$lease_path")" = "$system_path" ]
"#;
    CommandSpec::new(
        SYSTEM_BASH,
        [
            "-c".to_owned(),
            SCRIPT.to_owned(),
            "nixbot-acquire-candidate-lease".to_owned(),
            generation.as_str().to_owned(),
            candidate_lease_key(run_id, host),
        ],
    )
}

/// Release only the exact candidate lease created by this invocation. A
/// mismatched root is never removed, which makes cleanup safe across retries
/// and concurrent deploy invocations.
pub fn release_candidate_lease_command(
    run_id: &str,
    host: &str,
    generation: &SystemGeneration,
) -> CommandSpec {
    const SCRIPT: &str = r#"set -Eeuo pipefail
system_path="$1"
lease_key="$2"
case "$lease_key" in
    ""|*[!A-Za-z0-9._-]*)
        echo "invalid candidate lease key: $lease_key" >&2
        exit 2
        ;;
esac
lease_dir="/run/nixbot/acquired-candidates"
lease_path="${lease_dir}/${lease_key}"
if [ ! -e "$lease_path" ] && [ ! -L "$lease_path" ]; then
    exit 0
fi
[ -L "$lease_path" ] || {
    echo "candidate lease path is not a symlink: $lease_path" >&2
    exit 1
}
[ "$(readlink -- "$lease_path")" = "$system_path" ] || {
    echo "candidate lease no longer names the acquired generation: $lease_path" >&2
    exit 1
}
rm -f -- "$lease_path"
rmdir -- "$lease_dir" 2>/dev/null || true
rmdir -- "/run/nixbot" 2>/dev/null || true
"#;
    CommandSpec::new(
        SYSTEM_BASH,
        [
            "-c".to_owned(),
            SCRIPT.to_owned(),
            "nixbot-release-candidate-lease".to_owned(),
            generation.as_str().to_owned(),
            candidate_lease_key(run_id, host),
        ],
    )
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ActivationGoal {
    Switch,
    Boot,
    Test,
    DryActivate,
}

impl ActivationGoal {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Switch => "switch",
            Self::Boot => "boot",
            Self::Test => "test",
            Self::DryActivate => "dry-activate",
        }
    }

    fn switches_current(self) -> bool {
        matches!(self, Self::Switch | Self::Test)
    }

    pub fn persists_profile(self) -> bool {
        matches!(self, Self::Switch | Self::Boot)
    }

    pub fn post_promote_bootloader_goal(self, environment: BootEnvironment) -> Option<Self> {
        (self.persists_profile() && environment == BootEnvironment::Physical).then_some(Self::Boot)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BootEnvironment {
    Container,
    Physical,
}

impl BootEnvironment {
    pub fn parse_nix_json(output: &str) -> Result<Self> {
        match output.trim() {
            "true" => Ok(Self::Container),
            "false" => Ok(Self::Physical),
            value => bail!("unexpected boot.isContainer value: {value}"),
        }
    }
}

pub fn boot_is_container_command(
    nix: &str,
    nix_args: &[String],
    configuration: &str,
) -> CommandSpec {
    let mut args = vec!["eval".to_owned()];
    args.extend_from_slice(nix_args);
    args.extend([
        "--option".to_owned(),
        "warn-dirty".to_owned(),
        "false".to_owned(),
        "--json".to_owned(),
        "--no-write-lock-file".to_owned(),
        format!(".#nixosConfigurations.{configuration}.config.boot.isContainer"),
    ]);
    CommandSpec::new(nix, args)
}

fn sanitized_run_id(runtime_work_dir: &str) -> String {
    let basename = runtime_work_dir
        .rsplit('/')
        .find(|part| !part.is_empty())
        .unwrap_or(runtime_work_dir);
    let value = basename.strip_prefix("run-").unwrap_or(basename);
    value
        .bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-') {
                byte as char
            } else {
                '-'
            }
        })
        .collect()
}

fn host_hash(host: &str) -> String {
    format!("{:x}", Sha256::digest(host.as_bytes()))[..16].to_owned()
}

fn host_unit_name(purpose: &str, runtime_work_dir: &str, host: &str) -> String {
    format!(
        "nixbot-{purpose}-{}-{}",
        sanitized_run_id(runtime_work_dir),
        host_hash(host)
    )
}

pub fn deploy_unit_name(runtime_work_dir: &str, host: &str, attempt: usize) -> String {
    let base = host_unit_name("switch-to-configuration", runtime_work_dir, host);
    if attempt <= 1 {
        base
    } else {
        format!("{base}-retry{attempt}")
    }
}

pub fn rollback_unit_name(runtime_work_dir: &str, host: &str) -> String {
    host_unit_name("rollback-to-configuration", runtime_work_dir, host)
}

/// Keep the inverse next to the unit constructors. A valid-looking invocation
/// alone cannot identify the host or authorize recovery of another operation.
pub(super) fn deployment_identity<'a>(unit: &'a str, host: &str) -> Result<(&'a str, bool)> {
    let Some((id, _)) = unit
        .split_once("-to-configuration-")
        .and_then(|(_, suffix)| suffix.split_once('-'))
    else {
        bail!("invalid deployment unit");
    };
    let rollback = unit.starts_with("nixbot-rollback-");
    let expected = if rollback {
        rollback_unit_name(id, host)
    } else {
        deploy_unit_name(id, host, 1)
    };
    if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) || unit != expected {
        bail!("deployment identity does not match target");
    }
    Ok((id, rollback))
}

const PRE_SWITCH_PREPARATION_SCRIPT: &str = r#"set -Eeuo pipefail
reset_system_failed_state() {
    failed_output="$(systemctl list-units --failed --no-legend --plain 2>/dev/null || true)"
    [ -n "$failed_output" ] || return 0
    echo '[pre-switch] resetting failed system units:' >&2
    echo "$failed_output" >&2
    systemctl reset-failed
}
managed_user_names() {
    for unit_file in /etc/systemd/user/*-managed.target; do
        [ -e "$unit_file" ] || continue
        user="$(awk -F= '$1 == "ConditionUser" { print $2; exit }' "$unit_file" 2>/dev/null || true)"
        [ -n "$user" ] || continue
        case "$user" in !*|*@*) continue ;; esac
        printf '%s\n' "$user"
    done | sort -u
}
user_manager_bus_ready() {
    setpriv --reuid="$1" --regid="$3" --init-groups \
        env XDG_RUNTIME_DIR="/run/user/$2" DBUS_SESSION_BUS_ADDRESS="unix:path=/run/user/$2/bus" \
        systemctl --user show-environment >/dev/null 2>&1
}
repair_logind_user_managers() {
    if ! users="$(loginctl list-users --no-legend --no-pager 2>/dev/null)"; then
        echo '[pre-switch] unable to enumerate logind users' >&2
        return 1
    fi
    while read -r uid user _; do
        [[ "$uid" =~ ^[0-9]+$ ]] || continue
        [ -n "$user" ] || continue
        gid="$(id -g "$user" 2>/dev/null || true)"
        if [ -z "$gid" ]; then
            echo "[pre-switch] user=${user} primary-group=unresolved" >&2
            return 1
        fi
        if ! systemctl is-active --quiet "user@${uid}.service" 2>/dev/null; then
            systemctl start "user@${uid}.service" || return 1
        fi
        for ((attempt = 0; attempt < 20; attempt++)); do
            user_manager_bus_ready "$user" "$uid" "$gid" && break
            sleep 0.25
        done
        if [ "$attempt" -eq 20 ]; then
            echo "[pre-switch] user=${user} manager=active bus=unreachable" >&2
            return 1
        fi
    done <<<"$users"
}
report_user_failed_state() {
    units="$(managed_user_names)"
    [ -n "$units" ] || return 0
    while IFS= read -r user; do
        [ -n "$user" ] || continue
        uid="$(id -u "$user" 2>/dev/null || true)"
        [ -n "$uid" ] || continue
        systemctl is-active --quiet "user@${uid}.service" 2>/dev/null || continue
        failed_output="$(setpriv --reuid="$user" --regid="$(id -g "$user")" --init-groups \
            env XDG_RUNTIME_DIR="/run/user/${uid}" DBUS_SESSION_BUS_ADDRESS="unix:path=/run/user/${uid}/bus" \
            systemctl --user list-units --failed --no-legend --plain 2>/dev/null || true)"
        [ -n "$failed_output" ] || continue
        echo "[pre-switch] preserving failed user units for ${user} for post-switch reconciliation:" >&2
        echo "$failed_output" >&2
    done <<<"$units"
}
if ! reset_system_failed_state || ! repair_logind_user_managers || ! report_user_failed_state; then
    echo 'Pre-switch checks failed' >&2
    exit 1
fi
"#;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RemoteCommand {
    pub program: String,
    pub args: Vec<String>,
    pub environment: Vec<(String, String)>,
    pub unit: String,
    pub script: String,
    /// Target-local observer run after detached unit submission. It tails the
    /// retained log and returns the marker's authoritative exit status.
    pub observer_script: Option<String>,
    pub observer_budget: Option<Duration>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ActivationCommand {
    pub run_id: String,
    pub host: String,
    pub attempt: usize,
    pub snapshot: GenerationSnapshot,
    pub generation: SystemGeneration,
    pub goal: ActivationGoal,
    pub boot_environment: BootEnvironment,
    pub restart_managed: bool,
    pub runtime_max: Duration,
    pub stop_timeout: Duration,
    pub lock_wait: Duration,
    pub acquire_host_lock: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ActivationAdmissionMode {
    Normal,
    Rollback,
}

impl ActivationAdmissionMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Rollback => "rollback",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GenerationAdmissionPaths {
    pub current_system: String,
    pub host_agent_config_dir: String,
    pub system_state_dir: String,
    pub host_agent_runtime_dir: String,
}

impl Default for GenerationAdmissionPaths {
    fn default() -> Self {
        Self {
            current_system: CURRENT_SYSTEM.to_owned(),
            host_agent_config_dir: HOST_AGENT_CONFIG_DIR.to_owned(),
            system_state_dir: SYSTEM_STATE_DIR.to_owned(),
            host_agent_runtime_dir: HOST_AGENT_RUNTIME_DIR.to_owned(),
        }
    }
}

pub fn generation_admission_script(
    target_system: &str,
    goal: ActivationGoal,
    mode: ActivationAdmissionMode,
    paths: &GenerationAdmissionPaths,
) -> String {
    format!(
        r#"system_path={target_system}
goal={goal}
admission_mode={mode}
current_system={current_system}
current_generation_preflight="${{current_system}}/sw/bin/az-agent-generation-preflight"
host_agent_config_dir={host_agent_config_dir}
system_state_dir={system_state_dir}
host_agent_runtime_dir={host_agent_runtime_dir}

{admission}"#,
        admission = include_str!("generation-admission.bash"),
        target_system = shell_single_quote(target_system),
        goal = goal.as_str(),
        mode = mode.as_str(),
        current_system = shell_single_quote(&paths.current_system),
        host_agent_config_dir = shell_single_quote(&paths.host_agent_config_dir),
        system_state_dir = shell_single_quote(&paths.system_state_dir),
        host_agent_runtime_dir = shell_single_quote(&paths.host_agent_runtime_dir),
    )
}

/// Re-run the current generation's authoritative admission dispatcher before
/// any candidate-owned acquisition. Activation embeds the same script under
/// the host-local activation lock, so this early pass is an optimization and a
/// fail-fast boundary rather than a replacement for race-safe admission.
pub fn generation_admission_command(
    target: &SystemGeneration,
    goal: ActivationGoal,
) -> RemoteCommand {
    let mut script = format!(
        "set -Eeuo pipefail\n{}",
        generation_admission_script(
            target.as_str(),
            goal,
            ActivationAdmissionMode::Normal,
            &GenerationAdmissionPaths::default(),
        )
    );
    script.push_str(&format!(
        r#"
if [ ! -x "${{current_generation_preflight}}" ] && has_agent_evidence "${{system_path}}"; then
    echo '[generation-admission] current authority is absent; deferring candidate acquisition until first activation' >&2
    printf '%s\n' '{GENERATION_ADMISSION_ACQUISITION_DEFERRED_MARKER}'
    exit 0
fi
"#
    ));
    RemoteCommand {
        program: SYSTEM_BASH.to_owned(),
        args: vec!["-s".to_owned()],
        environment: Vec::new(),
        unit: String::new(),
        script,
        observer_script: None,
        observer_budget: None,
    }
}

// Both ordinary activation and detached profile recovery lock a directory.
// A bare `flock PATH ...` would create a regular file after a reboot.
fn host_activation_lock(wait: Duration) -> String {
    format!(
        r#"if [[ ! -e {HOST_LOCAL_ACTIVATION_LOCK} && ! -L {HOST_LOCAL_ACTIVATION_LOCK} ]]; then
    {SYSTEM_INSTALL} -d -m 0755 {HOST_LOCAL_ACTIVATION_LOCK}
fi
[[ -d {HOST_LOCAL_ACTIVATION_LOCK} && ! -L {HOST_LOCAL_ACTIVATION_LOCK} ]]
exec 8<{HOST_LOCAL_ACTIVATION_LOCK}
{SYSTEM_FLOCK} -w {} 8"#,
        wait.as_secs()
    )
}

#[allow(clippy::too_many_arguments)]
fn activation_script(
    generation: &SystemGeneration,
    snapshot: &GenerationSnapshot,
    goal: ActivationGoal,
    boot_environment: BootEnvironment,
    restart_managed: bool,
    admission_mode: ActivationAdmissionMode,
    unit: &str,
    lock_wait: Duration,
    acquire_host_lock: bool,
) -> String {
    let system = generation.as_str();
    let switch = format!("{system}/bin/switch-to-configuration");
    let result = format!("{ACTIVATION_RESULT_DIR}/{unit}.result");
    let log = format!("{ACTIVATION_RESULT_DIR}/{unit}.log");
    let goal_name = goal.as_str();
    let promotion = if boot_environment == BootEnvironment::Container
        && !restart_managed
        && goal == ActivationGoal::Switch
        && admission_mode == ActivationAdmissionMode::Normal
    {
        "profile-only"
    } else {
        "supervisor"
    };
    // A controller self-target already holds the action mutex.
    let host_lock = if acquire_host_lock {
        host_activation_lock(lock_wait)
    } else {
        String::new()
    };
    let mut body = format!(
        r#"set -Eeuo pipefail
{host_lock}
# Remains held by the detached supervisor even if a self-target controller exits.
exec 9<{ACTIVATION_RESULT_DIR}
{SYSTEM_FLOCK} -n 9
if [ ! -x {switch} ]; then
    echo 'system path is not activatable: {system}' >&2
    exit 1
fi
previous=$({SYSTEM_READLINK} -e {CURRENT_SYSTEM})
profile=$({SYSTEM_READLINK} -e {SYSTEM_PROFILE} || true)
checkpoint() {{
    {{
        printf 'OutcomeSource=marker\nSchemaVersion=2\nDeploymentUnit={unit}\nGoal={goal_name}\nRequestedSystemPath={system}\nPromotion={promotion}\n'
        if [[ -n ${{admission_writer-}} ]]; then printf 'ForcedAdmission=1\n'; fi
        printf 'PreviousSystemPath=%s\nPreviousProfilePath=%s\nPhase=%s\nAdmitted=%s\n' "$previous" "$profile" "$1" "$2"
        if [[ $1 == complete ]]; then printf 'Result=success\nExecMainStatus=0\n'; else printf 'Result=running\nExecMainStatus=255\n'; fi
    }} >{result}.tmp
    {SYSTEM_MV} -Tf {result}.tmp {result}
}}
latest={ACTIVATION_RESULT_DIR}/latest
admission_writer=
{READ_RECEIPT}
"#
    );
    let admission = generation_admission_script(
        system,
        goal,
        admission_mode,
        &GenerationAdmissionPaths::default(),
    );
    body.push_str(&admission);
    match snapshot {
        GenerationSnapshot::Captured {
            current, profile, ..
        } => {
            let current = shell_single_quote(current.as_str());
            let profile = shell_single_quote(profile.as_ref().map_or("", SystemGeneration::as_str));
            body.push_str(&format!("[[ $previous == {current} && $profile == {profile} ]] || reject_generation_admission 'running system or profile changed after snapshot'\n"));
        }
        GenerationSnapshot::Missing => {
            body.push_str("reject_generation_admission 'missing generation snapshot'\n")
        }
        GenerationSnapshot::NotRequested => {}
    }
    if admission_mode == ActivationAdmissionMode::Rollback {
        let forward = unit.replacen("nixbot-rollback-", "nixbot-switch-", 1);
        body.push_str(&format!(r#"
read_receipt && [[ ${{receipt[DeploymentUnit]}} == {forward} ]] || reject_generation_admission 'rollback attempt is no longer current'
[[ ! -v receipt[ForcedAdmission] ]] || reject_generation_admission 'forced admission has no trusted rollback target'
# NixOS can return 4 after switching, before AZ promotes the profile.
# Require the actual transition and unchanged original profile in that case.
[[ ${{receipt[Result]}} != running && ${{receipt[PreviousSystemPath]}} == "$system_path" &&
   ${{receipt[RequestedSystemPath]}} == "$previous" && ${{receipt[PreviousProfilePath]}} == "$system_path" &&
   ( ( ${{receipt[Phase]}} == switching && ${{receipt[ExecMainStatus]}} == 4 &&
       ${{receipt[Goal]}} =~ ^(switch|test)$ && $previous != "$system_path" && $profile == "$system_path" ) ||
     ( ${{receipt[Phase]}} =~ ^(complete|bootloader|managed)$ &&
       ( ( ${{receipt[Goal]}} == switch && $profile == "$previous" ) ||
         ( ${{receipt[Goal]}} == test && $profile == "$system_path" ) ) ) ) ]] ||
    reject_generation_admission 'rollback generation no longer matches the activation record'
"#));
    }
    if admission_mode == ActivationAdmissionMode::Normal {
        if let GenerationSnapshot::Captured {
            admission_fence: Some(fence),
            ..
        } = snapshot
        {
            body.push_str(&format!(r#"
[[ $goal == switch ]] || reject_generation_admission 'forced admission requires switch'
admission_writer={unit}.service
{FORCE_ADMISSION}
[[ $admission_fence == {} ]] || reject_generation_admission 'prior activation changed after snapshot'
"#, fence.0));
        } else {
            body.push_str(CHECK_PRIOR_ATTEMPT);
        }
    }
    body.push_str(&format!(
        r#"
checkpoint preparation 0
/run/current-system/sw/bin/ln -s {unit}.result {result}.link
{SYSTEM_MV} -Tf {result}.link "$latest"
"#
    ));
    if admission_mode == ActivationAdmissionMode::Normal && goal != ActivationGoal::DryActivate {
        if goal.switches_current() {
            body.push_str(PRE_SWITCH_PREPARATION_SCRIPT);
        }
        body.push_str(&format!(
            "[[ $({SYSTEM_READLINK} -e {CURRENT_SYSTEM}) == \"$previous\" && $({SYSTEM_READLINK} -e {SYSTEM_PROFILE} || true) == \"$profile\" ]] || reject_generation_admission 'generation changed during preparation'\n"
        ));
        body.push_str(&admission);
    }
    body.push_str(&format!(
        "checkpoint switching 1\nNIXOS_INSTALL_BOOTLOADER=0 {switch} {goal_name}\n"
    ));
    if goal == ActivationGoal::Boot {
        // Do not promote over a concurrent change or an unexpected live switch.
        body.push_str(&format!(
            "[[ $({SYSTEM_READLINK} -e {CURRENT_SYSTEM}) == \"$previous\" && $({SYSTEM_READLINK} -e {SYSTEM_PROFILE} || true) == \"$profile\" ]]\n"
        ));
    }
    if goal.persists_profile() {
        body.push_str(&format!(
            r#"checkpoint promotion 1
if [ ! -f {system}/nixos-version ] || [ ! -x {system}/sw/bin/nix-env ]; then
    echo 'system path cannot be promoted to the system profile: {system}' >&2
    exit 1
fi
{system}/sw/bin/nix-env -p {SYSTEM_PROFILE} --set {system}
"#
        ));
        if let Some(post_goal) = goal.post_promote_bootloader_goal(boot_environment) {
            body.push_str(&format!(
                "checkpoint bootloader 1\nNIXOS_INSTALL_BOOTLOADER=1 {switch} {}\n",
                post_goal.as_str()
            ));
        }
    }
    if restart_managed && goal.switches_current() {
        body.push_str(&format!(
            r#"checkpoint managed 1
control={system}/sw/bin/podman-composectl
registry={system}/share/podman-compose/control-registry.json
if [ -x "$control" ]; then
    NIX_PODMAN_COMPOSE_CONTROL_REGISTRY="$registry" "$control" restart-managed
else
    echo '[managed-restart] no managed service control plane; skipping' >&2
fi
"#
        ));
    }
    if goal.switches_current() || goal == ActivationGoal::Boot {
        let expected = if goal == ActivationGoal::Boot {
            "\"$previous\""
        } else {
            system
        };
        body.push_str(&format!(
            "[[ $({SYSTEM_READLINK} -e {CURRENT_SYSTEM}) == {expected} ]]\n"
        ));
    }
    if goal.persists_profile() {
        body.push_str(&format!(
            "[[ $({SYSTEM_READLINK} -e {SYSTEM_PROFILE}) == {system} ]]\n"
        ));
    }
    body.push_str("checkpoint complete 1\n");

    let runner = format!("{SYSTEM_BASH} -c {}", shell_single_quote(&body));
    format!(
        r#"set -o pipefail
set -e
{SYSTEM_INSTALL} -d -m 0700 {ACTIVATION_RESULT_DIR}
(set -C; : >{result}) 2>/dev/null || {{ echo 'activation attempt already recorded' >&2; exit 1; }}
printf 'OutcomeSource=marker\nResult=running\nExecMainStatus=255\nAdmitted=0\n' > {result}.tmp
{SYSTEM_MV} -f {result}.tmp {result}
set +e
{runner} 2>&1 | {SYSTEM_TEE} --output-error=warn-nopipe {log}
pipeline_status=("${{PIPESTATUS[@]}}")
rc="${{pipeline_status[0]}}"
if [ "$rc" -ne 0 ]; then
    {{
        while IFS= read -r marker; do
            case "$marker" in Result=*|ExecMainStatus=*) ;; *) printf '%s\n' "$marker" ;; esac
        done < {result}
        printf 'Result=exit-code\nExecMainStatus=%s\n' "$rc"
    }} > {result}.tmp
    {SYSTEM_MV} -Tf {result}.tmp {result}
fi
exit "$rc"
"#,
    )
}

fn shell_single_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn supervised_activation_command(
    unit: String,
    script: String,
    runtime_max: Duration,
    stop_timeout: Duration,
) -> RemoteCommand {
    let observer_script = activation_observer_script(&unit, runtime_max + stop_timeout);
    RemoteCommand {
        program: "systemd-run".to_owned(),
        args: vec![
            "-E".to_owned(),
            "LOCALE_ARCHIVE".to_owned(),
            "-E".to_owned(),
            "NIXOS_INSTALL_BOOTLOADER".to_owned(),
            // The system manager's default PATH lacks even coreutils on NixOS.
            "--setenv=PATH=/run/current-system/sw/bin".to_owned(),
            "--expand-environment=no".to_owned(),
            "--collect".to_owned(),
            "--no-block".to_owned(),
            "--no-ask-password".to_owned(),
            "--quiet".to_owned(),
            "--service-type=exec".to_owned(),
            format!("--property=RuntimeMaxSec={}s", runtime_max.as_secs()),
            format!("--property=TimeoutStopSec={}s", stop_timeout.as_secs()),
            "--property=KillMode=control-group".to_owned(),
            "--property=CollectMode=inactive-or-failed".to_owned(),
            format!("--unit={unit}"),
            SYSTEM_BASH.to_owned(),
            "-c".to_owned(),
            script.clone(),
        ],
        environment: vec![("NIXOS_INSTALL_BOOTLOADER".to_owned(), "0".to_owned())],
        unit,
        script,
        observer_script: Some(observer_script),
        observer_budget: Some(runtime_max + stop_timeout + Duration::from_secs(10)),
    }
}

fn activation_observer_script(unit: &str, max_wait: Duration) -> String {
    let result = format!("{ACTIVATION_RESULT_DIR}/{unit}.result");
    let log = format!("{ACTIVATION_RESULT_DIR}/{unit}.log");
    // The extra ten seconds matches nixbot's allowance for unit collection and
    // final marker publication after RuntimeMaxSec plus TimeoutStopSec.
    let max_polls = (max_wait.as_secs() + 10).saturating_mul(10);
    let progress_functions = activation_user_jobs_functions();
    format!(
        r#"result_file={result}
log_file={log}
unit={unit}
result=running
exec_main_status=255
admitted=0
polls=0
read_result() {{
    result=running
    exec_main_status=255
    admitted=unknown
    phase=unknown
    [ -s "$result_file" ] || return 1
    while IFS= read -r line; do
        case "$line" in
            Result=*) result="${{line#Result=}}" ;;
            ExecMainStatus=*) exec_main_status="${{line#ExecMainStatus=}}" ;;
            Admitted=*) admitted="${{line#Admitted=}}" ;;
            Phase=*) phase="${{line#Phase=}}" ;;
        esac
    done < "$result_file"
}}
unit_is_terminal() {{
    job="$({SYSTEM_SYSTEMCTL} show --property=Job --value "$unit" 2>/dev/null || true)"
    [ -z "$job" ] || return 1
    active_state="$({SYSTEM_SYSTEMCTL} show --property=ActiveState --value "$unit" 2>/dev/null || true)"
    load_state="$({SYSTEM_SYSTEMCTL} show --property=LoadState --value "$unit" 2>/dev/null || true)"
    case "${{load_state}}:${{active_state}}" in
        not-found:*|*:inactive|*:failed) return 0 ;;
        *) return 1 ;;
    esac
}}
wait_for_change() {{
    polls=$((polls + 1))
    [ "$polls" -lt {max_polls} ] || return 1
    {SYSTEM_SLEEP} 0.1
}}
{progress_functions}
while ! read_result; do
    if unit_is_terminal || ! wait_for_change; then
        read_result || exit 255
    fi
done
main_pid=0
while [ "$result" = running ]; do
    main_pid="$({SYSTEM_SYSTEMCTL} show --property=MainPID --value "$unit" 2>/dev/null || true)"
    case "$main_pid" in ''|*[!0-9]*) main_pid=0 ;; esac
    [ "$main_pid" -le 0 ] || break
    read_result || true
    [ "$result" = running ] || break
    if unit_is_terminal || ! wait_for_change; then
        read_result || true
        break
    fi
done
while [ ! -e "$log_file" ] && [ "$result" = running ]; do
    read_result || true
    [ "$result" = running ] || break
    if unit_is_terminal || ! wait_for_change; then
        read_result || true
        break
    fi
done
if [ -e "$log_file" ]; then
    if [ "$result" = running ]; then
        progress_start
    fi
    if [ "$main_pid" -gt 0 ]; then
        emitted_lines=0
        while IFS= read -r line; do
            printf '%s\n' "$line"
            emitted_lines=$((emitted_lines + 1))
        done < <({SYSTEM_TAIL} --pid="$main_pid" --lines=+1 --follow=name "$log_file" 2>/dev/null)
    else
        emitted_lines=0
        while IFS= read -r line; do
            printf '%s\n' "$line"
            emitted_lines=$((emitted_lines + 1))
        done < "$log_file"
    fi
fi
# A log follower is observational, never activation authority. If it exits
# early, keep polling the result and drain only newly completed log lines.
while [ "$result" = running ]; do
    if [ -e "$log_file" ]; then
        line_number=0
        while IFS= read -r line; do
            line_number=$((line_number + 1))
            [ "$line_number" -le "${{emitted_lines:-0}}" ] || printf '%s\n' "$line"
        done < "$log_file"
        emitted_lines=$line_number
    fi
    read_result || true
    [ "$result" = running ] || break
    if unit_is_terminal || ! wait_for_change; then
        read_result || exit 255
        [ "$result" = running ] && exit 255
    fi
done
# Catch the PID-exit/log-flush race without repeating lines already followed.
if [ -e "$log_file" ]; then
    line_number=0
    while IFS= read -r line; do
        line_number=$((line_number + 1))
        [ "$line_number" -le "${{emitted_lines:-0}}" ] || printf '%s\n' "$line"
    done < "$log_file"
fi
progress_stop
printf '%s\nOutcomeSource=marker\nResult=%s\nExecMainStatus=%s\nAdmitted=%s\nPhase=%s\n%s\n' '{ACTIVATION_MARKER_BEGIN}' "$result" "$exec_main_status" "$admitted" "$phase" '{ACTIVATION_MARKER_END}' >&2
if [[ $result == success && $exec_main_status == 0 && $admitted == 1 && $phase == complete ]]; then exit 0; fi
if [[ $result == exit-code && $exec_main_status =~ ^[1-9][0-9]{{0,2}}$ && $exec_main_status -le 255 ]]; then exit "$exec_main_status"; fi
exit 255
"#
    )
}

fn activation_user_jobs_functions() -> String {
    format!(
        r#"user_runtime_root=/run/user
observer_pid=$BASHPID
progress_pid=
progress_start() {{
    # Bash sets the background job's process group before returning its PID.
    set -m
    progress_pid=launching
    progress_monitor </dev/null 2>/dev/null &
    progress_pid=$!
    set +m
}}
progress_stop() {{
    # A signal between launch and PID assignment can still use Bash's $!.
    [ "$progress_pid" != launching ] || progress_pid=$!
    [ -n "$progress_pid" ] || return 0
    kill -KILL -- "-$progress_pid" 2>/dev/null || true
    wait "$progress_pid" 2>/dev/null || true
    progress_pid=
}}
trap progress_stop EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 141' PIPE
trap 'exit 143' TERM

progress_monitor() {{
    set +m
    local LC_ALL=C
    export LC_ALL
    local job_group=$BASHPID tick=0 deadline
    local -A seen=() emitted=() reported=()
    while kill -0 "$observer_pid" && read_result && [ "$result" = running ]; do
        if [ "$admitted" = 1 ]; then
            tick=$((tick + 1))
            deadline=$((SECONDS + {PROGRESS_SAMPLE_SECONDS}))
            progress_sample
        fi
        {SYSTEM_SLEEP} {PROGRESS_SAMPLE_INTERVAL}
    done
}}
progress_query() {{
    local status
    (( SECONDS < deadline )) || return 1
    # Keep descendants in our group, not a nested timeout group.
    {SYSTEM_TIMEOUT} --foreground --kill-after=0.2 1 "$@"
    status=$?
    case "$status" in
        # Stop telemetry on timeout; descendants may still hold the capture pipe.
        124|137) kill -KILL -- "-$job_group" ;;
    esac
    return "$status"
}}
progress_sample() {{
    local unit_file user key entry uid gid jobs id unit kind state count names
    local -A users=() counts=() samples=()
    local unit_pattern='^([A-Za-z0-9:._@-]|\\x[0-9A-Fa-f]{{2}})+$'
    for unit_file in /etc/systemd/user/*-managed.target; do
        (( SECONDS < deadline )) || break
        [ -f "$unit_file" ] || continue
        user=
        while IFS='=' read -r key entry; do
            [ "$key" = ConditionUser ] || continue
            user="$entry"
            break
        done < "$unit_file"
        [[ "$user" =~ ^[A-Za-z0-9_][A-Za-z0-9._-]*$ ]] || continue
        [ -z "${{users[$user]-}}" ] || continue
        users[$user]=1
        entry="$(progress_query {SYSTEM_GETENT} passwd "$user")" || continue
        IFS=: read -r _ _ uid gid _ <<<"$entry"
        [[ "$uid" =~ ^[0-9]+$ && "$gid" =~ ^[0-9]+$ ]] || continue
        [ -S "$user_runtime_root/$uid/systemd/private" ] || continue
        jobs="$(progress_query {SYSTEM_SETPRIV} --reuid="$uid" --regid="$gid" --init-groups {SYSTEM_ENV} \
            XDG_RUNTIME_DIR="$user_runtime_root/$uid" \
            DBUS_SESSION_BUS_ADDRESS="unix:path=$user_runtime_root/$uid/bus" \
            SYSTEMD_COLORS=0 SYSTEMD_URLIFY=0 \
            {SYSTEM_SYSTEMCTL} --user list-jobs --no-legend --no-pager --full --plain)" || continue
        counts=()
        samples=()
        while read -r id unit kind state; do
            [[ "$id" =~ ^[0-9]+$ ]] || continue
            case "$kind" in start|stop|restart|reload) ;; *) continue ;; esac
            case "$state" in waiting|running) ;; *) continue ;; esac
            counts[$kind]=$((${{counts[$kind]-0}} + 1))
            names="${{samples[$kind]-}}"
            # Sample the first three jobs, keeping valid unit names intact.
            if [ "${{counts[$kind]}}" -le {PROGRESS_UNIT_NAMES} ] &&
                [ "${{#unit}}" -le 255 ] && [[ "$unit" =~ $unit_pattern ]]; then
                samples[$kind]="${{names:+$names,}}$unit"
            fi
        done <<<"$jobs"
        for kind in stop restart reload start; do
            count="${{counts[$kind]-0}}"
            names="${{samples[$kind]-}}"
            progress_emit "$user" "$kind" "$count" "$names"
        done
    done
}}
progress_emit() {{
    local user="$1" kind="$2" count="$3" names="$4"
    local key="$user/$kind" signature="$count|$names"
    if [ "$count" -eq 0 ]; then
        unset 'seen[$key]'
        return 0
    fi
    [ "${{reported[$key]-0}}" -lt {PROGRESS_LINE_BUDGET} ] || return 0
    [ "$signature" != "${{seen[$key]-}}" ] || return 0
    if [ -n "${{emitted[$key]-}}" ] &&
        [ $((tick - ${{emitted[$key]}})) -lt {PROGRESS_EMIT_TICKS} ]; then
        return 0
    fi
    seen[$key]="$signature"
    emitted[$key]="$tick"
    reported[$key]=$((${{reported[$key]-0}} + 1))
    printf '[user-jobs] user=%s action=%s count=%s units="%s"\n' "$user" "$kind" "$count" "$names"
}}
"#
    )
}

pub fn activation_command(spec: ActivationCommand) -> RemoteCommand {
    let unit = deploy_unit_name(&spec.run_id, &spec.host, spec.attempt);
    let script = activation_script(
        &spec.generation,
        &spec.snapshot,
        spec.goal,
        spec.boot_environment,
        spec.restart_managed,
        ActivationAdmissionMode::Normal,
        &unit,
        spec.lock_wait,
        spec.acquire_host_lock,
    );
    supervised_activation_command(unit, script, spec.runtime_max, spec.stop_timeout)
}

#[allow(clippy::too_many_arguments)]
pub fn rollback_command(
    run_id: &str,
    host: &str,
    generation: SystemGeneration,
    boot_environment: BootEnvironment,
    runtime_max: Duration,
    stop_timeout: Duration,
    lock_wait: Duration,
    acquire_host_lock: bool,
) -> RemoteCommand {
    let unit = rollback_unit_name(run_id, host);
    let script = activation_script(
        &generation,
        &GenerationSnapshot::NotRequested,
        ActivationGoal::Switch,
        boot_environment,
        false,
        ActivationAdmissionMode::Rollback,
        &unit,
        lock_wait,
        acquire_host_lock,
    );
    supervised_activation_command(unit, script, runtime_max, stop_timeout)
}

pub fn rollback_waves(levels: &[Vec<String>]) -> Vec<Vec<String>> {
    levels.iter().rev().cloned().collect()
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ActivationSample {
    pub outcome_source: Option<String>,
    pub active_state: Option<String>,
    pub result: Option<String>,
    pub exec_main_status: Option<u8>,
    pub admitted: Option<bool>,
    pub phase: Option<String>,
    pub previous_system: Option<SystemGeneration>,
    pub current_system: Option<SystemGeneration>,
    pub system_profile: Option<SystemGeneration>,
}

impl ActivationSample {
    pub fn parse(output: &str) -> Result<Self> {
        Self::parse_fields(output.lines().filter_map(|line| line.split_once('=')))
    }

    pub(super) fn parse_fields<'a>(
        fields: impl Iterator<Item = (&'a str, &'a str)>,
    ) -> Result<Self> {
        let mut sample = Self::default();
        for (key, value) in fields {
            match key {
                "OutcomeSource" => {
                    set_once(&mut sample.outcome_source, value.to_owned(), key)?;
                    if value != "marker" {
                        bail!("unsupported activation outcome source: {value}");
                    }
                }
                "ActiveState" => set_once(&mut sample.active_state, value.to_owned(), key)?,
                "Result" => set_once(&mut sample.result, value.to_owned(), key)?,
                "ExecMainStatus" => {
                    let status = value
                        .parse::<u8>()
                        .map_err(|_| anyhow::anyhow!("invalid ExecMainStatus: {value}"))?;
                    set_once(&mut sample.exec_main_status, status, key)?;
                }
                "Phase" => set_once(&mut sample.phase, value.to_owned(), key)?,
                "Admitted" => {
                    let admitted = match value {
                        "0" => false,
                        "1" => true,
                        _ => bail!("activation Admitted is not 0 or 1"),
                    };
                    set_once(&mut sample.admitted, admitted, key)?;
                }
                "PreviousSystemPath" => set_once(
                    &mut sample.previous_system,
                    SystemGeneration::parse(value)?,
                    key,
                )?,
                "CurrentSystemPath" if !value.is_empty() => set_once(
                    &mut sample.current_system,
                    SystemGeneration::parse(value)?,
                    key,
                )?,
                "SystemProfilePath" if !value.is_empty() => set_once(
                    &mut sample.system_profile,
                    SystemGeneration::parse(value)?,
                    key,
                )?,
                _ => {}
            }
        }
        Ok(sample)
    }

    pub fn parse_observer_marker(output: &str) -> Result<Self> {
        let (_, framed) = output
            .rsplit_once(ACTIVATION_MARKER_BEGIN)
            .ok_or_else(|| anyhow::anyhow!("activation result marker is missing"))?;
        let (marker, _) = framed
            .split_once(ACTIVATION_MARKER_END)
            .ok_or_else(|| anyhow::anyhow!("activation result marker is incomplete"))?;
        let sample = Self::parse(marker.trim())?;
        if sample.outcome_source.as_deref() != Some("marker")
            || sample.result.is_none()
            || sample.exec_main_status.is_none()
            || sample.admitted.is_none()
        {
            bail!("activation result marker is incomplete");
        }
        Ok(sample)
    }

    pub fn authoritative(&self) -> bool {
        self.outcome_source.as_deref() == Some("marker")
    }

    pub fn successful(&self) -> bool {
        self.result.as_deref() == Some("success") && self.exec_main_status == Some(0)
    }

    pub fn settled(&self) -> bool {
        self.authoritative()
            && (self.successful()
                || (self.result.as_deref() == Some("exit-code")
                    && self.exec_main_status.is_some_and(|rc| rc != 0)))
    }
}

fn set_once<T>(field: &mut Option<T>, value: T, key: &str) -> Result<()> {
    if field.is_some() {
        bail!("duplicate deployment field: {key}");
    }
    *field = Some(value);
    Ok(())
}

/// Record an operator's review of one terminal agent veto. Preserve the failed
/// result, log, candidate lease and latest pointer. A new deploy still needs
/// ordinary admission; an unconfirmed or later switch cannot use this review.
pub fn acknowledge_rejection_command(
    unit: &str,
    requested: &SystemGeneration,
    previous: &SystemGeneration,
    lock_wait: Duration,
) -> Result<CommandSpec> {
    validate_switch_unit(unit)?;
    let host_lock = host_activation_lock(lock_wait);
    let system = requested.as_str();
    let original = previous.as_str();
    let script = format!(
        r#"set -Eeuo pipefail
{host_lock}
[[ -d {ACTIVATION_RESULT_DIR} && ! -L {ACTIVATION_RESULT_DIR} ]]
cd {ACTIVATION_RESULT_DIR}
exec 9<.
{SYSTEM_FLOCK} -n 9
latest=./latest
{READ_RECEIPT}
read_receipt
[[ ${{receipt[DeploymentUnit]}} == {unit} && ${{receipt[RequestedSystemPath]}} == {system} &&
   ${{receipt[PreviousSystemPath]}} == {original} ]]
rejected_switch
writer_idle
[[ $({SYSTEM_READLINK} -e {CURRENT_SYSTEM}) == {original} && $({SYSTEM_READLINK} -e {SYSTEM_PROFILE}) == {original} ]]
file={unit}.result
log={unit}.log
[[ -f $log && ! -L $log && -O $log ]]
[[ $({SYSTEM_TAIL} -n 2 -- "$log") == "Pre-switch check 'az-agent-generation' failed"$'\n'"Pre-switch checks failed" ]]
# Publish only a complete, byte-bound decision; never edit or replace evidence.
if [[ ! -v receipt[RejectionReview] ]]; then
    tmp=$(mktemp .review.XXXXXXXX)
    trap 'rm -f -- "$tmp"' EXIT
    {SYSTEM_CAT} "$file" >"$tmp"
    ln -T -- "$tmp" "$file.reviewed-rejection"
fi
"#
    );
    Ok(CommandSpec::new(SYSTEM_BASH, ["-c".to_owned(), script]))
}

fn validate_switch_unit(unit: &str) -> Result<()> {
    if !unit.starts_with("nixbot-switch-to-configuration-")
        || !unit.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        bail!("invalid deployment unit");
    }
    Ok(())
}

/// Only a successfully switched container with no remaining managed restart
/// can finish by setting its profile. Re-read the receipt under the writer
/// lock. No switch, bootloader action, or new activation submission here.
pub fn resume_promotion_command(
    unit: &str,
    requested: &SystemGeneration,
    previous_system: &SystemGeneration,
    previous_profile: &SystemGeneration,
    lock_wait: Duration,
) -> Result<CommandSpec> {
    validate_switch_unit(unit)?;
    let system = requested.as_str();
    let original = previous_system.as_str();
    let previous = previous_profile.as_str();
    let admission = generation_admission_script(
        system,
        ActivationGoal::Switch,
        ActivationAdmissionMode::Normal,
        &GenerationAdmissionPaths::default(),
    );
    let host_lock = host_activation_lock(lock_wait);
    let script = format!(
        r#"set -Eeuo pipefail
{host_lock}
cd {ACTIVATION_RESULT_DIR}
exec 9<.
{SYSTEM_FLOCK} -n 9
file={unit}.result
latest=./latest
{READ_RECEIPT}
read_receipt
[[ ${{receipt[DeploymentUnit]}} == {unit} && ${{receipt[Goal]}} == switch &&
   ${{receipt[Phase]}} == promotion && ${{receipt[Promotion]}} == profile-only &&
   ${{receipt[RequestedSystemPath]}} == {system} && ${{receipt[PreviousSystemPath]}} == {original} &&
   ${{receipt[PreviousProfilePath]}} == {previous} ]]
writer_idle
[[ $({SYSTEM_READLINK} -e {CURRENT_SYSTEM}) == {system} ]]
{admission}
profile=$({SYSTEM_READLINK} -e {SYSTEM_PROFILE})
if [[ $profile != {system} ]]; then
    [[ $profile == {previous} ]]
    {system}/sw/bin/nix-env -p {SYSTEM_PROFILE} --set {system}
fi
[[ $({SYSTEM_READLINK} -e {SYSTEM_PROFILE}) == {system} && $({SYSTEM_READLINK} -e {CURRENT_SYSTEM}) == {system} ]]
{{
    while IFS= read -r field; do
        case $field in Phase=*|Result=*|ExecMainStatus=*) ;; *) printf '%s\n' "$field" ;; esac
    done <"$file"
    printf 'Phase=complete\nResult=success\nExecMainStatus=0\n'
}} >"$file.tmp"
{SYSTEM_MV} -Tf "$file.tmp" "$file"
"#
    );
    Ok(CommandSpec::new(SYSTEM_BASH, ["-c".to_owned(), script]))
}

pub fn activation_verification_command(
    unit: &str,
    target: &SystemGeneration,
    goal: ActivationGoal,
) -> RemoteCommand {
    let system = target.as_str();
    let goal = goal.as_str();
    let script = format!(
        r#"set -eu
exec 9<{ACTIVATION_RESULT_DIR}
# The writer may still be returning from its final atomic rename.
{SYSTEM_FLOCK} -s -w 2 9
latest={ACTIVATION_RESULT_DIR}/latest
{READ_RECEIPT}
read_receipt
[[ ${{receipt[DeploymentUnit]}} == {unit} && ${{receipt[Goal]}} == {goal} &&
   ${{receipt[RequestedSystemPath]}} == {system} && ${{receipt[Phase]}} == complete ]]
current=$({SYSTEM_READLINK} -e {CURRENT_SYSTEM} || true)
profile=$({SYSTEM_READLINK} -e {SYSTEM_PROFILE} || true)
case {goal} in
    switch|test) [[ $current == {system} ]] ;;
    boot) [[ $current == "${{receipt[PreviousSystemPath]}}" ]] ;;
esac
case {goal} in switch|boot) [[ $profile == {system} ]] ;; esac
{SYSTEM_CAT} "$latest"
printf 'CurrentSystemPath=%s\nSystemProfilePath=%s\n' "$current" "$profile"
"#
    );
    RemoteCommand {
        program: SYSTEM_BASH.to_owned(),
        args: vec!["-c".to_owned(), script.clone()],
        environment: Vec::new(),
        unit: unit.to_owned(),
        script,
        observer_script: None,
        observer_budget: None,
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum VerificationDecision {
    Pending,
    Succeeded,
    Failed(String),
}

pub fn verify_activation(
    sample: &ActivationSample,
    target: &SystemGeneration,
    goal: ActivationGoal,
) -> VerificationDecision {
    if !sample.settled() {
        return VerificationDecision::Pending;
    }
    if goal.switches_current() && sample.current_system.as_ref() != Some(target) {
        return VerificationDecision::Failed(format!(
            "activation settled without switching current system to {}",
            target.as_str()
        ));
    }
    if !sample.successful() {
        return VerificationDecision::Failed(format!(
            "activation settled unsuccessfully: result={:?} status={:?}",
            sample.result, sample.exec_main_status
        ));
    }
    if sample.phase.as_deref() != Some("complete") || sample.admitted != Some(true) {
        return VerificationDecision::Pending;
    }
    if goal == ActivationGoal::Boot
        && (sample.previous_system.is_none() || sample.current_system != sample.previous_system)
    {
        return VerificationDecision::Failed(
            "boot staging did not preserve the recorded running system".to_owned(),
        );
    }
    if goal.persists_profile() && sample.system_profile.as_ref() != Some(target) {
        return VerificationDecision::Failed(format!(
            "activation did not promote profile to {}",
            target.as_str()
        ));
    }
    VerificationDecision::Succeeded
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ObserverFailure {
    BeforeSwitch,
    CheckRollback,
    VerifyTarget,
    Unconfirmed,
}

/// Activation logs travel on stdout. Only a settled supervisor frame matching
/// the observer exit can establish where the activation stopped.
pub(super) fn observer_failure(
    status: ProcessStatus,
    stderr: &str,
    goal: ActivationGoal,
) -> ObserverFailure {
    use ObserverFailure::*;
    let ProcessStatus::Code(code) = status else {
        return Unconfirmed;
    };
    if matches!(code, 0 | 130 | 143) || output_indicates_host_key_failure(stderr) {
        return Unconfirmed;
    }
    let marker = ActivationSample::parse_observer_marker(stderr).ok();
    let failure = marker
        .as_ref()
        .filter(|sample| sample.settled() && sample.exec_main_status.map(i32::from) == Some(code))
        .and_then(|sample| Some((sample.admitted?, sample.phase.as_deref()?)));
    match failure {
        // The initial Admitted=0 marker precedes the first named phase.
        Some((false, "unknown" | "preparation")) => BeforeSwitch,
        _ if matches!(code, 124 | 255) || output_indicates_transport_loss(stderr) => VerifyTarget,
        Some((true, "bootloader" | "managed")) if goal.switches_current() => CheckRollback,
        // Exit 4 permits the locked reverse check, not reversal by itself.
        Some((true, "switching")) if code == 4 && goal.switches_current() => CheckRollback,
        _ => Unconfirmed,
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LockContentionEvidence {
    direct: bool,
    retained: bool,
}

impl LockContentionEvidence {
    pub fn inspect(output: &str, retained_journal: &str) -> Self {
        let has_evidence = |value: &str| {
            value.contains("Could not acquire lock")
                || value.contains(ACTIVATION_LOCK)
                || value.contains("Acquiring lock")
                || value.contains("Creating lock file")
        };
        Self {
            direct: has_evidence(output),
            retained: has_evidence(retained_journal),
        }
    }

    pub fn detected(&self) -> bool {
        self.direct || self.retained
    }

    /// A direct failure forces the remote diagnostic report even if the unit's
    /// own journal was already collected or rotated.
    pub fn force_report(&self) -> bool {
        self.direct
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CancellationAction {
    Stop,
    Wait(Duration),
    Kill,
    Complete,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CancellationState {
    Initial,
    Waiting,
    Killed,
    Complete,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CancellationController {
    grace: Duration,
    state: CancellationState,
}

impl CancellationController {
    pub fn new(grace: Duration) -> Self {
        Self {
            grace,
            state: CancellationState::Initial,
        }
    }

    /// Return one bounded cancellation effect. `elapsed` is measured from the
    /// initial stop request; callers perform at most one-second poll waits.
    pub fn next_action(&mut self, elapsed: Duration, units_running: bool) -> CancellationAction {
        match self.state {
            CancellationState::Initial => {
                self.state = CancellationState::Waiting;
                CancellationAction::Stop
            }
            CancellationState::Waiting if !units_running => {
                self.state = CancellationState::Complete;
                CancellationAction::Complete
            }
            CancellationState::Waiting if elapsed >= self.grace => {
                self.state = CancellationState::Killed;
                CancellationAction::Kill
            }
            CancellationState::Waiting => {
                let remaining = self.grace.saturating_sub(elapsed);
                CancellationAction::Wait(remaining.min(Duration::from_secs(1)))
            }
            CancellationState::Killed | CancellationState::Complete => {
                self.state = CancellationState::Complete;
                CancellationAction::Complete
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ActivationStatus {
    Exited(i32),
    Signalled(i32),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ActivationResult {
    pub status: ActivationStatus,
    pub output: String,
}

pub trait ActivationExecutor {
    fn execute(&mut self, command: &RemoteCommand) -> ActivationResult;
}
