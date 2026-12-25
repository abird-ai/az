//! Deployment selection and ordering are pure; only explicit actions use drivers.

mod commands;
mod execution;
mod flake;
mod manifest;
mod status;

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;

pub use commands::dispatch;
use manifest::{DeploymentSpec, Implementation, OutputType};

use super::deploy::GenerationChange;
use super::inventory::{DeployMode, Host};
use super::preparation::select_inventory;
use super::selection::validate_dependency_policies;

/// Redacted graph attached to a local driver error, never driver inputs or outputs.
#[derive(Debug)]
pub struct PartialExecution(pub serde_json::Value);

impl std::fmt::Display for PartialExecution {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("local execution stopped")
    }
}

#[derive(Serialize)]
struct Graph<'a> {
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    inspection_only: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    nix_only: bool,
    roots: BTreeSet<&'a str>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    blocking_hosts: BTreeSet<&'a str>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    blocked_roots: DependencyLinks<'a>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    root_changes: BTreeMap<&'a str, BTreeMap<&'a str, GenerationChange>>,
    targets: Vec<Node<'a>>,
}

#[derive(Clone, Copy)]
struct OutputFilter<'a> {
    producer: &'a str,
    names: &'a BTreeSet<&'a str>,
    readiness: bool,
}

impl OutputFilter<'_> {
    // Readiness gates every hard dependent, even without a value binding.
    fn follows(self, producer: &str, output: Option<&str>) -> bool {
        self.readiness
            || producer != self.producer
            || output.is_some_and(|name| self.names.contains(name))
    }

    fn includes(self, producer: &str, output: &str) -> bool {
        producer != self.producer || self.names.contains(output)
    }
}

// Preserve the original single-output field in both trace formats.
fn serialize_outputs<S: serde::Serializer>(
    names: &BTreeSet<&str>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    use serde::ser::SerializeMap;
    let mut fields = serializer.serialize_map(None)?;
    match names.len() {
        0 => {}
        1 => fields.serialize_entry("from_output", &names.first())?,
        _ => fields.serialize_entry("from_outputs", names)?,
    }
    fields.end()
}

#[derive(Serialize)]
struct SelectionReason<'a> {
    inspection_only: bool,
    target: &'a str,
    #[serde(flatten, serialize_with = "serialize_outputs")]
    from_outputs: BTreeSet<&'a str>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    by_output: DependencyLinks<'a>,
    roots: BTreeSet<&'a str>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    check_only: BTreeSet<&'a str>,
    dependencies: DependencyLinks<'a>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    requires: DependencyLinks<'a>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    readiness_outputs: BTreeMap<&'a str, &'a str>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    inputs: InputLinks<'a>,
}

impl<'a> Graph<'a> {
    fn why(
        &self,
        spec: &'a DeploymentSpec,
        id: &str,
        from_outputs: BTreeSet<&'a str>,
    ) -> Result<SelectionReason<'a>> {
        let mut nodes = self.targets.iter();
        let target = nodes
            .find(|node| node.id == id)
            .with_context(|| format!("{id}: target is not in the selected graph"))?;
        let filter = spec.output_filter(target.id, &from_outputs)?;

