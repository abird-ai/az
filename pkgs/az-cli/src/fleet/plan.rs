use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use super::cli::Action;
use super::deploy::{ActivationSample, SystemGeneration, deployment_identity};
use super::inventory::DeployMode;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Phase {
    TerraformDns,
    TerraformPlatform,
    Build,
    Snapshot,
    Acquire,
    Deploy,
    Health,
    TerraformApps,
    DevelopmentBuild,
    BootstrapCheck,
    Clean,
    RepositorySync,
    DependencyCheck,
    Tofu,
}

impl Phase {
    pub fn uses_hosts(self) -> bool {
        matches!(
            self,
            Self::Build
                | Self::Snapshot
                | Self::Acquire
                | Self::Deploy
                | Self::Health
                | Self::DevelopmentBuild
                | Self::BootstrapCheck
        )
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkflowPlan {
    pub phases: Vec<Phase>,
}

impl WorkflowPlan {
    pub fn for_action(action: &Action) -> Self {
        let phases = match action {
            Action::Run => vec![
                Phase::TerraformDns,
                Phase::TerraformPlatform,
                Phase::Build,
                Phase::Snapshot,
                Phase::Acquire,
                Phase::Deploy,
                Phase::Health,
                Phase::TerraformApps,
            ],
            Action::Deploy => vec![
                Phase::Build,
                Phase::Snapshot,
                Phase::Acquire,
                Phase::Deploy,
                Phase::Health,
            ],
            Action::Prepare => vec![Phase::Build, Phase::Acquire],
            Action::Build => vec![Phase::Build],
            Action::DevBuild => vec![Phase::DevelopmentBuild],
            Action::TerraformAll => vec![
                Phase::TerraformDns,
                Phase::TerraformPlatform,
                Phase::TerraformApps,
            ],
            Action::TerraformDns => vec![Phase::TerraformDns],
            Action::TerraformPlatform => vec![Phase::TerraformPlatform],
            Action::TerraformApps => vec![Phase::TerraformApps],
            Action::TerraformProject(_) => vec![Phase::Tofu],
            Action::CheckBootstrap => vec![Phase::BootstrapCheck],
            Action::Clean(_) => vec![Phase::Clean],
            Action::RepoSync => vec![Phase::RepositorySync],
            Action::Deps | Action::CheckDeps => vec![Phase::DependencyCheck],
            Action::Tofu(_) => vec![Phase::Tofu],
            Action::Resume { .. }
            | Action::AcknowledgeRejection { .. }
            | Action::Plan
            | Action::Status
            | Action::Help
            | Action::Version
            | Action::ListHosts
            | Action::ListGroups => Vec::new(),
        };
        Self { phases }
    }
}

/// Optional, lazy facts supplied by the same flake output as `drvPath`.
/// Fingerprints deliberately exclude the package and configuration revision.
#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct TransitionContract {
    schema_version: u32,
    // An explicitly absent owner is null. A missing field is a broken contract.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    agent: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    controller: Option<String>,
}

#[derive(Debug, Serialize)]
pub(super) struct Observation {
    pub(super) current: SystemGeneration,
    pub(super) profile: Option<SystemGeneration>,
    agent: Option<String>,
    controller: Option<String>,
    polling: bool,
    missing_dispatcher: bool,
    pub attempt: Option<Attempt>,
}

impl Observation {
    pub(super) fn installed_blocker(&self) -> Option<Transition> {
        installed_blocker(
            self.polling,
            self.missing_dispatcher,
            self.attempt
                .as_ref()
                .map(|a| (a.writer.as_str(), a.phase.as_str(), a.recovery)),
        )
    }

    /// Plain deployments must not bypass a managed owner or an unresolved writer.
    pub(super) fn plain_snapshot(&self) -> Result<super::deploy::GenerationSnapshot> {
        let transition = assess_transition(
            self,
            &TransitionContract {
                schema_version: 1,
                agent: None,
                controller: None,
            },
        );
        ensure!(
            transition == Transition::Compatible,
            "plain deployment blocked: {}",
            transition.reason()
        );
        Ok(super::deploy::GenerationSnapshot::Captured {
            current: self.current.clone(),
            profile: self.profile.clone(),
            admission_fence: None,
        })
    }

