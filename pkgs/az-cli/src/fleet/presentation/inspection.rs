//! Managed inspection reports. A compatible owner is not a generation diff.

use super::{
    FLEET_FAILURE_PRESENTED, FleetProgress, Ordering, Tone, safe_host_summary, store_basename,
};
use crate::fleet::deploy::SystemGeneration;
use crate::fleet::inventory::DeployMode;
use crate::fleet::plan::{Attempt, HostPlan, Observation, Recovery, Transition};

impl FleetProgress {
    pub(in crate::fleet) fn inspection_summary(
        &self,
        hosts: &[HostPlan<'_>],
        goal: Option<&str>,
        verbose: bool,
        required_blockers: usize,
    ) {
        self.reporter.finish_workflow();
        let heading = match goal {
            Some(goal) => format!("Fleet plan · {goal}"),
            None => "Fleet status".to_owned(),
        };
        self.reporter.heading_with_metadata(
            heading,
            inspection_counts(hosts, goal.is_some(), required_blockers),
        );
        // One unusually long name shouldn't push every status off screen.
        let width = hosts
            .iter()
            .map(|h| h.host.len())
            .max()
            .unwrap_or(0)
            .min(24);
        for host in hosts {
            self.inspection_row(host, width, verbose);
        }
        if goal.is_some() {
            self.reporter.message_tone(
                Tone::Muted,
                "  Ownership check only. Deployment still validates the exact system.",
            );
        }
        if required_blockers > 0 && self.reporter.enabled() {
            FLEET_FAILURE_PRESENTED.store(true, Ordering::Release);
        }
    }

    /// Deploy and run only surface exceptions, not a second roster.
    pub(in crate::fleet) fn transition_notice(&self, host: &HostPlan<'_>) {
        if crate::progress::json_output() {
            eprintln!("{}: {}", host.host, host.detail);
        } else if host.transition == Transition::NotAssessed {
            self.reporter.message_host_summary(
                host.host,
                [(Tone::Warning, host.detail)],
                None,
                false,
            );
        } else {
            self.inspection_row(host, 0, false);
        }
    }

    fn inspection_row(&self, host: &HostPlan<'_>, width: usize, verbose: bool) {
        let status = host.transition == Transition::Observed;
        let skipped = host.transition == Transition::Skipped;
        let mut metadata = String::new();
        let (tone, label) = match host.transition {
            Transition::Compatible => (Tone::Success, "✓ compatible"),
            Transition::Skipped => (Tone::Muted, "◇ skipped"),
            Transition::FirstInstall => (Tone::Active, "● first install"),
            Transition::ProvisionParent => (Tone::Warning, "◇ needs parent provisioning"),
            Transition::Observed => (Tone::Active, "● running"),
            Transition::Unavailable if host.blocks_required() => (Tone::Failure, "✗ unavailable"),
            Transition::Unavailable => (Tone::Warning, "◇ unavailable"),
            _ if host.blocks_required() => (Tone::Failure, "✗ blocked"),
            _ => (Tone::Warning, "◇ blocked"),
        };
        let mut label = label.to_owned();
        if status && let Some(facts) = &host.observed {
            label.push_str(&format!(" {}", generation_id(&facts.current)));
            if facts.profile.as_ref() == Some(&facts.current) {
                metadata.push_str(" · profile matches");
            }
            if let Some(attempt) = &facts.attempt
                && attempt.phase == "complete"
                && attempt.recovery != Recovery::PendingReboot
            {
                metadata.push_str(&format!(" · last {} complete", attempt_label(attempt)));
            }
        }
        match host.deploy {
            DeployMode::Optional => metadata.push_str(" · optional"),
            DeployMode::Skip if !skipped => metadata.push_str(" · deploy disabled"),
            _ => (),
        }
        if host.force_admission {
            metadata.push_str(" · forced admission");
        }
        if host.configuration != host.host {
            metadata.push_str(&format!(" · config {}", host.configuration));
        }
        if host.transition == Transition::ProvisionParent
            && let Some(parent) = host.parent
        {
            metadata.push_str(&format!(" · {parent}"));
        }
        let name = self.reporter.host_label(host.host, skipped);
        let pad = width.saturating_sub(host.host.len());
        self.reporter.message_primary_with_metadata(
            format!("  {name}  {:pad$}", ""),
            tone,
            label,
            metadata,
        );
        if host.transition.blocks_inspection() {
            let reason = match host.transition {
                Transition::NotAssessed => "source has no transition contract",
                Transition::Unavailable => host
                    .detail
                    .strip_prefix("target not observed; ")
                    .unwrap_or(host.detail),
                _ => host.detail,
            };
            self.reporter
                .message_primary_with_metadata("    │ ", tone, reason, "");
        }
        if verbose && !host.dependencies.is_empty() {
            self.reporter
                .message_field("    Depends on", host.dependencies.join(", "));
        }
        if let Some(facts) = &host.observed {
            self.observation_details(facts, status, verbose);
        }
    }

    fn observation_details(&self, facts: &Observation, status: bool, verbose: bool) {
        let reporter = &self.reporter;
        if let Some(attempt) = &facts.attempt
            && attempt.recovery == Recovery::PendingReboot
        {
            reporter.message_tone(
                Tone::Active,
                format!(
                    "    ● profile {} staged · pending reboot",
                    generation_id(&attempt.requested)
                ),
            );
        } else if facts.profile.as_ref() != Some(&facts.current) {
            let detail = match &facts.profile {
                Some(profile) if generation_id(profile) == generation_id(&facts.current) => {
                    "profile differs from running system despite matching short IDs".to_owned()
                }
                Some(profile) => format!(
                    "profile {} differs from running {}",
                    generation_id(profile),
                    generation_id(&facts.current)
                ),
                None => "persistent profile unavailable".to_owned(),
            };
            reporter.message_tone(Tone::Warning, format!("    ◇ {detail}"));
        }
        let blocker = facts.installed_blocker();
        if status
            && let Some(blocker) = blocker
            && blocker != Transition::UnsettledAttempt
        {
            reporter.message_tone(Tone::Warning, format!("    ◇ {}", blocker.reason()));
        }
        if verbose {
            reporter.message_field("    Running", facts.current.as_str());
            reporter.message_field(
                "    Profile",
                match &facts.profile {
                    Some(profile) if profile == &facts.current => "same as running",
                    Some(profile) => profile.as_str(),
                    None => "unavailable",
                },
            );
        }
        let Some(attempt) = &facts.attempt else {
            return;
        };
        if !verbose && attempt.phase == "complete" && blocker != Some(Transition::UnsettledAttempt)
        {
            return;
        }
        let recovery = if attempt.rollback {
            "rollback cannot be resumed"
        } else {
            match attempt.recovery {
                Recovery::Reattach => "writer active; resume to follow it",
                Recovery::ResumePromotion => "profile promotion can resume",
                Recovery::Verify => "resume checks health without switching",
                Recovery::PendingReboot => "verify health after reboot; no switch to resume",
                Recovery::RetryPreparation => {
                    "preparation stopped before switch; start a new deployment"
                }
                Recovery::RetryAfterRejection => "rejection reviewed; start a new deployment",
                Recovery::Blocked => "unsafe to resume",
            }
        };
        let action = attempt_label(attempt);
        if verbose {
            reporter.message_field(
                "    Activation",
                format!(
                    "{action} · {} · writer {} · result {}",
                    attempt.phase,
                    safe_host_summary(&attempt.writer),
                    safe_host_summary(&attempt.result)
                ),
            );
            reporter.message_field("    Recovery", recovery);
            reporter.message_field("    Unit", &attempt.unit);
        } else {
            reporter.message_tone(
                Tone::Warning,
                format!("    ◇ {action} · {} · {recovery}", attempt.phase),
            );
        }
        reporter.message_field("    Attempt", &attempt.id);
    }
}

fn generation_id(generation: &SystemGeneration) -> &str {
    let name = store_basename(generation.as_str());
    let hash = name
        .split_once("-nixos-system-")
        .map_or(name, |(hash, _)| hash);
    &hash[..hash.len().min(8)]
}

fn attempt_label(attempt: &Attempt) -> &str {
    if attempt.rollback {
        "rollback"
    } else if attempt.forced_admission {
        "switch (forced admission)"
    } else {
        &attempt.goal
    }
}

fn inspection_counts(hosts: &[HostPlan<'_>], plan: bool, required: usize) -> Vec<String> {
    let n = hosts.len();
    let mut fields = vec![format!("{n} host{}", if n == 1 { "" } else { "s" })];
    for (transition, label) in [
        (Transition::Observed, "observed"),
        (Transition::Compatible, "compatible"),
        (Transition::FirstInstall, "first install"),
        (Transition::ProvisionParent, "pending provisioning"),
        (Transition::Skipped, "skipped"),
    ] {
        let count = hosts.iter().filter(|h| h.transition == transition).count();
        if count > 0 {
            let plural = if transition == Transition::FirstInstall && count > 1 {
                "s"
            } else {
                ""
            };
            fields.push(format!("{count} {label}{plural}"));
        }
    }
    let blocked = hosts
        .iter()
        .filter(|h| h.transition.blocks_inspection())
        .count();
    if blocked > 0 {
        let issue = if plan { "blocked" } else { "unavailable" };
        fields.push(format!("{blocked} {issue} ({required} required)"));
    } else if plan {
        fields.push("no known blockers".to_owned());
    }
    fields
}
