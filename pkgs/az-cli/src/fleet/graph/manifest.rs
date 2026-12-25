//! Standalone and flake declarations lower to one graph with exact, scope-qualified IDs.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::marker::PhantomData;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};

use crate::fleet::inventory::{Host, Inventory};

type Names<T> = BTreeMap<String, T>;

// A normal JSON map silently keeps the last owner of a duplicate name.
fn unique<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Names<T>, D::Error> {
    struct Unique<T>(PhantomData<T>);
    impl<'de, T: Deserialize<'de>> Visitor<'de> for Unique<T> {
        type Value = Names<T>;

        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("a map of unique names")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut names = Names::new();
            while let Some(name) = map.next_key::<String>()? {
                if names.contains_key(&name) {
                    return Err(de::Error::custom(format!("duplicate name {name}")));
                }
                names.insert(name, map.next_value()?);
            }
            Ok(names)
        }
    }
    d.deserialize_map(Unique(PhantomData))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: u32,
    #[serde(default, rename = "inspectionOnly")]
    inspection_only: bool,
    #[serde(default)]
    roots: BTreeSet<String>,
    #[serde(default, deserialize_with = "unique")]
    targets: Names<Target>,
    #[serde(default, deserialize_with = "unique")]
    stacks: Names<Stack>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Stack {
    #[serde(default)]
    roots: BTreeSet<String>,
    #[serde(deserialize_with = "unique")]
    targets: Names<Target>,
}

#[derive(Deserialize)]
pub(super) struct Target {
    #[serde(default)]
    pub categories: BTreeSet<String>,
    #[serde(default)]
    pub requires: BTreeSet<String>,
    #[serde(default)]
    pub after: BTreeSet<String>,
    #[serde(default, deserialize_with = "unique")]
    inputs: Names<Binding>,
    #[serde(default, deserialize_with = "unique")]
    pub outputs: Names<OutputType>,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub resources: BTreeSet<String>,
    #[serde(default)]
    pub services: BTreeSet<String>,
    #[serde(flatten)]
    pub implementation: Implementation,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
pub(super) enum Implementation {
    Terraform(TerraformRoot),
    Nixos {
        configuration: String,
        connection: Connection,
    },
    Artifact {
        builder: Builder,
        package: String,
        output: Option<String>,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TerraformRoot {
    pub directory: PathBuf,
    #[serde(default)]
    pub engine: Engine,
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub var_files: Vec<PathBuf>,
    #[serde(default)]
    pub backend_config: Vec<PathBuf>,
    #[serde(default)]
    pub readiness: Option<String>,
}

impl TerraformRoot {
    pub fn workspace(&self) -> &str {
        self.workspace.as_deref().unwrap_or("default")
    }
}

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Engine {
    #[default]
    Tofu,
    Terraform,
}

impl Engine {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tofu => "tofu",
            Self::Terraform => "terraform",
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Builder {
    Nix,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Connection {
    pub host: Address,
    pub user: Option<String>,
    pub port: Option<u16>,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(super) enum Address {
    Literal(String),
    Output(Binding),
}

#[derive(Clone, Copy, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub(super) enum OutputType {
    String,
    Number,
    Bool,
    Path,
}

impl fmt::Display for OutputType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::String => "string",
            Self::Number => "number",
            Self::Bool => "bool",
            Self::Path => "path",
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Binding {
    pub from: String,
    pub output: String,
    #[serde(rename = "type")]
    kind: Option<OutputType>,
}

pub(super) struct DeploymentSpec {
    pub base: PathBuf,
    pub inspection_only: bool,
    pub roots: BTreeSet<String>,
    pub stacks: Names<BTreeSet<String>>,
    pub targets: Names<Target>,
    pub inventory: Option<Box<Inventory>>,
}

fn name(value: &str) -> Result<()> {
    ensure!(
        value
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)),
        "invalid deployment name {value:?}"
    );
    Ok(())
}

impl Target {
    fn from_host(id: &str, host: &Host) -> Self {
        Self {
            categories: BTreeSet::new(),
            provider: None,
            resources: BTreeSet::new(),
            services: BTreeSet::new(),
            requires: host.deps.iter().chain(&host.parent).cloned().collect(),
            after: host.after.iter().cloned().collect(),
            inputs: Names::new(),
            outputs: Names::new(),
            implementation: Implementation::Nixos {
                configuration: id.to_owned(),
                connection: Connection {
                    host: Address::Literal(host.target.clone().unwrap_or_else(|| id.to_owned())),
                    user: host.user.clone(),
                    port: host.port,
                },
            },
        }
    }

    pub fn configuration(&self) -> Option<&str> {
        match &self.implementation {
            Implementation::Nixos { configuration, .. } => Some(configuration),
            _ => None,
        }
    }

    pub fn operation(&self) -> &'static str {
        match self.implementation {
            Implementation::Terraform(_) => "apply",
            Implementation::Nixos { .. } => "activate",
            Implementation::Artifact { .. } => "build",
        }
    }

    pub fn kind(&self) -> &'static str {
        match self.implementation {
            Implementation::Terraform(_) => "terraform",
            Implementation::Nixos { .. } => "nixos",
            Implementation::Artifact { .. } => "artifact",
        }
    }