    pub(super) fn parse(host: &str, output: &str) -> Result<Self> {
        let mut fields = output
            .lines()
            .filter_map(|line| line.strip_prefix("AZ-OBSERVE "));
        let mut next = || fields.next().context("incomplete target observation");
        let current = SystemGeneration::parse(next()?)?;
        let profile = match next()? {
            "-" => None,
            path => Some(SystemGeneration::parse(path)?),
        };
        let binding = |value: &str| -> Result<_> {
            if value == "-" {
                return Ok(None);
            }
            ensure!(
                value == "legacy" || valid_digest(value),
                "invalid target authority"
            );
            Ok(Some(value.to_owned()))
        };
        let agent = binding(next()?)?;
        let controller = binding(next()?)?;
        let polling = next()?.parse()?;
        let missing_dispatcher = next()?.parse()?;
        ensure!(fields.next().is_none(), "ambiguous target observation");
        let attempt = Attempt::parse(
            host,
            output,
            current.as_str(),
            profile.as_ref().map(SystemGeneration::as_str),
        )?;
        Ok(Self {
            attempt,
            current,
            profile,
            agent,
            controller,
            polling,
            missing_dispatcher,
        })
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Recovery {
    Reattach,
    RetryPreparation,
    RetryAfterRejection,
    ResumePromotion,
    Verify,
    PendingReboot,
    Blocked,
}

#[derive(Debug, Serialize)]
pub(super) struct Attempt {
    pub id: String,
    pub unit: String,
    pub goal: String,
    pub phase: String,
    pub result: String,
    pub writer: String,
    pub rollback: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub forced_admission: bool,
    pub requested: SystemGeneration,
    pub previous: SystemGeneration,
    pub previous_profile: Option<SystemGeneration>,
    pub recovery: Recovery,
    #[serde(skip)]
    profile_only: bool,
    #[serde(skip)]
    pub(super) reviewable_rejection: bool,
}

impl Attempt {
    // Supervisor order; observers can miss checkpoints while disconnected.
    const CHECKPOINTS: [&'static str; 6] = [
        "preparation",
        "switching",
        "promotion",
        "bootloader",
        "managed",
        "complete",
    ];

    /// The writer can advance its checkpoint, not replace the transition.
    /// After promotion or a healthy probe only a completed switch is valid.
    pub(super) fn continues(&self, prior: &Self) -> bool {
        let rank = |phase: &str| Self::CHECKPOINTS.iter().position(|&p| p == phase);
        self.unit == prior.unit
            && self.goal == prior.goal
            && self.requested == prior.requested
            && self.previous == prior.previous
            && self.previous_profile == prior.previous_profile
            && self.profile_only == prior.profile_only
            && self.forced_admission == prior.forced_admission
            && match prior.recovery {
                Recovery::Reattach => rank(&self.phase) >= rank(&prior.phase),
                Recovery::ResumePromotion | Recovery::Verify => self.recovery == Recovery::Verify,
                Recovery::Blocked
                | Recovery::PendingReboot
                | Recovery::RetryPreparation
                | Recovery::RetryAfterRejection => false,
            }
    }

    fn parse(
        host: &str,
        output: &str,
        current: &str,
        profile: Option<&str>,
    ) -> Result<Option<Self>> {
        let mut record = std::collections::BTreeMap::new();
        for line in output.lines().filter_map(|l| l.strip_prefix("AZ-RESULT ")) {
            let (key, value) = line.split_once('=').context("invalid activation result")?;
            ensure!(
                record.insert(key, value).is_none(),
                "ambiguous activation result"
            );
        }
        if record.is_empty() {
            return Ok(None);
        }
        let field = |key| -> Result<&str> {
            record
                .get(key)
                .copied()
                .context("incomplete activation result")
        };
        ensure!(
            field("SchemaVersion")? == "2",
            "unsupported activation result"
        );
        let unit = field("DeploymentUnit")?;
        let (id, rollback) = deployment_identity(unit, host)?;
        let requested = SystemGeneration::parse(field("RequestedSystemPath")?)?;
        let previous_profile = match field("PreviousProfilePath")? {
            "" => None,
            path => Some(SystemGeneration::parse(path)?),
        };
        let sample = ActivationSample::parse_fields(record.iter().map(|(&k, &v)| (k, v)))?;
        ensure!(
            sample.authoritative(),
            "missing activation outcome authority"
        );
        let phase = field("Phase")?;
        let goal = field("Goal")?;
        let result = field("Result")?;
        let active = field("ActiveState")?;
        let promotion = field("Promotion")?;
        let profile_only = promotion == "profile-only";
        ensure!(
            matches!(goal, "switch" | "test" | "boot" | "dry-activate")
                && matches!(promotion, "supervisor" | "profile-only")
                && Self::CHECKPOINTS.contains(&phase)
                && sample.admitted == Some(phase != "preparation")
                && sample.successful() == (phase == "complete")
                && (sample.settled()
                    || (result == "running" && sample.exec_main_status == Some(255))),
            "inconsistent activation result"
        );
        let previous = sample
            .previous_system
            .context("missing previous system in activation result")?;
        let original_profile = previous_profile.as_ref().map(SystemGeneration::as_str);
        let reviewable_rejection = matches!(active, "inactive" | "failed")
            && !rollback
            && phase == "switching"
            && goal == "switch"
            && profile_only
            && sample.exec_main_status == Some(1)
            && result == "exit-code"
            && previous != requested
            && current == previous.as_str()
            && profile == Some(current)
            && original_profile == profile;
        let recovery = if matches!(active, "activating" | "active" | "deactivating") {
            Recovery::Reattach
        } else if !matches!(active, "inactive" | "failed") {
            Recovery::Blocked
        } else if phase == "preparation"
            && !rollback
            && current == previous.as_str()
            && profile == original_profile
        {
            Recovery::RetryPreparation
        } else if reviewable_rejection && record.get("RejectionReview") == Some(&"confirmed") {
            Recovery::RetryAfterRejection
        } else if goal == "boot"
            && phase == "complete"
            && !rollback
            && !profile_only
            && previous != requested
            && current == previous.as_str()
            && profile == Some(requested.as_str())
        {
            Recovery::PendingReboot
        } else if current != requested.as_str() || goal != "switch" {
            Recovery::Blocked
        } else if phase == "complete" && profile == Some(requested.as_str()) {
            Recovery::Verify
        } else if !rollback
            && phase == "promotion"
            && profile_only
            && original_profile.is_some()
            && (profile == original_profile || profile == Some(requested.as_str()))
        {
            Recovery::ResumePromotion
        } else {
            Recovery::Blocked
        };
        Ok(Some(Self {
            id: format!("{host}:{id}"),
            unit: unit.into(),
            requested,
            previous,
            previous_profile,
            profile_only,
            reviewable_rejection,
            goal: goal.into(),
            phase: phase.into(),
            result: result.into(),
            writer: active.into(),
            rollback,
            forced_admission: record.get("ForcedAdmission") == Some(&"1"),
            recovery,
        }))
    }
}

fn valid_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Transition {
    Observed,
    Skipped,
    Unavailable,
    NotAssessed,
    ProvisionParent,
    Compatible,
    FirstInstall,
    PollingPredecessor,
    MissingDispatcher,
    AgentBindingChanged,
    ControllerBindingChanged,
    UnsupportedContract,
    UnsettledAttempt,
}

impl Transition {
    pub(super) fn reason(self) -> &'static str {
        match self {
            Self::Observed => "observed",
            Self::Skipped => "deployment disabled",
            Self::Unavailable => "target not observed; verify reachability and read authority",
            Self::NotAssessed => {
                "source has no transition contract; exact admission still required"
            }
            Self::ProvisionParent => "parent must provision the target before exact admission",
            Self::Compatible => "compatible ownership; exact admission still required",
            Self::FirstInstall => "first installation; verify retained state during admission",
            Self::PollingPredecessor => {
                "polling readiness predecessor; qualified bridge or offline maintenance required"
            }
            Self::MissingDispatcher => "current agent authority has no executable dispatcher",
            Self::AgentBindingChanged => {
                "agent state binding changes; use az agent relocate for an idle agent"
            }
            Self::ControllerBindingChanged => {
                "controller authority changes; qualify a fenced transition"
            }
            Self::UnsettledAttempt => "unsettled activation; inspect fleet status before retrying",
            Self::UnsupportedContract => "unsupported transition contract",
        }
    }

    /// An explicit plan must assess every required host. Deploy and run can
    /// still fall back to exact admission for sources without contracts.
    pub(super) fn blocks_inspection(self) -> bool {
        self.blocks() || self == Self::NotAssessed
    }

    pub(super) fn blocks(self) -> bool {
        matches!(
            self,
            Self::Unavailable
                | Self::PollingPredecessor
                | Self::MissingDispatcher
                | Self::AgentBindingChanged
                | Self::ControllerBindingChanged
                | Self::UnsupportedContract
                | Self::UnsettledAttempt
        )
    }
}

/// Installed blockers need no candidate contract. Absence is not admission.
pub(super) fn installed_blocker(
    polling: bool,
    missing_dispatcher: bool,
    attempt: Option<(&str, &str, Recovery)>,
) -> Option<Transition> {
    // A completed attempt can be superseded by later drift.
    if attempt.is_some_and(|(writer, phase, recovery)| {
        !matches!(writer, "inactive" | "failed")
            || (phase != "complete"
                && !matches!(
                    recovery,
                    Recovery::RetryPreparation | Recovery::RetryAfterRejection
                ))
    }) {
        return Some(Transition::UnsettledAttempt);
    }
    if polling {
        return Some(Transition::PollingPredecessor);
    }
    missing_dispatcher.then_some(Transition::MissingDispatcher)
}

pub(super) fn assess_transition(current: &Observation, desired: &TransitionContract) -> Transition {
    if desired.schema_version != 1
        || [&desired.agent, &desired.controller]
            .into_iter()
            .flatten()
            .any(|v| !valid_digest(v))
    {
        return Transition::UnsupportedContract;
    }
    if let Some(blocker) = current.installed_blocker() {
        return blocker;
    }
    if current.agent.is_some() && current.agent != desired.agent {
        return Transition::AgentBindingChanged;
    }
    if current.controller.is_some() && current.controller != desired.controller {
        return Transition::ControllerBindingChanged;
    }
    if current.agent != desired.agent || current.controller != desired.controller {
        return Transition::FirstInstall;
    }
    Transition::Compatible
}

#[derive(Debug, Serialize)]
pub(super) struct HostPlan<'a> {
    pub host: &'a str,
    pub configuration: &'a str,
    pub deploy: DeployMode,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub force_admission: bool,
    pub dependencies: &'a [String],
    pub parent: Option<&'a str>,
    pub desired: Option<&'a TransitionContract>,
    pub observed: Option<Observation>,
    pub transition: Transition,
    pub detail: &'static str,
}

impl HostPlan<'_> {
    pub(super) fn blocks_required(&self) -> bool {
        self.deploy == DeployMode::Strict && self.transition.blocks_inspection()
    }
}