        // Dependencies precede consumers. Keep only direct links reaching the
        // requested ID, including all branches of a shared dependency.
        let mut dependencies = BTreeMap::new();
        let mut check_only = BTreeSet::new();
        let mut inputs = InputLinks::new();
        for node in nodes {
            let via: BTreeSet<_> = spec.targets[node.id]
                .hard_edges_with_outputs()
                .filter(|(dep, output)| filter.is_none_or(|f| f.follows(dep, *output)))
                .map(|(dep, _)| dep.as_str())
                .filter(|&dep| dep == target.id || dependencies.contains_key(dep))
                .collect();
            if via.is_empty() {
                continue;
            }
            if node.authority == Authority::Imported {
                check_only.insert(node.id);
            }
            for (&name, &input) in &node.inputs {
                if via.contains(input.from)
                    && filter.is_none_or(|f| f.includes(input.from, input.output))
                {
                    inputs.entry(node.id).or_default().insert(name, input);
                }
            }
            dependencies.insert(node.id, via);
        }
        // An unused output has no path, even if its producer is imported.
        if !dependencies.is_empty() && target.authority == Authority::Imported {
            check_only.insert(target.id);
        }
        let roots: BTreeSet<_> = self
            .roots
            .iter()
            .copied()
            .filter(|&root| {
                (root == target.id && filter.is_none()) || dependencies.contains_key(root)
            })
            .collect();
        let readiness_outputs = spec.traced_readiness(&dependencies, filter);
        let mut by_output = DependencyLinks::new();
        if from_outputs.len() > 1 {
            for &name in &from_outputs {
                by_output.entry(name).or_default();
            }
            if !inputs.is_empty() {
                self.visit_with_roots(spec, |node, needed_by| {
                    let Some(reads) = inputs.get(node.id) else {
                        return;
                    };
                    for input in reads.values().filter(|input| input.from == target.id) {
                        by_output
                            .entry(input.output)
                            .or_default()
                            .extend(&needed_by);
                    }
                });
            }
            // An included readiness gate applies to every root on the combined trace.
            if let Some(&gate) = readiness_outputs.get(target.id) {
                by_output.insert(gate, roots.clone());
            }
        }
        Ok(SelectionReason {
            inspection_only: true,
            target: target.id,
            roots,
            check_only,
            requires: spec.traced_requires(&dependencies, filter),
            readiness_outputs,
            from_outputs,
            by_output,
            dependencies,
            inputs,
        })
    }

    fn visit_with_roots(
        &self,
        spec: &'a DeploymentSpec,
        mut visit: impl FnMut(&Node<'a>, BTreeSet<&'a str>),
    ) {
        // Walk consumers first. Pass roots through every hard edge, not just waits.
        let mut affected = DependencyLinks::new();
        for node in self.targets.iter().rev() {
            let mut roots = affected.remove(node.id).unwrap_or_default();
            if self.roots.contains(node.id) {
                roots.insert(node.id);
            }
            for dep in spec.targets[node.id].hard_edges() {
                affected.entry(dep).or_default().extend(&roots);
            }
            visit(node, roots);
        }
    }

    fn trace_blockers(&mut self, spec: &'a DeploymentSpec, blocks: impl Fn(&Node<'a>) -> bool) {
        // Each predecessor is already classified. Keep direct links so callers
        // can follow the chain without replacing a target's own observations.
        let mut blocked = BTreeSet::new();
        for node in &mut self.targets {
            if matches!(node.outcome, None | Some(execution::Outcome::NotAttempted)) {
                node.waiting_for = spec.targets[node.id]
                    .hard_edges()
                    .map(String::as_str)
                    .filter(|dep| blocked.contains(dep))
                    .collect();
            }
            if blocks(node) || !node.waiting_for.is_empty() {
                blocked.insert(node.id);
            }
        }
    }

    fn summarize_blockers(&mut self) {
        let mut blockers = DependencyLinks::new();
        for node in &self.targets {
            let mut causes = BTreeSet::new();
            // Only a saved host observation can block its own root directly.
            if self.blocking_hosts.contains(node.id) {
                causes.insert(node.id);
            }
            for &dep in &node.waiting_for {
                // A wait ends at the producer unless it is itself waiting.
                if let Some(upstream) = blockers.get(dep) {
                    causes.extend(upstream.iter().copied());
                } else {
                    causes.insert(dep);
                }
            }
            if !causes.is_empty() {
                blockers.insert(node.id, causes);
            }
        }
        blockers.retain(|id, _| self.roots.contains(id));
        self.blocked_roots = blockers;
    }
}

#[derive(Serialize)]
struct Impact<'a> {
    inspection_only: bool,
    roots: BTreeSet<&'a str>,
    #[serde(flatten, serialize_with = "serialize_outputs")]
    from_outputs: BTreeSet<&'a str>,
    // Producer -> all affected targets, including other selected producers.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    by_root: DependencyLinks<'a>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    by_output: DependencyLinks<'a>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    affected_project_roots: BTreeSet<&'a str>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    affected_stack_roots: DependencyLinks<'a>,
    // A selected producer can also be downstream of another producer.
    // Keep those links for entry points and DOT, outside the consumer report.
    #[serde(skip)]
    producer_links: DependencyLinks<'a>,
    // Consumer -> direct predecessors on a path from a root.
    consumers: DependencyLinks<'a>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    requires: DependencyLinks<'a>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    readiness_outputs: BTreeMap<&'a str, &'a str>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    selectors: BTreeMap<&'a str, Selectors>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    inputs: InputLinks<'a>,
}

