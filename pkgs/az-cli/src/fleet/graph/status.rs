//! Offline projection of `az --json fleet status`. Saved facts can explain a
//! difference or a blocker, never authorize a switch or recover an attempt.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use super::{Graph, manifest::DeploymentSpec};
use crate::fleet::deploy::{GenerationChange, SystemGeneration};
use crate::fleet::inventory::DeployMode;
use crate::fleet::plan::{Recovery, Transition, installed_blocker};

#[derive(Deserialize)]
struct Report {
    schema_version: u32,
    ok: bool,
    result: Status,
}

#[derive(Deserialize)]
struct Status {
    hosts: Vec<Row>,
}

#[derive(Deserialize)]
struct Row {
    host: String,
    configuration: String,
    #[serde(flatten)]
    reading: Reading,
}

#[derive(Deserialize)]
#[serde(tag = "transition", content = "observed", rename_all = "snake_case")]
enum Reading {
    Observed(Facts),
    Unavailable,
}

#[derive(Deserialize)]
struct Facts {
    current: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    profile: Option<String>,
    polling: bool,
    missing_dispatcher: bool,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    attempt: Option<AttemptState>,
}

#[derive(Deserialize)]
struct AttemptState {
    writer: String,
    phase: String,
    recovery: Recovery,
}

#[derive(Serialize)]
pub(super) struct Comparison {
    pub required: bool,
    pub change: GenerationChange,
    pub current: Option<SystemGeneration>,
    pub profile: Option<SystemGeneration>,
}

fn read_status(path: &Path) -> Result<BTreeMap<String, (String, Reading)>> {
    ensure!(path.metadata()?.is_file(), "expected a status file");
    let report: Report = serde_json::from_slice(&std::fs::read(path)?)?;
    ensure!(
        report.schema_version == 1,
        "unsupported fleet status schema"
    );
    let mut rows = BTreeMap::new();
    for entry in report.result.hosts {
        let name = entry.host;
        ensure!(!rows.contains_key(&name), "duplicate status for {name}");
        rows.insert(name, (entry.configuration, entry.reading));
    }
    // A blocked status still has usable observations for the other hosts.
    ensure!(
        report.ok
            || rows
                .values()
                .any(|(_, r)| matches!(r, Reading::Unavailable)),
        "failed status without unavailable hosts"
    );
    Ok(rows)
}

impl Graph<'_> {
    pub fn compare_status(&mut self, spec: &DeploymentSpec, path: &Path) -> Result<()> {
        ensure!(
            self.targets.iter().any(|node| node.nixos.is_some()),
            "--status-file requires a selected NixOS system"
        );
        let mut rows =
            read_status(path).with_context(|| format!("read fleet status {}", path.display()))?;
        for node in &mut self.targets {
            if node.artifact.is_some() {
                continue;
            }
            let system = node.nixos.as_mut().context("expected a NixOS plan")?;
            let id = node.id;
            let reading = match rows.remove(id) {
                Some((configuration, reading)) => {
                    ensure!(
                        configuration == system.configuration,
                        "{id}: status configuration does not match plan"
                    );
                    reading
                }
                None => Reading::Unavailable,
            };
            let required = spec
                .inventory
                .as_ref()
                .is_none_or(|i| i.hosts[id].deploy == DeployMode::Strict);
            let mut comparison = Comparison {
                required,
                change: GenerationChange::Unavailable,
                current: None,
                profile: None,
            };
            system.transition = Transition::Unavailable;
            if let Reading::Observed(facts) = reading {
                let current = SystemGeneration::parse(&facts.current)
                    .with_context(|| format!("{id}: invalid running generation"))?;
                let profile = facts
                    .profile
                    .as_deref()
                    .map(SystemGeneration::parse)
                    .transpose()
                    .with_context(|| format!("{id}: invalid persistent generation"))?;
                comparison.change = system.system_path.compare(&current, profile.as_ref());
                comparison.current = Some(current);
                comparison.profile = profile;
                system.transition = installed_blocker(
                    facts.polling,
                    facts.missing_dispatcher,
                    facts
                        .attempt
                        .as_ref()
                        .map(|a| (a.writer.as_str(), a.phase.as_str(), a.recovery)),
                )
                .unwrap_or(if comparison.profile.is_some() {
                    Transition::NotAssessed
                } else {
                    Transition::Unavailable
                });
            }
            system.comparison = Some(comparison);
        }
        Ok(())
    }
}
