//! Select one output lazily. Other outputs may depend on systems or on build metadata.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::{Context, Result, ensure};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};

use super::{Graph, manifest::DeploymentSpec, status::Comparison};
use crate::fleet::build::NixStorePath;
use crate::fleet::deploy::SystemGeneration;
use crate::fleet::inventory::Inventory;
use crate::fleet::plan::Transition;
use crate::physical::nix_string;
use crate::programs::nix::Nix;

#[derive(Clone, Copy, ValueEnum)]
pub(super) enum Source {
    #[value(name = "az.fleet")]
    AzFleet,
    Nixbot,
}

const READ_INVENTORY: &str = r#"
source: flake:
let
  current = flake ? az.fleet;
  legacy = flake ? nixbot.hosts;
  selected =
    if source != null then source
    else if current && legacy then
      throw "ambiguous inventories; specify --inventory az.fleet or --inventory nixbot"
    else if current then "az.fleet"
    else if legacy then "nixbot"
    else throw "no az.fleet or nixbot.hosts inventory";
  inventory =
    if selected == "az.fleet" then flake.az.fleet
    else if !legacy then throw "no nixbot.hosts inventory"
    else builtins.removeAttrs flake.nixbot [ "plans" "deployDependencies" ];
in {
  inherit inventory;
  key = builtins.hashString "sha256" (builtins.toJSON [ selected inventory ]);
}
"#;

// The second evaluation must see the inventory that selected these names.
// A subsequent switch also checks the selected derivation and exact output.
const READ_SYSTEMS: &str = r#"
read: key: names: flake:
if (read flake).key != key then throw "fleet inventory changed during planning; retry"
else builtins.mapAttrs (name: _:
  builtins.addErrorContext ("planning NixOS configuration " + name) (
    let config = (builtins.getAttr name flake.nixosConfigurations).config;
        top = config.system.build.toplevel;
    in if (top.type or null) != "derivation"
      || builtins.attrNames (builtins.getContext top.outPath) != [ top.drvPath ]
    then throw "expected a NixOS toplevel derivation"
    else { drv = top.drvPath; system = top.outPath; container = config.boot.isContainer or false; }
  )
) names
"#;

#[derive(Deserialize)]
struct Projection {
    inventory: serde_json::Value,
    key: String,
}

#[derive(Deserialize, Eq, PartialEq)]
pub(super) struct Toplevel {
    pub drv: String,
    pub system: String,
    #[serde(default)]
    pub container: bool,
}

#[derive(Serialize)]
pub(super) struct SystemPlan<'a> {
    pub configuration: &'a str,
    pub drv_path: NixStorePath,
    pub system_path: SystemGeneration,
    pub transition: Transition,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comparison: Option<Comparison>,
}

pub(super) struct Flake<'a> {
    pub spec: DeploymentSpec,
    root: &'a Path,
    nix: Nix,
    reader: String,
    key: String,
}

impl<'a> Flake<'a> {
    pub fn read(root: &'a Path, nix: &Path, source: Option<Source>) -> Result<Self> {
        ensure!(
            root.join("flake.nix").is_file(),
            "expected a directory containing flake.nix"
        );
        let source = match source {
            Some(Source::AzFleet) => r#""az.fleet""#,
            Some(Source::Nixbot) => r#""nixbot""#,
            None => "null",
        };
        let reader = format!("({READ_INVENTORY}) {source}");
        let nix = Nix::new(nix)?;
        let projection: Projection =
            serde_json::from_value(nix.eval_metadata_json(root, &reader).with_context(|| {
                format!("read az.fleet or nixbot.hosts from {}", root.display())
            })?)?;
        Ok(Self {
            spec: DeploymentSpec::from_inventory(root, projection.inventory)?,
            root,
            nix,
            reader,
            key: projection.key,
        })
    }

    pub fn plan<'g>(
        &'g self,
        targets: &'g [String],
        stack: Option<&str>,
        grants: &[String],
    ) -> Result<Graph<'g>> {
        let mut graph = self.spec.graph(targets, stack, grants)?;
        let mut configurations = Vec::with_capacity(graph.targets.len());
        for node in &graph.targets {
            let configuration = self.spec.targets[node.id]
                .configuration()
                .with_context(|| {
                    format!("{}: --flake planning supports only NixOS targets", node.id)
                })?;
            ensure!(
                node.inputs.is_empty(),
                "{}: cannot plan with unresolved inputs",
                node.id
            );
            configurations.push(configuration);
        }
        let systems = read_systems(
            &self.nix,
            self.root,
            Some(self),
            configurations.iter().copied(),
        )?;

        for (node, configuration) in graph.targets.iter_mut().zip(configurations) {
            let top = &systems[configuration];
            node.nixos = Some(SystemPlan {
                configuration,
                drv_path: NixStorePath::derivation(&top.drv)
                    .with_context(|| format!("derivation for {configuration}"))?,
                system_path: SystemGeneration::parse(&top.system)
                    .with_context(|| format!("system for {configuration}"))?,
                transition: Transition::NotAssessed,
                comparison: None,
            });
        }
        Ok(graph)
    }
}

pub(super) fn read_systems<'a>(
    nix: &Nix,
    root: &Path,
    source: Option<&Flake<'_>>,
    configurations: impl IntoIterator<Item = &'a str>,
) -> Result<BTreeMap<String, Toplevel>> {
    let names: BTreeSet<_> = configurations.into_iter().collect();
    let selectors = names
        .iter()
        .map(|name| format!("{} = null; ", nix_string(name)))
        .collect::<String>();
    // Standalone manifests own selection; no flake inventory is required.
    let guard = source.map_or_else(
        || "(_: { key = null; }) null".to_owned(),
        |s| format!("({}) {}", s.reader, nix_string(&s.key)),
    );
    let expression = format!("({READ_SYSTEMS}) {guard} {{ {selectors} }}");
    let systems: BTreeMap<String, Toplevel> =
        serde_json::from_value(nix.eval_metadata_json(root, &expression)?)
            .context("decode selected NixOS toplevels")?;
    ensure!(
        systems.keys().map(String::as_str).eq(names),
        "Nix returned a different set of configurations than selected"
    );
    Ok(systems)
}

impl DeploymentSpec {
    fn from_inventory(root: &Path, mut value: serde_json::Value) -> Result<Self> {
        let fields = value
            .as_object_mut()
            .context("inventory must be an attribute set")?;
        ensure!(
            !fields.contains_key("version"),
            "flake inventories use schemaVersion, not version"
        );
        let version = fields.remove("schemaVersion");
        if fields.contains_key("hosts") {
            ensure!(
                fields
                    .keys()
                    .all(|k| matches!(k.as_str(), "hosts" | "config")),
                "host shorthand accepts only hosts, config and schemaVersion; use targets for a mixed graph"
            );
            if let Some(version) = version {
                ensure!(
                    version == 1,
                    "unsupported host inventory schemaVersion {version}"
                );
            }
            let inventory: Inventory =
                serde_json::from_value(value).context("decode host inventory")?;
            inventory.validate()?;
            return Self::from_hosts(root, inventory);
        }
        fields.insert(
            "version".into(),
            version.context("az.fleet requires schemaVersion")?,
        );
        Self::from_projection(root, value)
    }
}