#[derive(Clone, Copy, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Authority {
    Imported,
    NotGranted,
    Granted,
}

impl Authority {
    fn label(self) -> &'static str {
        match self {
            Self::Imported => "check only (outside scope)",
            Self::NotGranted => "not granted",
            Self::Granted => "granted for this invocation",
        }
    }
}

#[derive(Serialize)]
struct Node<'a> {
    id: &'a str,
    #[serde(skip)]
    wave: usize,
    #[serde(rename = "type")]
    kind: &'static str,
    selection: &'static str,
    operation: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    rollback_of: Option<String>,
    authority: Authority,
    #[serde(skip_serializing_if = "Option::is_none")]
    details: Option<Details<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    outcome: Option<execution::Outcome>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    unplanned: bool,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    waiting_for: BTreeSet<&'a str>,
    requires: &'a BTreeSet<String>,
    after: Vec<&'a str>,
    inputs: BTreeMap<&'a str, Input<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    nixos: Option<flake::SystemPlan<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    artifact: Option<flake::ArtifactPlan<'a>>,
}

// Selection and declarations only, never backend settings or observed values.
#[derive(Serialize)]
struct Details<'a> {
    wave: usize,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    wave_set_by: BTreeMap<&'a str, &'static str>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    check_only: BTreeSet<&'a str>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    required_by_roots: BTreeSet<&'a str>,
    #[serde(flatten)]
    names: BTreeMap<&'static str, &'a str>,
    #[serde(flatten)]
    selectors: Selectors,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    declared_outputs: &'a BTreeMap<String, OutputType>,
    #[serde(skip_serializing_if = "Option::is_none")]
    readiness_output: Option<&'a str>,
}

#[derive(Serialize)]
struct Selectors {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    services: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    resources: Vec<String>,
}

impl manifest::Target {
    fn readiness_output(&self) -> Option<&str> {
        match &self.implementation {
            Implementation::Terraform(root) => root.readiness.as_deref(),
            _ => None,
        }
    }

    fn selectors(&self, id: &str) -> Selectors {
        Selectors {
            services: selector_ids(id, &self.services).collect(),
            resources: selector_ids(id, &self.resources).collect(),
        }
    }
}

type DependencyLinks<'a> = BTreeMap<&'a str, BTreeSet<&'a str>>;
type InputLinks<'a> = BTreeMap<&'a str, BTreeMap<&'a str, Input<'a>>>;

#[derive(Clone, Copy, Serialize)]
struct Input<'a> {
    from: &'a str,
    output: &'a str,
    #[serde(rename = "type")]
    kind: OutputType,
}

fn scope(id: &str) -> Option<&str> {
    id.split_once('/').map(|(scope, _)| scope)
}

fn selector_ids(target: &str, labels: &BTreeSet<String>) -> impl Iterator<Item = String> {
    let scope = scope(target);
    labels.iter().map(move |label| match scope {
        Some(scope) => format!("{scope}/{label}"),
        None => label.clone(),
    })
}

fn skipped(host: &Host) -> bool {
    host.skip || host.deploy == DeployMode::Skip
}

