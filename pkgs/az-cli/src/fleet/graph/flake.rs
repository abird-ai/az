//! Select one output lazily. Other outputs may depend on systems or on build metadata.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::{Context, Result, ensure};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};

use super::manifest::{DeploymentSpec, Implementation, OutputType};
use super::{Graph, Node, status::Comparison};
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

// The final evaluation must see the inventory that selected these names.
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

#[derive(Eq, PartialEq, Serialize)]
pub(super) struct ArtifactPlan<'a> {
    pub package: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<&'a str>,
    pub drv_path: NixStorePath,
    pub output_path: NixStorePath,
}

impl ArtifactPlan<'_> {
    pub fn installable(&self) -> String {
        match self.output {
            Some(name) => format!("{}^{name}", self.drv_path.as_str()),
            None => self.drv_path.output_installable(),
        }
    }
}

// An attribute named like an output could be a different derivation or path.
const READ_PACKAGE: &str = r#"
requested: p:
let
  output = if requested == null then "out" else requested;
  selected = if requested == null then p else builtins.getAttr output p;
  context = builtins.getContext selected.outPath;
in
assert p.type == "derivation";
assert builtins.elem output (p.outputs or [ "out" ])
  && selected.type == "derivation" && selected.outputName == output
  && selected.drvPath == p.drvPath
  && builtins.attrNames context == [ p.drvPath ]
  && builtins.attrValues context == [ { outputs = [ output ]; } ];
{ drv = p.drvPath; path = selected.outPath; }
"#;

// Shared by the metadata-only planner and the local artifact driver.
pub(super) struct NixPackage<'a> {
    name: &'a str,
    output: Option<&'a str>,
    installable: String,
    pub exports: &'a BTreeMap<String, OutputType>,
}

impl<'a> NixPackage<'a> {
    pub fn new(
        package: &'a str,
        output: Option<&'a str>,
        exports: &'a BTreeMap<String, OutputType>,
    ) -> Result<Self> {
        ensure!(
            exports.values().all(|kind| *kind == OutputType::Path),
            "local Nix packages export paths only"
        );
        ensure!(
            package
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-+".contains(&b)),
            "expected a local package attribute"
        );
        Ok(Self {
            name: package,
            output,
            installable: format!(".#{package}"),
            exports,
        })
    }

    pub fn resolve(&self, nix: &Nix, root: &Path) -> Result<ArtifactPlan<'a>> {
        let output = self.output.map_or_else(|| "null".to_owned(), nix_string);
        self.plan(nix.eval_metadata_at(
            root,
            &self.installable,
            &format!("({READ_PACKAGE}) {output}"),
        )?)
    }

    fn plan(&self, metadata: serde_json::Value) -> Result<ArtifactPlan<'a>> {
        #[derive(Deserialize)]
        struct Output {
            drv: String,
            path: String,
        }
        let output: Output = serde_json::from_value(metadata)?;
        Ok(ArtifactPlan {
            package: self.name,
            output: self.output,
            drv_path: NixStorePath::derivation(&output.drv)?,
            output_path: NixStorePath::closure_output(&output.path)?,
        })
    }
}

#[cfg(test)]
#[test]
fn package_plan_reports_validated_metadata_without_a_build() {
    use serde_json::json;

    let exports = BTreeMap::from([("bundle".into(), OutputType::Path)]);
    let package = NixPackage::new("site", None, &exports).unwrap();
    let drv = "/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-site.drv";
    let path = "/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-site";
    let plan = package.plan(json!({"drv": drv, "path": path})).unwrap();
    assert_eq!(
        json!(plan),
        json!({"package": "site", "drv_path": drv, "output_path": path})
    );
    assert_eq!(plan.installable(), format!("{drv}^out"));
    let manifest = |output: &str| {
        DeploymentSpec::from_projection(
            Path::new("/absent"),
            json!({
                "version": 1, "targets": {"docs": {
                    "type": "artifact", "builder": "nix", "package": "site", "output": output
                }}
            }),
        )
    };
    assert!(manifest("out,doc").is_err());
    let spec = manifest("doc").unwrap();
    let Implementation::Artifact {
        package: name,
        output,
        ..
    } = &spec.targets["docs"].implementation
    else {
        unreachable!()
    };
    let doc = NixPackage::new(name, output.as_deref(), &exports).unwrap();
    let doc = doc
        .plan(json!({"drv": drv, "path": format!("{path}-doc")}))
        .unwrap();
    assert_eq!(json!(doc)["output"], "doc");
    assert_eq!(doc.installable(), format!("{drv}^doc"));
    assert!(
        package
            .plan(json!({"drv": drv, "path": "/tmp/site"}))
            .is_err()
    );
}

pub(super) struct NixTargets<'g, 'a> {
    configurations: Vec<(&'g mut Node<'a>, &'a str)>,
    packages: Vec<(&'g mut Node<'a>, NixPackage<'a>)>,
}

impl<'a> Graph<'a> {
    pub(super) fn nix_targets(
        &mut self,
        spec: &'a DeploymentSpec,
        nix_only: bool,
    ) -> Result<NixTargets<'_, 'a>> {
        self.nix_only = nix_only;
        let mut configurations = Vec::new();
        let mut packages = Vec::new();
        for node in &mut self.targets {
            let target = &spec.targets[node.id];
            match &target.implementation {
                Implementation::Nixos { configuration, .. } => {
                    // A runtime address is not an input to the toplevel derivation.
                    ensure!(
                        node.inputs
                            .keys()
                            .all(|&key| nix_only && key == "connection.host"),
                        "{}: cannot plan with unresolved inputs",
                        node.id
                    );
                    configurations.push((node, configuration.as_str()));
                }
                Implementation::Artifact {
                    package, output, ..
                } => {
                    ensure!(
                        node.inputs.is_empty(),
                        "{}: cannot plan with unresolved inputs",
                        node.id
                    );
                    let package = NixPackage::new(package, output.as_deref(), &target.outputs)
                        .with_context(|| format!("{}: invalid Nix artifact", node.id))?;
                    packages.push((node, package));
                }
                Implementation::Terraform(_) => {
                    ensure!(
                        nix_only,
                        "{}: --flake planning supports only NixOS and Nix artifacts",
                        node.id
                    );
                    node.unplanned = true;
                }
            }
        }
        ensure!(
            !configurations.is_empty() || !packages.is_empty(),
            "--nix-only requires a selected NixOS system or Nix artifact"
        );
        Ok(NixTargets {
            configurations,
            packages,
        })
    }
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
        nix_only: bool,
    ) -> Result<Graph<'g>> {
        let mut graph = self.spec.graph(targets, stack, grants)?;
        let NixTargets {
            configurations,
            packages,
        } = graph.nix_targets(&self.spec, nix_only)?;
        for (node, package) in packages {
            node.artifact = Some(
                package
                    .resolve(&self.nix, self.root)
                    .with_context(|| format!("{}: resolve Nix artifact", node.id))?,
            );
        }
        // Even an artifact-only selection must recheck the inventory key.
        let systems = read_systems(
            &self.nix,
            self.root,
            Some(self),
            configurations.iter().map(|(_, name)| *name),
        )?;

        for (node, configuration) in configurations {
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