    pub fn check_nixos_bindings(&self, id: &str) -> Result<()> {
        ensure!(
            self.outputs.is_empty(),
            "{id}: NixOS targets cannot export runtime outputs"
        );
        // The dedicated connection.host binding is separate from inputs.
        ensure!(
            self.inputs.is_empty(),
            "{id}: only connection.host may be resolved at runtime for NixOS"
        );
        Ok(())
    }

    pub fn bindings(&self) -> impl Iterator<Item = (&str, &Binding)> {
        let host = if let Implementation::Nixos { connection, .. } = &self.implementation
            && let Address::Output(binding) = &connection.host
        {
            Some(("connection.host", binding))
        } else {
            None
        };
        self.inputs
            .iter()
            .map(|(key, b)| (key.as_str(), b))
            .chain(host)
    }

    pub fn hard_edges_with_outputs(&self) -> impl Iterator<Item = (&String, Option<&str>)> {
        self.requires.iter().map(|id| (id, None)).chain(
            self.bindings()
                .map(|(_, b)| (&b.from, Some(b.output.as_str()))),
        )
    }

    pub fn hard_edges(&self) -> impl Iterator<Item = &String> {
        self.hard_edges_with_outputs().map(|(id, _)| id)
    }

    fn normalize(&mut self, scope: &str, base: &Path) -> Result<()> {
        let qualify = |id: String| {
            if scope.is_empty() || id.contains('/') {
                id
            } else {
                format!("{scope}/{id}")
            }
        };
        match &mut self.implementation {
            Implementation::Terraform(root) => {
                ensure!(
                    !root.directory.as_os_str().is_empty(),
                    "empty Terraform directory"
                );
                root.directory = base.join(&root.directory);
                for path in root.var_files.iter_mut().chain(&mut root.backend_config) {
                    ensure!(!path.as_os_str().is_empty(), "empty Terraform input path");
                    *path = base.join(&*path);
                }
                if let Some(workspace) = &root.workspace {
                    name(workspace)?;
                }
                if let Some(state) = &root.state {
                    ensure!(!state.trim().is_empty(), "empty state identity");
                }
                if let Some(ready) = &root.readiness {
                    ensure!(
                        self.outputs.get(ready) == Some(&OutputType::Bool),
                        "readiness needs a declared boolean output"
                    );
                }
            }
            Implementation::Nixos {
                configuration,
                connection,
            } => {
                ensure!(
                    !configuration.trim().is_empty(),
                    "empty NixOS configuration"
                );
                match &mut connection.host {
                    Address::Literal(host) => {
                        ensure!(!host.trim().is_empty(), "empty connection host")
                    }
                    Address::Output(binding) => {
                        ensure!(
                            binding.kind.is_none_or(|t| t == OutputType::String),
                            "connection.host requires a string"
                        );
                        binding.kind = Some(OutputType::String);
                        binding.from = qualify(std::mem::take(&mut binding.from));
                    }
                }
            }
            Implementation::Artifact {
                builder: Builder::Nix,
                package,
                output,
            } => {
                ensure!(!package.trim().is_empty(), "empty artifact package");
                if let Some(output) = output {
                    name(output).context("expected one Nix output name")?;
                }
            }
        }
        for label in self
            .provider
            .iter()
            .chain(&self.resources)
            .chain(&self.services)
        {
            name(label)?;
        }
        for key in self.inputs.keys().chain(self.outputs.keys()) {
            name(key)?;
        }
        ensure!(
            !self.inputs.contains_key("connection.host"),
            "connection.host is reserved"
        );
        for edges in [&mut self.requires, &mut self.after] {
            *edges = std::mem::take(edges).into_iter().map(qualify).collect();
        }
        for binding in self.inputs.values_mut() {
            binding.from = qualify(std::mem::take(&mut binding.from));
        }
        Ok(())
    }
}

impl DeploymentSpec {
    pub(super) fn from_hosts(root: &Path, inventory: Inventory) -> Result<Self> {
        let targets = inventory
            .hosts
            .iter()
            .map(|(id, host)| (id.clone(), Target::from_host(id, host)))
            .collect();
        let mut spec = Manifest {
            version: 1,
            inspection_only: false,
            roots: BTreeSet::new(),
            targets,
            stacks: Names::new(),
        }
        .normalize(root)?;
        spec.inventory = Some(Box::new(inventory));
        Ok(spec)
    }