impl DeploymentSpec {
    fn typed_inputs<'a>(
        &'a self,
        target: &'a manifest::Target,
    ) -> impl Iterator<Item = (&'a str, Input<'a>)> {
        target.bindings().map(|(key, binding)| {
            let input = Input {
                from: &binding.from,
                output: &binding.output,
                kind: self.targets[&binding.from].outputs[&binding.output],
            };
            (key, input)
        })
    }

    fn graph<'a>(
        &'a self,
        requested: &'a [String],
        stack: Option<&str>,
        grants: &[String],
    ) -> Result<Graph<'a>> {
        ensure!(
            !self.inspection_only || grants.is_empty(),
            "inspection-only projection cannot grant authority"
        );
        let mut allowed_hosts = None;
        let roots: BTreeSet<_> = if let Some(stack) = stack {
            let Some(roots) = self.stacks.get(stack) else {
                bail!("unknown stack {stack}");
            };
            roots.iter().map(String::as_str).collect()
        } else if !requested.is_empty() {
            requested.iter().map(String::as_str).collect()
        } else if let Some(inventory) = &self.inventory {
            let selection = select_inventory(inventory, &Default::default())?;
            allowed_hosts = Some(selection.ordered.into_iter().collect::<BTreeSet<_>>());
            selection
                .direct
                .iter()
                .filter_map(|id| inventory.hosts.get_key_value(id))
                .filter(|(_, host)| !skipped(host))
                .map(|(id, _)| id.as_str())
                .collect()
        } else {
            self.roots.iter().map(String::as_str).collect()
        };
        ensure!(
            !roots.is_empty(),
            "no deployment roots; select --target or declare roots"
        );
        for &root in &roots {
            ensure!(self.targets.contains_key(root), "unknown target {root}");
        }

        let (local, selected) = self.select(&roots);
        if let Some(inventory) = &self.inventory {
            if let Some(allowed) = allowed_hosts {
                // Hard edges must not silently undo host or group exclusions.
                for &id in &selected {
                    ensure!(
                        allowed.contains(id),
                        "required host {id} is excluded by host selection"
                    );
                }
            } else {
                // Explicit graph IDs are literal, never patterns (even a host named "all").
                for &id in &roots {
                    ensure!(
                        !skipped(&inventory.hosts[id]),
                        "cannot select skipped host {id}"
                    );
                }
                validate_dependency_policies(inventory, &selected)?;
            }
        }
        // Grants constrain an already resolved selection. They must never expand it.
        let mut allowed = BTreeSet::new();
        let mut rollback = None;
        for grant in grants {
            let (action, id) = grant
                .split_once(':')
                .context("expected --allow OPERATION:ID")?;
            let id = if action == "rollback" {
                let (host, run) = id.rsplit_once(':').context("expected rollback:ID:RUN")?;
                ensure!(
                    grants.len() == 1
                        && requested.len() == 1
                        && requested[0] == host
                        && run.len() == 32
                        && run.bytes().all(|b| b.is_ascii_hexdigit()),
                    "rollback requires one exact host selection and a single rollback:ID:RUN grant"
                );
                rollback = Some((host, run));
                host
            } else {
                id
            };
            ensure!(
                selected.contains(id),
                "{id}: grant is outside the selection"
            );
            ensure!(
                local.contains(id),
                "{id}: imported target is check-only; select it independently in its own scope"
            );
            ensure!(
                self.targets[id].operation() == action
                    || (action == "rollback" && self.targets[id].configuration().is_some()),
                "{id}: expected {} grant",
                self.targets[id].operation()
            );
            ensure!(allowed.insert(id), "duplicate grant for {id}");
        }
        let order = self.order(&selected)?;
        let mut targets = Vec::with_capacity(order.len());
        for (id, wave) in order {
            let target = &self.targets[id];
            let rollback_of = rollback
                .filter(|(host, _)| *host == id)
                .map(|(_, run)| run.to_owned());
            targets.push(Node {
                id,
                wave,
                kind: target.kind(),
                operation: if rollback_of.is_some() {
                    "rollback"
                } else {
                    target.operation()
                },
                rollback_of,
                details: None,
                outcome: None,
                unplanned: false,
                waiting_for: BTreeSet::new(),
                authority: if allowed.contains(id) {
                    Authority::Granted
                } else if local.contains(id) {
                    Authority::NotGranted
                } else {
                    Authority::Imported
                },
                selection: if roots.contains(id) {
                    "root"
                } else if local.contains(id) {
                    "dependency"
                } else {
                    "check_only"
                },
                requires: &target.requires,
                nixos: None,
                artifact: None,
                after: target
                    .after
                    .iter()
                    .map(String::as_str)
                    .filter(|dep| selected.contains(dep))
                    .collect(),
                inputs: self.typed_inputs(target).collect(),
            });
        }
        Ok(Graph {
            inspection_only: self.inspection_only,
            nix_only: false,
            roots,
            blocking_hosts: BTreeSet::new(),
            blocked_roots: DependencyLinks::new(),
            root_changes: BTreeMap::new(),
            targets,
        })
    }

    fn output_filter<'a>(
        &self,
        id: &'a str,
        names: &'a BTreeSet<&'a str>,
    ) -> Result<Option<OutputFilter<'a>>> {
        if names.is_empty() {
            return Ok(None);
        }
        let producer = &self.targets[id];
        for &name in names {
            ensure!(
                producer.outputs.contains_key(name),
                "{id}: no declared output {name}"
            );
        }
        Ok(Some(OutputFilter {
            producer: id,
            names,
            readiness: producer
                .readiness_output()
                .is_some_and(|name| names.contains(name)),
        }))
    }

    fn traced_requires<'a>(
        &self,
        links: &DependencyLinks<'a>,
        filter: Option<OutputFilter<'_>>,
    ) -> DependencyLinks<'a> {
        let mut requires = DependencyLinks::new();
        for (&id, via) in links {
            let declared = &self.targets[id].requires;
            for &dep in via {
                // A matching input may have kept the same link in an output trace.
                if declared.contains(dep) && filter.is_none_or(|f| f.follows(dep, None)) {
                    requires.entry(id).or_default().insert(dep);
                }
            }
        }
        requires
    }

    fn traced_readiness<'a>(
        &'a self,
        links: &DependencyLinks<'a>,
        filter: Option<OutputFilter<'_>>,
    ) -> BTreeMap<&'a str, &'a str> {
        links
            .values()
            .flatten()
            .filter_map(|&id| {
                let name = self.targets[id].readiness_output()?;
                filter
                    .is_none_or(|f| f.includes(id, name))
                    .then_some((id, name))
            })
            .collect()
    }

    fn impact<'a>(
        &'a self,
        roots: BTreeSet<&'a str>,
        from_outputs: BTreeSet<&'a str>,
    ) -> Result<Impact<'a>> {
        ensure!(
            from_outputs.is_empty() || roots.len() == 1,
            "--from-output requires exactly one producer"
        );
        let filter = match roots.first() {
            Some(id) => self.output_filter(id, &from_outputs)?,
            None => None,
        };

        let mut downstream: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        let mut readers: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for (id, target) in &self.targets {
            for (dep, output) in target.hard_edges_with_outputs() {
                if filter.is_none_or(|f| f.follows(dep, output)) {
                    downstream.entry(dep).or_default().push(id);
                }
                if from_outputs.len() > 1
                    && roots.contains(dep.as_str())
                    && let Some(name) = output
                    && from_outputs.contains(name)
                {
                    readers.entry(name).or_default().push(id);
                }
            }
        }

        // Traverse through other roots, but keep them out of the combined consumer view.
        let mut producer_links = DependencyLinks::new();
        let mut consumers = DependencyLinks::new();
        let mut trace = |root: &'a str, first: Option<&Vec<&'a str>>| {
            let mut affected = BTreeSet::new();
            let mut pending = vec![(root, first)];
            while let Some((producer, next)) = pending.pop() {
                for &id in next.into_iter().flatten() {
                    let links = if roots.contains(id) {
                        &mut producer_links
                    } else {
                        &mut consumers
                    };
                    links.entry(id).or_default().insert(producer);
                    if id != root && affected.insert(id) {
                        pending.push((id, downstream.get(id)));
                    }
                }
            }
            affected
        };
        let mut by_root = DependencyLinks::new();
        let mut by_output = DependencyLinks::new();
        for &root in &roots {
            let all = downstream.get(root);
            if from_outputs.len() > 1 {
                // Only the first hop differs. Readiness gates all hard dependents.
                let readiness = self.targets[root].readiness_output();
                for &name in &from_outputs {
                    let first = if Some(name) == readiness {
                        all
                    } else {
                        readers.get(name)
                    };
                    by_output.insert(name, trace(root, first));
                }
            } else {
                let affected = trace(root, all);
                if roots.len() > 1 {
                    by_root.insert(root, affected);
                }
            }
        }
        let mut inputs = InputLinks::new();
        let mut selectors = BTreeMap::new();
        for (&id, via) in &consumers {
            let target = &self.targets[id];
            if !target.services.is_empty() || !target.resources.is_empty() {
                selectors.insert(id, target.selectors(id));
            }
            for (key, input) in self.typed_inputs(target) {
                if via.contains(input.from)
                    && filter.is_none_or(|f| f.includes(input.from, input.output))
                {
                    inputs.entry(id).or_default().insert(key, input);
                }
            }
        }
        let affected_roots = |declared: &'a BTreeSet<String>| {
            declared
                .iter()
                .map(String::as_str)
                .filter(|id| consumers.contains_key(id) || producer_links.contains_key(id))
                .collect::<BTreeSet<_>>()
        };
        let affected_stack_roots = self
            .stacks
            .iter()
            .filter_map(|(stack, declared)| {
                let ids = affected_roots(declared);
                (!ids.is_empty()).then_some((stack.as_str(), ids))
            })
            .collect();
        Ok(Impact {
            inspection_only: true,
            roots,
            by_root,
            by_output,
            affected_project_roots: affected_roots(&self.roots),
            affected_stack_roots,
            producer_links,
            requires: self.traced_requires(&consumers, filter),
            readiness_outputs: self.traced_readiness(&consumers, filter),
            from_outputs,
            consumers,
            selectors,
            inputs,
        })
    }

    fn select<'a>(&'a self, roots: &BTreeSet<&'a str>) -> (BTreeSet<&'a str>, BTreeSet<&'a str>) {
        // Traverse within each requested scope first. Imports and their dependencies
        // are check-only unless independently reached from a root in their own scope.
        let mut local = BTreeSet::new();
        let mut imports = Vec::new();
        let mut pending: Vec<_> = roots.iter().copied().collect();
        while let Some(id) = pending.pop() {
            if local.insert(id) {
                for dep in self.targets[id].hard_edges() {
                    if scope(id) == scope(dep) {
                        pending.push(dep);
                    } else {
                        imports.push(dep.as_str());
                    }
                }
            }
        }
        let mut selected = local.clone();
        while let Some(id) = imports.pop() {
            if selected.insert(id) {
                imports.extend(self.targets[id].hard_edges().map(String::as_str));
            }
        }

        (local, selected)
    }

    fn order<'a>(&'a self, selected: &BTreeSet<&'a str>) -> Result<Vec<(&'a str, usize)>> {
        // Only now may ordering edges participate. Count each predecessor once,
        // even if it supplies several outputs and is also explicitly required.
        let predecessors = |id: &str| {
            let target = &self.targets[id];
            target.hard_edges().chain(&target.after).map(String::as_str)
        };
        let mut dependents: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        let mut remaining = BTreeMap::new();
        let mut ready = BTreeSet::new();
        for &id in selected {
            let predecessors: BTreeSet<_> = predecessors(id)
                .filter(|dep| selected.contains(dep))
                .collect();
            if predecessors.is_empty() {
                ready.insert(id);
            } else {
                remaining.insert(id, predecessors.len());
                for dep in predecessors {
                    dependents.entry(dep).or_default().push(id);
                }
            }
        }
        let mut ordered = Vec::with_capacity(selected.len());
        let mut wave = 0;
        // Keep a stable barrier between dependency waves, even with one worker.
        while !ready.is_empty() {
            wave += 1;
            for id in std::mem::take(&mut ready) {
                ordered.push((id, wave));
                for &dependent in dependents.get(id).into_iter().flatten() {
                    let count = remaining.get_mut(dependent).expect("registered dependent");
                    *count -= 1;
                    if *count == 0 {
                        ready.insert(dependent);
                    }
                }
            }
        }
        if ordered.len() != selected.len() {
            // Every blocked target still has a blocked predecessor. The first
            // repeat closes a cycle; any earlier steps merely depend on it.
            remaining.retain(|_, count| *count > 0);
            let blocked: Vec<_> = remaining.keys().copied().collect();
            let mut id = blocked[0];
            let mut path = Vec::new();
            let mut seen = BTreeMap::new();
            loop {
                let first = seen.insert(id, path.len());
                path.push(id);
                if let Some(start) = first {
                    bail!(
                        "dependency cycle blocks: {}; cycle: {}",
                        blocked.join(", "),
                        path[start..].join(" -> ")
                    );
                }
                id = predecessors(id)
                    .find(|dep| remaining.contains_key(dep))
                    .expect("blocked target has a blocked predecessor");
            }
        }
        Ok(ordered)
    }
}