#[derive(Debug)]
pub struct BlockedPlan(pub serde_json::Value);

impl std::fmt::Display for BlockedPlan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("required deployment transitions are blocked or unassessed")
    }
}
impl std::error::Error for BlockedPlan {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fleet::deploy::{deploy_unit_name, rollback_unit_name};
    const OLD: &str = "/nix/store/aaaa-nixos-system-old";
    const NEW: &str = "/nix/store/bbbb-nixos-system-new";
    const ID: &str = "abcdef0123456789abcdef0123456789";

    #[test]
    fn recovery_requires_a_consistent_record_and_the_exact_target() {
        let unit = deploy_unit_name(ID, "app", 1);
        let record = format!(
            "AZ-RESULT SchemaVersion=2\nAZ-RESULT OutcomeSource=marker\nAZ-RESULT DeploymentUnit={unit}\nAZ-RESULT Goal=switch\nAZ-RESULT RequestedSystemPath={NEW}\nAZ-RESULT PreviousSystemPath={OLD}\nAZ-RESULT PreviousProfilePath={OLD}\nAZ-RESULT Phase=promotion\nAZ-RESULT Promotion=profile-only\nAZ-RESULT Admitted=1\nAZ-RESULT ActiveState=inactive\nAZ-RESULT Result=running\nAZ-RESULT ExecMainStatus=255"
        );
        let recover = |raw: &str, current, profile| {
            Attempt::parse("app", raw, current, profile)
                .unwrap()
                .unwrap()
                .recovery
        };
        assert_eq!(recover(&record, NEW, Some(OLD)), Recovery::ResumePromotion);
        assert_eq!(recover(&record, NEW, Some(NEW)), Recovery::ResumePromotion);
        assert_eq!(recover(&record, OLD, Some(OLD)), Recovery::Blocked);
        assert_eq!(recover(&record, NEW, None), Recovery::Blocked);
        assert_eq!(
            recover(&record.replace("inactive", "active"), NEW, Some(OLD)),
            Recovery::Reattach
        );
        for raw in [
            record.replace("promotion", "switching"),
            record.replace("profile-only", "supervisor"),
            record.replace(&unit, &rollback_unit_name(ID, "app")),
            record.replace("Goal=switch", "Goal=boot"),
        ] {
            assert_eq!(recover(&raw, NEW, Some(OLD)), Recovery::Blocked);
        }
        let veto = record
            .replace("promotion", "switching")
            .replace("running", "exit-code")
            .replace("Status=255", "Status=1");
        assert_eq!(recover(&veto, OLD, Some(OLD)), Recovery::Blocked);
        let reviewed = format!("{veto}\nAZ-RESULT RejectionReview=confirmed");
        assert_eq!(
            recover(&reviewed, OLD, Some(OLD)),
            Recovery::RetryAfterRejection
        );
        assert_eq!(recover(&reviewed, NEW, Some(OLD)), Recovery::Blocked);
        assert_eq!(recover(&reviewed, OLD, Some(NEW)), Recovery::Blocked);
        // A settled receipt is history, not authority to resume after drift.
        let completed = record
            .replace("Phase=promotion", "Phase=complete")
            .replace("Result=running", "Result=success")
            .replace("Status=255", "Status=0");
        let boot = completed
            .replace("Goal=switch", "Goal=boot")
            .replace("profile-only", "supervisor");
        assert_eq!(recover(&boot, OLD, Some(NEW)), Recovery::PendingReboot);
        assert_eq!(recover(&boot, OLD, Some(OLD)), Recovery::Blocked);
        // A still-active writer can settle, but a stale promotion report
        // must not send the controller back behind a completed switch.
        let read = |raw: &str| Attempt::parse("app", raw, NEW, Some(NEW)).unwrap().unwrap();
        let finishing = read(&completed.replace("inactive", "active"));
        assert!(read(&completed).continues(&finishing));
        assert!(!read(&record).continues(&finishing));
        let desired = TransitionContract {
            schema_version: 1,
            agent: None,
            controller: None,
        };
        for (writer, expected) in [
            ("inactive", Transition::Compatible),
            ("active", Transition::UnsettledAttempt),
            ("unknown", Transition::UnsettledAttempt),
        ] {
            let observation = Observation::parse("app", &format!("AZ-OBSERVE {NEW}\nAZ-OBSERVE {OLD}\nAZ-OBSERVE -\nAZ-OBSERVE -\nAZ-OBSERVE false\nAZ-OBSERVE false\n{}", completed.replace("inactive", writer))).unwrap();
            assert_eq!(assess_transition(&observation, &desired), expected);
        }
        assert_eq!(recover(&completed, NEW, Some(OLD)), Recovery::Blocked);
        let prepared = record
            .replace("promotion", "preparation")
            .replace("Admitted=1", "Admitted=0");
        assert_eq!(
            recover(&prepared, OLD, Some(OLD)),
            Recovery::RetryPreparation
        );
        assert_eq!(recover(&prepared, NEW, Some(OLD)), Recovery::Blocked);
        for raw in [
            record.replace("SchemaVersion=2", "SchemaVersion=3"),
            record.replace(&unit, &deploy_unit_name(ID, "other", 1)),
            record.replace(ID, "short"),
            record.replace(NEW, "/tmp/new"),
            record.replace("Status=255", "Status=0"),
            record.replace("Admitted=1", "Admitted=0"),
            record.replace("Phase=promotion", "Phase=complete"),
            format!("{record}\nAZ-RESULT Admitted=1"),
        ] {
            assert!(Attempt::parse("app", &raw, NEW, Some(OLD)).is_err());
        }
    }
}
