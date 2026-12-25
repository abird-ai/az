//! Serial execution of the selected DAG. Facts are invocation-local, never a saved approval.

mod artifact;
mod host;
mod terraform;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde::Serialize;
use serde_json::Value;

use super::flake::{Flake, NixPackage};
use super::manifest::{DeploymentSpec, Implementation, OutputType};
use super::{Authority, Graph, Node};

pub(super) type Values = BTreeMap<String, Value>;

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Mode {
    Plan,
    Status,
    Run,
    Deploy,
}

#[derive(Clone, Copy, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Outcome {
    Current,
    Changed,
    Planned,
    Drift,
    Unobserved,
    Waiting,
    NeedsGrant,
    NotReady,
    CheckFailed,
    Unconfirmed,
    NotAttempted,
}

// Only this coordinator calls commit. A driver owns its prepared plan, state
// locks and private inputs until all consumers have finished.
trait Driver {
    fn assess(&mut self, inputs: &Values) -> Result<Option<Values>>;
    fn commit(&mut self) -> Result<()>;
    fn verify(&mut self) -> Result<Values>;
}

struct Owner<'a> {
    order: usize,
    driver: Box<dyn Driver + 'a>,
    outputs: Option<Values>,
}

impl OutputType {
    fn accepts(self, value: &Value) -> bool {
        match self {
            Self::String => value.is_string(),
            Self::Path => value.as_str().is_some_and(|p| Path::new(p).is_absolute()),
            Self::Number => value.is_number(),
            Self::Bool => value.is_boolean(),
        }
    }
}

// A current intermediary can still be using a stale input. Check each hard
// ancestor once per pass, in the original graph order, never following "after".
fn prerequisites<'a>(
    spec: &'a DeploymentSpec,
    id: &str,
    owners: &BTreeMap<&str, Owner<'_>>,
) -> Vec<&'a str> {
    let mut ordered = BTreeSet::new();
    let mut pending = vec![id];
    while let Some(target) = pending.pop() {
        for dep in spec.targets[target].hard_edges().map(String::as_str) {
            if ordered.insert((owners[dep].order, dep)) {
                pending.push(dep);
            }
        }
    }
    ordered.into_iter().map(|(_, id)| id).collect()
}

fn bind(node: &Node<'_>, owners: &BTreeMap<&str, Owner<'_>>) -> Result<Values> {
    node.inputs
        .iter()
        .map(|(&key, input)| {
            let value = owners[input.from]
                .outputs
                .as_ref()
                .and_then(|values| values.get(input.output))
                .with_context(|| {
                    format!("missing verified output {}.{}", input.from, input.output)
                })?;
            ensure!(
                input.kind.accepts(value),
                "wrong type for {}.{}",
                input.from,
                input.output
            );
            Ok((key.to_owned(), value.clone()))
        })
        .collect()
}

fn revalidate(deps: &[&str], owners: &mut BTreeMap<&str, Owner<'_>>) -> Result<()> {
    for id in deps {
        let owner = owners.get_mut(*id).expect("selected prerequisite");
        let fresh = owner
            .driver
            .verify()
            .with_context(|| format!("{id}: cannot confirm prerequisite"))?;
        ensure!(
            Some(&fresh) == owner.outputs.as_ref(),
            "{id}: stale producer outputs; replan"
        );
    }
    Ok(())
}

