//! Offline projection of `az --json fleet status`. Saved facts can explain a
//! difference or a blocker, never authorize a switch or recover an attempt.

use std::collections::{BTreeMap, BTreeSet};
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
#[serde(rename_all = "snake_case")]
pub(super) enum UnavailableReason {
    MissingHost,
    HostUnavailable,
    MissingProfile,
}

impl UnavailableReason {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::MissingHost => "host absent from saved report",
            Self::HostUnavailable => "host reported unavailable",
            Self::MissingProfile => "persistent profile missing",
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum DesiredMatch {
    Running,
    Persistent,
    Neither,
}

impl DesiredMatch {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Running => "running system matches desired",
            Self::Persistent => "persistent profile matches desired",
            Self::Neither => "neither generation matches desired",
        }
    }
}

#[derive(Serialize)]
pub(super) struct Comparison {
    pub required: bool,
    pub change: GenerationChange,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub desired_matches: Option<DesiredMatch>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<UnavailableReason>,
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
        let mut blocking_hosts = BTreeSet::new();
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
                    Some(reading)
                }
                None => None,
            };
            let required = spec
                .inventory
                .as_ref()
                .is_none_or(|i| i.hosts[id].deploy == DeployMode::Strict);
            let mut comparison = Comparison {
                required,
                change: GenerationChange::Unavailable,
                desired_matches: None,
                unavailable_reason: match &reading {
                    None => Some(UnavailableReason::MissingHost),
                    Some(Reading::Unavailable) => Some(UnavailableReason::HostUnavailable),
                    Some(Reading::Observed(facts)) => facts
                        .profile
                        .is_none()
                        .then_some(UnavailableReason::MissingProfile),
                },
                current: None,
                profile: None,
            };
            system.transition = Transition::Unavailable;
            if let Some(Reading::Observed(facts)) = reading {
                let current = SystemGeneration::parse(&facts.current)
                    .with_context(|| format!("{id}: invalid running generation"))?;
                let profile = facts
                    .profile
                    .as_deref()
                    .map(SystemGeneration::parse)
                    .transpose()
                    .with_context(|| format!("{id}: invalid persistent generation"))?;
                comparison.change = system.system_path.compare(&current, profile.as_ref());
                if comparison.change == GenerationChange::ProfileDrift {
                    comparison.desired_matches = Some(if current == system.system_path {
                        DesiredMatch::Running
                    } else if profile.as_ref() == Some(&system.system_path) {
                        DesiredMatch::Persistent
                    } else {
                        DesiredMatch::Neither
                    });
                }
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
            if required && system.transition.blocks() {
                blocking_hosts.insert(id);
            }
            system.comparison = Some(comparison);
        }
        self.trace_blockers(spec, |node| blocking_hosts.contains(node.id));
        self.blocking_hosts = blocking_hosts;
        self.summarize_blockers();
        self.summarize_changes(spec);
        Ok(())
    }

    fn summarize_changes(&mut self, spec: &DeploymentSpec) {
        self.root_changes.clear();
        // Walk consumers first. Pass roots through every hard edge, not just waits.
        let mut affected = BTreeMap::<&str, BTreeSet<&str>>::new();
        for node in self.targets.iter().rev() {
            let mut roots = affected.remove(node.id).unwrap_or_default();
            if self.roots.contains(node.id) {
                roots.insert(node.id);
            }
            for dep in spec.targets[node.id].hard_edges() {
                affected.entry(dep).or_default().extend(&roots);
            }
            if let Some(comparison) = node
                .nixos
                .as_ref()
                .and_then(|plan| plan.comparison.as_ref())
                && matches!(
                    comparison.change,
                    GenerationChange::ChangeRequired | GenerationChange::ProfileDrift
                )
            {
                for root in roots {
                    self.root_changes
                        .entry(root)
                        .or_default()
                        .insert(node.id, comparison.change);
                }
            }
        }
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
    let observed = |id: &str, current: &str, profile: Option<&str>, missing_dispatcher: bool| {
        let reading = serde_json::from_value(json!({"transition":"observed","observed":{
            "current":current, "profile":profile, "polling":false,
            "missing_dispatcher":missing_dispatcher, "attempt":null
        }}))
        .unwrap();
        (id.to_owned(), (id.to_owned(), reading))
    };
    graph
        .compare_rows(
            &spec,
            BTreeMap::from([observed("web", generation, Some(generation), false)]),
        )
        .unwrap();
    let plan = json!(graph);
    assert_eq!(plan["blocking_hosts"], json!(["db"]));
    assert_eq!(plan["blocked_roots"], json!({"web": ["db"]}));
    let nodes = &plan["targets"];
    assert_eq!(
        nodes[0]["nixos"]["comparison"]["unavailable_reason"],
        "missing_host"
    );
    assert_eq!(nodes[1]["waiting_for"], json!(["db"]));
    assert!(nodes[2].get("waiting_for").is_none());
    assert_eq!(nodes[3]["unplanned"], true);
    assert_eq!(nodes[3]["waiting_for"], json!(["bundle"]));
    assert_eq!(nodes[4]["waiting_for"], json!(["infra"]));
    assert_eq!(nodes[4]["nixos"]["comparison"]["change"], "unchanged");
    assert!(
        nodes[4]["nixos"]["comparison"]
            .get("unavailable_reason")
            .is_none()
    );
    assert_eq!(nodes[4]["nixos"]["transition"], "not_assessed");

    let old = "/nix/store/a-nixos-system-web";
    for (current, profile, expected) in [
        (generation, old, "running"),
        (old, generation, "persistent"),
        (old, "/nix/store/c-nixos-system-web", "neither"),
    ] {
        let db = observed("db", old, Some(old), false);
        let web = observed("web", current, Some(profile), false);
        graph
            .compare_rows(&spec, BTreeMap::from([db, web]))
            .unwrap();
        let plan = json!(graph);
        assert!(plan.get("blocking_hosts").is_none());
        assert!(plan.get("blocked_roots").is_none());
        assert_eq!(
            plan["root_changes"],
            json!({
                "web": {"db": "change_required", "web": "profile_drift"}
            })
        );
        let system = &plan["targets"][4]["nixos"];
        assert_eq!(system["comparison"]["change"], "profile_drift");
        assert_eq!(system["comparison"]["desired_matches"], expected);
    }

    let db = ("db".into(), ("db".into(), Reading::Unavailable));
    graph
        .compare_rows(
            &spec,
            BTreeMap::from([db, observed("web", generation, None, true)]),
        )
        .unwrap();
    let plan = json!(graph);
    assert!(plan.get("root_changes").is_none());
    assert_eq!(plan["blocking_hosts"], json!(["db", "web"]));
    assert_eq!(plan["blocked_roots"], json!({"web": ["db", "web"]}));
    let nodes = &plan["targets"];
    assert_eq!(
        nodes[0]["nixos"]["comparison"]["unavailable_reason"],
        "host_unavailable"
    );
    let web = &nodes[4]["nixos"];
    assert_eq!(web["comparison"]["unavailable_reason"], "missing_profile");
    assert!(web["comparison"].get("desired_matches").is_none());
    assert_eq!(web["comparison"]["current"], generation);
    assert_eq!(web["transition"], "missing_dispatcher");
}
