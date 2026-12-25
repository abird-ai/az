//! Offline projection of `az --json fleet status`. Saved facts can explain a
//! difference or a blocker, never authorize a switch or recover an attempt.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use super::{Graph, Node, manifest::DeploymentSpec};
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

impl Node<'_> {
    pub(super) fn blocks_saved_plan(&self) -> bool {
        self.nixos.as_ref().is_some_and(|system| {
            system.transition.blocks() && system.comparison.as_ref().is_some_and(|c| c.required)
        })
    }
}

impl<'a> Graph<'a> {
    pub fn compare_status(&mut self, spec: &'a DeploymentSpec, path: &Path) -> Result<()> {
        ensure!(
            self.targets.iter().any(|node| node.nixos.is_some()),
            "--status-file requires a selected NixOS system"
        );
        let rows =
            read_status(path).with_context(|| format!("read fleet status {}", path.display()))?;
        self.compare_rows(spec, rows)
    }

    fn compare_rows(
        &mut self,
        spec: &'a DeploymentSpec,
        mut rows: BTreeMap<String, (String, Reading)>,
    ) -> Result<()> {
        for node in &mut self.targets {
            if node.unplanned || node.artifact.is_some() {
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
        self.trace_blockers(spec, Node::blocks_saved_plan);
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn saved_blocker_crosses_packages_and_unplanned_roots_without_replacing_host_facts() {
    use super::flake::{ArtifactPlan, SystemPlan};
    use crate::fleet::build::NixStorePath;
    use serde_json::json;

    let spec = DeploymentSpec::from_projection(Path::new("/absent"), json!({
        "version": 1, "roots": ["web", "docs"],
        "targets": {
            "db": {"type": "nixos", "configuration": "db", "connection": {"host": "db"}},
            "bundle": {"type": "artifact", "builder": "nix", "package": "site", "requires": ["db"]},
            "docs": {"type": "artifact", "builder": "nix", "package": "site", "after": ["db"]},
            "infra": {"type": "terraform", "directory": "infra", "requires": ["bundle"], "outputs": {"address": "string"}},
            "web": {"type": "nixos", "configuration": "web", "connection": {"host": {"from": "infra", "output": "address"}}}
        }
    })).unwrap();
    let mut graph = spec.graph(&[], None, &[]).unwrap();
    graph.nix_targets(&spec, true).unwrap();
    let generation = "/nix/store/b-nixos-system-web";
    for node in &mut graph.targets {
        if node.unplanned {
            continue;
        }
        let drv_path = NixStorePath::derivation("/nix/store/a-plan.drv").unwrap();
        if let Some(configuration) = spec.targets[node.id].configuration() {
            node.nixos = Some(SystemPlan {
                configuration,
                drv_path,
                system_path: SystemGeneration::parse(generation).unwrap(),
                transition: Transition::NotAssessed,
                comparison: None,
            });
        } else {
            node.artifact = Some(ArtifactPlan {
                package: "site",
                output: None,
                drv_path,
                output_path: NixStorePath::closure_output("/nix/store/b-site").unwrap(),
            });
        }
    }

    // Only web was observed. Its generation still matches, but db is unavailable.
    let web = serde_json::from_value(json!({"transition":"observed","observed":{
        "current":generation, "profile":generation, "polling":false,
        "missing_dispatcher":false, "attempt":null
    }}))
    .unwrap();
    graph
        .compare_rows(&spec, BTreeMap::from([("web".into(), ("web".into(), web))]))
        .unwrap();
    let nodes = json!(graph.targets);
    assert_eq!(nodes[1]["waiting_for"], json!(["db"]));
    assert!(nodes[2].get("waiting_for").is_none());
    assert_eq!(nodes[3]["unplanned"], true);
    assert_eq!(nodes[3]["waiting_for"], json!(["bundle"]));
    assert_eq!(nodes[4]["waiting_for"], json!(["infra"]));
    assert_eq!(nodes[4]["nixos"]["comparison"]["change"], "unchanged");
    assert_eq!(nodes[4]["nixos"]["transition"], "not_assessed");
}