pub(super) fn execute<'a>(
    spec: &'a DeploymentSpec,
    graph: &mut Graph<'a>,
    source: Option<&Flake<'_>>,
    nix: &Path,
    mode: Mode,
) -> Result<()> {
    let mut owners = BTreeMap::new();
    let mut directories = BTreeSet::new();
    // Resolve capabilities and acquire all local root locks before the first
    // mutation. Never discover tools for targets outside the selection.
    for (order, node) in graph.targets.iter_mut().enumerate() {
        // Record the stopping point even if preflight fails before any assessment.
        node.outcome = Some(Outcome::CheckFailed);
        let id = node.id;
        let target = &spec.targets[id];
        let driver: Box<dyn Driver + '_> = match &target.implementation {
            Implementation::Terraform(root) => {
                ensure!(
                    mode != Mode::Deploy
                        || node.selection == "root"
                        || node.authority != Authority::Granted,
                    "{id}: deploy cannot apply upstream infrastructure; use run"
                );
                let path = root
                    .directory
                    .canonicalize()
                    .with_context(|| format!("{id}: Terraform root"))?;
                ensure!(
                    directories.insert(path.clone()),
                    "{id}: duplicate Terraform directory"
                );
                Box::new(terraform::Project::new(root, path, &target.outputs)?)
            }
            Implementation::Artifact {
                package, output, ..
            } => {
                ensure!(
                    target.bindings().next().is_none(),
                    "{id}: Nix package inputs must be pinned before evaluation"
                );
                Box::new(artifact::Package::new(
                    &spec.base,
                    nix,
                    NixPackage::new(package, output.as_deref(), &target.outputs)?,
                )?)
            }
            Implementation::Nixos {
                configuration,
                connection,
            } => {
                ensure!(
                    target.outputs.is_empty()
                        && node.inputs.keys().all(|&k| k == "connection.host"),
                    "{id}: only connection.host may be resolved at runtime for NixOS"
                );
                Box::new(host::Host::new(
                    node,
                    configuration,
                    connection,
                    spec,
                    source,
                    nix,
                    mode,
                )?)
            }
        };
        node.outcome = None;
        owners.insert(
            id,
            Owner {
                order,
                driver,
                outputs: None,
            },
        );
    }

    for node in &mut graph.targets {
        let id = node.id;
        let target = &spec.targets[id];
        node.waiting_for = target
            .hard_edges()
            .map(String::as_str)
            .filter(|dep| owners[dep].outputs.is_none())
            .collect();
        if !node.waiting_for.is_empty() {
            node.outcome = Some(Outcome::Waiting);
            continue;
        }
        node.outcome = Some(Outcome::CheckFailed);
        let deps = prerequisites(spec, id, &owners);
        revalidate(&deps, &mut owners)?;
        let inputs = bind(node, &owners)?;
        eprintln!("{id}: checking {}", node.kind);
        let current = owners
            .get_mut(id)
            .unwrap()
            .driver
            .assess(&inputs)
            .with_context(|| format!("{id}: assess {}", node.kind))?;
        let (outputs, outcome) = if let Some(values) = current {
            (values, Outcome::Current)
        } else if mode == Mode::Status {
            node.outcome = Some(Outcome::Drift);
            continue;
        } else if mode == Mode::Plan {
            node.outcome = Some(if node.kind == "nixos" {
                Outcome::Unobserved
            } else {
                Outcome::Planned
            });
            continue;
        } else if node.authority != Authority::Granted {
            node.outcome = Some(Outcome::NeedsGrant);
            continue;
        } else {
            // An upstream change invalidates even a previously prepared plan.
            revalidate(&deps, &mut owners)?;
            let owner = owners.get_mut(id).unwrap();
            eprintln!("{id}: {}", node.operation);
            // Once commit starts, an error does not prove the mutation was rejected.
            node.outcome = Some(Outcome::Unconfirmed);
            owner.driver.commit().with_context(|| {
                format!(
                    "{id}: {} failed or unconfirmed; inspect before retry",
                    node.operation
                )
            })?;
            let values = owner
                .driver
                .verify()
                .with_context(|| format!("{id}: change not verified; inspect before retry"))?;
            (values, Outcome::Changed)
        };
        for (name, kind) in &target.outputs {
            ensure!(
                outputs.get(name).is_some_and(|v| kind.accepts(v)),
                "{id}: missing or invalid declared output {name}"
            );
        }
        if let Implementation::Terraform(root) = &target.implementation
            && let Some(name) = &root.readiness
            && outputs[name] != true
        {
            node.outcome = Some(Outcome::NotReady);
            continue;
        }
        node.outcome = Some(outcome);
        owners.get_mut(id).unwrap().outputs = Some(outputs);
    }
    Ok(())
}

fn program(name: &str) -> Result<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let key = format!("AZ_{}", name.to_ascii_uppercase());
    let executable = |path: &Path| {
        path.is_absolute()
            && path
                .metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    // The native transport and nix copy both use the ssh on PATH.
    if name != "ssh"
        && let Some(path) = std::env::var_os(&key)
    {
        let path = PathBuf::from(path);
        ensure!(
            executable(&path),
            "{key} must point to an absolute executable"
        );
        return Ok(path);
    }
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|dir| dir.join(name))
        .find(|path| executable(path))
        .with_context(|| format!("selected target requires {name} on PATH"))
}