    pub(super) fn from_projection(root: &Path, value: serde_json::Value) -> Result<Self> {
        let manifest: Manifest = serde_json::from_value(value).context("decode az.fleet")?;
        manifest.normalize(root)
    }

    pub fn load(path: &Path) -> Result<Self> {
        ensure!(path.metadata()?.is_file(), "expected a manifest file");
        let manifest: Manifest = match path.extension().and_then(|s| s.to_str()) {
            Some("toml") => toml::from_str(&std::fs::read_to_string(path)?)?,
            Some("json") => serde_json::from_slice(&std::fs::read(path)?)?,
            _ => bail!("expected a .toml or .json manifest"),
        };
        manifest.normalize(path.parent().context("missing manifest directory")?)
    }
}

impl Manifest {
    fn normalize(self, base: &Path) -> Result<DeploymentSpec> {
        ensure!(
            self.version == 1,
            "unsupported deployment version {}",
            self.version
        );
        let mut targets = self.targets;
        for id in targets.keys() {
            name(id)?;
        }
        let mut stacks = Names::new();
        for (scope, stack) in self.stacks {
            name(&scope)?;
            let mut roots = BTreeSet::new();
            for root in stack.roots {
                ensure!(
                    stack.targets.contains_key(&root),
                    "unknown root {root} in stack {scope}"
                );
                roots.insert(format!("{scope}/{root}"));
            }
            stacks.insert(scope.clone(), roots);
            for (local, target) in stack.targets {
                name(&local)?;
                targets.insert(format!("{scope}/{local}"), target);
            }
        }
        for root in &self.roots {
            ensure!(targets.contains_key(root), "unknown project root {root}");
        }
        let mut states = BTreeMap::new();
        let mut bindings = BTreeMap::new();
        for (id, target) in &mut targets {
            let scope = super::scope(id).unwrap_or_default();
            target
                .normalize(scope, base)
                .with_context(|| format!("target {id}"))?;
            if let Implementation::Terraform(root) = &target.implementation
                && let Some(state) = &root.state
                && let Some(previous) = states.insert(state.as_str(), id.as_str())
            {
                bail!("{id}: duplicate Terraform state owner (conflicts with {previous})");
            }
            for (kind, labels) in [
                ("resource", &target.resources),
                ("service", &target.services),
            ] {
                for label in labels {
                    if let Some(previous) =
                        bindings.insert((scope, kind, label.as_str()), id.as_str())
                    {
                        bail!(
                            "{id}: duplicate {kind} owner for {label} (conflicts with {previous})"
                        );
                    }
                }
            }
        }
        for (id, target) in &targets {
            for dependency in target.hard_edges().chain(&target.after) {
                ensure!(
                    targets.contains_key(dependency),
                    "{id}: unknown target {dependency}"
                );
            }
            for (key, binding) in target.bindings() {
                let producer = &targets[&binding.from];
                let kind = producer.outputs.get(&binding.output).with_context(|| {
                    format!(
                        "{id}.{key}: missing output {}.{}",
                        binding.from, binding.output
                    )
                })?;
                ensure!(
                    binding.kind.is_none_or(|expected| expected == *kind),
                    "{id}.{key}: incompatible output type"
                );
            }
        }
        Ok(DeploymentSpec {
            inspection_only: self.inspection_only,
            base: if base.as_os_str().is_empty() {
                PathBuf::from(".")
            } else {
                base.to_owned()
            },
            roots: self.roots,
            stacks,
            targets,
            inventory: None,
        })
    }
}

#[cfg(test)]
#[test]
fn ownership_conflicts_name_both_targets_without_disclosing_state() {
    use serde_json::json;

    let conflict = |stacks: serde_json::Value| {
        DeploymentSpec::from_projection(
            Path::new("/absent"),
            json!({"version": 1, "stacks": stacks}),
        )
        .err()
        .unwrap()
        .to_string()
    };

    let root = json!({"type": "terraform", "directory": "infra", "state": "private-state"});
    let state = conflict(json!({
        "core": {"targets": {"dns": root}},
        "site": {"targets": {"edge": root}}
    }));
    assert!(state.contains("core/dns") && state.contains("site/edge"));
    assert!(!state.contains("private-state"));

    let zone = json!({"type": "terraform", "directory": "infra", "resources": ["zone"]});
    let resource = conflict(json!({"site": {"targets": {"dns": zone, "edge": zone}}}));
    assert!(resource.contains("site/dns") && resource.contains("site/edge"));
}
