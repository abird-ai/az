use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::{Args, Parser};
use serde_json::json;

use super::execution::{self, Mode, Outcome};
use super::flake::{Flake, Source};
use super::manifest::{DeploymentSpec, Implementation, Target};
use super::{
    Authority, DependencyLinks, Details, Graph, Impact, InputLinks, SelectionReason, Selectors,
    selector_ids,
};
use crate::fleet::deploy::{GenerationChange, SystemGeneration};
use crate::fleet::plan::{BlockedPlan, Transition};
use crate::progress::json_output;

#[derive(Args)]
struct Input {
    /// Read this file instead of az.toml or az.json in the current directory.
    #[arg(long, value_name = "PATH")]
    manifest: Option<PathBuf>,
    /// Read deployment declarations from this local flake instead of a manifest.
    #[arg(long, value_name = "DIR", conflicts_with = "manifest")]
    flake: Option<PathBuf>,
    /// Choose one output when a flake declares both az.fleet and nixbot.hosts.
    #[arg(long, requires = "flake", value_enum)]
    inventory: Option<Source>,
}

impl Input {
    fn load(self, nix: &Path) -> Result<DeploymentSpec> {
        if let Some(root) = self.flake {
            return Ok(Flake::read(&root, nix, self.inventory)?.spec);
        }
        let path = match self.manifest {
            Some(path) => path,
            None => default_manifest()?,
        };
        DeploymentSpec::load(&path)
            .with_context(|| format!("read deployment manifest {}", path.display()))
    }
}

#[derive(serde::Serialize)]
struct Binding<'a> {
    kind: &'static str,
    id: String,
    target: &'a str,
    provider: Option<&'a str>,
    operation: &'static str,
}

impl DeploymentSpec {
    fn all_stack_roots(&self) -> Result<Vec<String>> {
        let roots: Vec<_> = self.stacks.values().flatten().cloned().collect();
        // An empty explicit selection would fall back to the project defaults.
        if roots.is_empty() {
            bail!("--all-stacks requires at least one declared stack root");
        }
        Ok(roots)
    }

    // Match every requested label, but select each target only once.
    fn label_targets<'a, I: IntoIterator<Item = &'a String>>(
        &'a self,
        kind: &str,
        requested: &[String],
        labels: impl Fn(&'a Target) -> I,
    ) -> Result<Vec<String>> {
        let mut matches: BTreeMap<_, _> = requested.iter().map(|label| (label, false)).collect();
        let mut targets = Vec::new();
        for (id, target) in &self.targets {
            let mut selected = false;
            for label in labels(target) {
                if let Some(found) = matches.get_mut(label) {
                    *found = true;
                    selected = true;
                }
            }
            if selected {
                targets.push(id.clone());
            }
        }
        if let Some((label, _)) = matches.into_iter().find(|(_, found)| !found) {
            bail!("unknown {kind} label {label}");
        }
        Ok(targets)
    }

    fn bindings(&self) -> impl Iterator<Item = Binding<'_>> {
        self.targets.iter().flat_map(|(id, target)| {
            [
                ("resource", &target.resources),
                ("service", &target.services),
            ]
            .into_iter()
            .flat_map(move |(kind, labels)| {
                selector_ids(id, labels).map(move |selector| Binding {
                    kind,
                    id: selector,
                    target: id,
                    provider: target.provider.as_deref(),
                    operation: target.operation(),
                })
            })
        })
    }
}

#[derive(Args)]
struct Roots {
    /// Select a whole target by exact scoped resource. Repeat or combine with --service.
    #[arg(long, value_name = "ID", conflicts_with_all = ["stack", "target"])]
    resource: Vec<String>,
    /// Select a whole target by exact scoped service. Repeat or combine with --resource.
    #[arg(long, value_name = "ID", conflicts_with_all = ["stack", "target"])]
    service: Vec<String>,
    /// Select an exact target ID instead of project roots. Repeat for multiple roots.
    #[arg(long, value_name = "ID", conflicts_with = "stack")]
    target: Vec<String>,
    /// Inspect the declared roots of one stack.
    #[arg(long, value_name = "NAME")]
    stack: Option<String>,
    /// Grant apply:ID, build:ID or activate:ID. For one completed switch: rollback:ID:RUN.
    #[arg(long, value_name = "OPERATION:ID")]
    allow: Vec<String>,
}

impl Roots {
    fn resolve(&mut self, spec: &DeploymentSpec) -> Result<()> {
        if self.resource.is_empty() && self.service.is_empty() {
            return Ok(());
        }
        // The graph deduplicates owners, but rollback requires exactly one selector.
        let mut pending = BTreeMap::new();
        for (kind, ids) in [
            ("resource", &mut self.resource),
            ("service", &mut self.service),
        ] {
            for id in ids.drain(..) {
                *pending.entry((kind, id)).or_insert(0) += 1;
            }
        }
        for binding in spec.bindings() {
            if let Some(count) = pending.remove(&(binding.kind, binding.id)) {
                self.target
                    .extend(std::iter::repeat_n(binding.target.to_owned(), count));
                if pending.is_empty() {
                    break;
                }
            }
        }
        if let Some((kind, id)) = pending.into_keys().next() {
            bail!("unknown {kind} binding {id}");
        }
        Ok(())
    }
}

#[derive(Args)]
#[group(multiple = false, conflicts_with = "Roots")]
struct GraphScope {
    /// Inspect the declared roots of every stack together, instead of project roots.
    #[arg(long)]
    all_stacks: bool,
    /// Inspect every target with this exact provider label across stacks. Repeat for more labels.
    #[arg(long, value_name = "LABEL")]
    provider: Vec<String>,
    /// Inspect every target in this exact category across stacks. Repeat for more categories.
    #[arg(long, value_name = "LABEL")]
    category: Vec<String>,
}

impl GraphScope {
    fn resolve(self, spec: &DeploymentSpec, mut roots: Roots) -> Result<Roots> {
        if self.all_stacks {
            roots.target = spec.all_stack_roots()?;
        } else if !self.provider.is_empty() {
            roots.target = spec.label_targets("provider", &self.provider, |t| &t.provider)?;
        } else if !self.category.is_empty() {
            roots.target = spec.label_targets("category", &self.category, |t| &t.categories)?;
        } else {
            roots.resolve(spec)?;
        }
        Ok(roots)
    }
}

#[derive(Parser)]
#[command(bin_name = "az fleet")]
enum Inspection {
    /// List declared targets, including those outside the default roots.
    Targets(Input),
    /// List declared stacks and their roots.
    Stacks(Input),
    /// Show resource and service owners, provider instances and whole-target operations.
    Bindings(Input),
    /// Explain dependencies in order without evaluating providers or applying changes.
    Graph {
        #[command(flatten)]
        scope: GraphScope,
        /// Write the selected graph or trace as Graphviz DOT instead of text or JSON.
        #[arg(long, conflicts_with_all = ["details", "allow"])]
        dot: bool,
        /// Explain which roots selected this exact target and through which dependencies.
        #[arg(long, value_name = "ID", group = "trace", conflicts_with_all = ["allow", "impact", "details"])]
        why: Option<String>,
        /// Trace downstream consumers of the selected roots instead of prerequisites.
        #[arg(long, group = "trace", conflicts_with = "allow")]
        impact: bool,
        /// Trace a declared export of one producer. Repeat to trace several outputs together.
        #[arg(long, requires = "trace", value_name = "NAME")]
        from_output: Vec<String>,
        /// Show dependency waves, owned services and resources, selectors, outputs and readiness.
        #[arg(long, conflicts_with = "impact")]
        details: bool,
        #[command(flatten)]
        input: Input,
        #[command(flatten)]
        roots: Roots,
    },
    /// Resolve flake systems and packages or plan a standalone manifest without applying.
    Plan {
        #[command(flatten)]
        input: Input,
        /// Select one exact host from a host inventory.
        #[arg(long, value_name = "NAME", conflicts_with_all = ["target", "stack", "resource", "service"])]
        host: Option<String>,
        /// Compare generations with a saved az --json fleet status report (no live reads).
        #[arg(long, value_name = "PATH", requires = "flake")]
        status_file: Option<PathBuf>,
        /// Preview desired systems and packages, leaving Terraform and runtime addresses unresolved.
        #[arg(long, requires = "flake", conflicts_with_all = ["manifest", "allow"])]
        nix_only: bool,
        /// Include graph details alongside desired Nix paths, even for unplanned dependencies.
        #[arg(long, requires = "flake", conflicts_with_all = ["manifest", "allow"])]
        details: bool,
        #[command(flatten)]
        roots: Roots,
    },
    /// Converge independently permitted targets and verify prerequisites.
    Run(Execution),
    /// Observe selected targets and verify readiness without building, activating or applying.
    Status(Execution),
    /// Deploy targets without implicitly applying upstream infrastructure.
    Deploy(Execution),
}

#[derive(Args)]
struct Execution {
    #[command(flatten)]
    input: Input,
    #[command(flatten)]
    roots: Roots,
    /// Select one exact declared host.
    #[arg(long, conflicts_with_all = ["target", "stack", "resource", "service"])]
    host: Option<String>,
}

impl Execution {
    fn execute(mut self, nix: &Path, mode: Mode) -> Result<()> {
        let source = self
            .input
            .flake
            .as_deref()
            .map(|root| Flake::read(root, nix, self.input.inventory))
            .transpose()?;
        let standalone;
        let spec = if let Some(flake) = &source {
            &flake.spec
        } else {
            let path = self
                .input
                .manifest
                .context("expected --manifest or --flake")?;
            standalone = DeploymentSpec::load(&path)?;
            &standalone
        };
        if spec.inspection_only {
            bail!("inspection-only projection: use graph");
        }
        if mode == Mode::Status && !self.roots.allow.is_empty() {
            bail!("status does not accept --allow");
        }
        self.roots.resolve(spec)?;
        if let Some(host) = self.host {
            if spec.inventory.is_none() {
                bail!("--host requires a host inventory");
            }
            self.roots.target.push(host);
        }
        let mut graph = spec.graph(
            &self.roots.target,
            self.roots.stack.as_deref(),
            &self.roots.allow,
        )?;
        if let Err(error) = execution::execute(spec, &mut graph, source.as_ref(), nix, mode) {
            graph.record_stop(spec);
            if json_output() {
                return Err(error.context(super::PartialExecution(json!(graph))));
            }
            print_graph(graph);
            return Err(error);
        }
        graph.summarize_blockers();
        show_graph(graph)
    }
}

enum Dot<'a> {
    Selection(&'a Graph<'a>),
    Why(&'a SelectionReason<'a>),
    Impact(&'a Impact<'a>),
}

impl Dot<'_> {
    fn edge_labels<'a>(
        &self,
        spec: &DeploymentSpec,
        id: &str,
        hard: &BTreeSet<&'a str>,
    ) -> BTreeMap<&'a str, Vec<String>> {
        let trace = match self {
            Self::Why(t) => Some((&t.requires, &t.readiness_outputs, &t.inputs)),
            Self::Impact(t) if t.consumers.contains_key(id) => {
                Some((&t.requires, &t.readiness_outputs, &t.inputs))
            }
            // Links between selected producers only occur on unfiltered multi-root traces.
            _ => None,
        };
        let mut labels = BTreeMap::new();
        for &dep in hard {
            let (required, gate) = match trace {
                Some((requires, gates, _)) => (
                    requires.get(id).is_some_and(|deps| deps.contains(dep)),
                    gates.get(dep).copied(),
                ),
                None => (
                    spec.targets[id].requires.contains(dep),
                    spec.targets[dep].readiness_output(),
                ),
            };
            let mut lines = Vec::new();
            if required {
                lines.push("requires".to_owned());
            }
            if let Some(output) = gate {
                lines.push(format!("gate: {output}"));
            }
            labels.insert(dep, lines);
        }
        let mut bind = |name: &str, input: super::Input<'_>| {
            if let Some(lines) = labels.get_mut(input.from) {
                lines.push(format!("{name} <- {}", input.output));
            }
        };
        if let Some((_, _, inputs)) = trace {
            for (&name, &input) in inputs.get(id).into_iter().flatten() {
                bind(name, input);
            }
        } else {
            for (name, input) in spec.typed_inputs(&spec.targets[id]) {
                bind(name, input);
            }
        }
        labels
    }

    fn write(self, spec: &DeploymentSpec, mut out: impl io::Write) -> io::Result<()> {
        writeln!(out, "digraph deployment {{")?;
        writeln!(out, "  rankdir=LR;")?;
        writeln!(out, "  node [shape=box];")?;
        let mut node =
            |id: &str, role: &str, hard: &BTreeSet<&str>, after: &[&str]| -> io::Result<()> {
                let style = match role {
                    "root" => r#"style="rounded,filled", fillcolor=lightblue"#,
                    "check_only" => r#"style="rounded,dashed""#,
                    _ => "style=rounded",
                };
                // All sources normalize scoped IDs. DOT's \N uses the quoted ID as the label.
                writeln!(
                    out,
                    r#"  {id:?} [label="\N\n{} ({role})", {style}];"#,
                    spec.targets[id].kind()
                )?;
                for (dep, lines) in self.edge_labels(spec, id, hard) {
                    writeln!(out, "  {id:?} -> {dep:?} [label={:?}];", lines.join("\n"))?;
                }
                for dep in after {
                    if !hard.contains(dep) {
                        writeln!(out, r#"  {id:?} -> {dep:?} [style=dashed, label="after"];"#)?;
                    }
                }
                Ok(())
            };
        let empty = BTreeSet::new();
        match self {
            Self::Selection(graph) => {
                for target in &graph.targets {
                    let hard = spec.targets[target.id]
                        .hard_edges()
                        .map(String::as_str)
                        .collect();
                    node(target.id, target.selection, &hard, &target.after)?;
                }
            }
            Self::Why(reason) => {
                let role = |id: &str| {
                    if reason.roots.contains(id) {
                        "root"
                    } else if reason.check_only.contains(id) {
                        "check_only"
                    } else if id == reason.target {
                        "target"
                    } else {
                        "dependency"
                    }
                };
                node(reason.target, role(reason.target), &empty, &[])?;
                for (id, via) in &reason.dependencies {
                    node(id, role(id), via, &[])?;
                }
            }
            Self::Impact(impact) => {
                for id in &impact.roots {
                    node(
                        id,
                        "root",
                        impact.producer_links.get(id).unwrap_or(&empty),
                        &[],
                    )?;
                }
                for (id, via) in &impact.consumers {
                    node(id, "consumer", via, &[])?;
                }
            }
        }
        writeln!(out, "}}")
    }
}

impl<'a> Graph<'a> {
    fn add_details(&mut self, spec: &'a DeploymentSpec) -> Result<()> {
        let mut check_only = DependencyLinks::new();
        let mut required_by_roots = DependencyLinks::new();
        self.visit_with_roots(spec, |node, mut roots| {
            if node.authority == Authority::Imported {
                for &root in &roots {
                    check_only.entry(root).or_default().insert(node.id);
                }
            }
            roots.remove(node.id);
            if !roots.is_empty() {
                required_by_roots.insert(node.id, roots);
            }
        });
        let mut waves = BTreeMap::new();
        for node in &mut self.targets {
            let target = &spec.targets[node.id];
            let mut wave_set_by = BTreeMap::new();
            // Predecessors are already ordered. Hard edges override a redundant after.
            let after = node.after.iter().map(|&id| (id, "after"));
            let hard = target.hard_edges().map(|id| (id.as_str(), "hard"));
            for (id, reason) in after.chain(hard) {
                if waves[id] == node.wave - 1 {
                    wave_set_by.insert(id, reason);
                }
            }
            waves.insert(node.id, node.wave);

            let attribute = |name: &'a str| {
                if name.contains(['/', '\\']) || name.contains(char::is_control) {
                    bail!("{}: expected a Nix attribute name for --details", node.id);
                }
                Ok(name)
            };
            let mut details = Details {
                wave: node.wave,
                wave_set_by,
                check_only: check_only.remove(node.id).unwrap_or_default(),
                required_by_roots: required_by_roots.remove(node.id).unwrap_or_default(),
                names: BTreeMap::new(),
                selectors: target.selectors(node.id),
                declared_outputs: &target.outputs,
                readiness_output: target.readiness_output(),
            };
            let fields = &mut details.names;
            match &target.implementation {
                Implementation::Nixos { configuration, .. } => {
                    fields.insert("configuration", attribute(configuration)?);
                }
                Implementation::Artifact {
                    package, output, ..
                } => {
                    fields.insert("package", attribute(package)?);
                    fields.insert("output", output.as_deref().unwrap_or("out"));
                }
                Implementation::Terraform(root) => {
                    fields.insert("engine", root.engine.as_str());
                    fields.insert("workspace", root.workspace());
                    if let Some(provider) = &target.provider {
                        fields.insert("provider", provider);
                    }
                }
            }
            node.details = Some(details);
        }
        Ok(())
    }

    fn record_stop(&mut self, spec: &'a DeploymentSpec) {
        for node in &mut self.targets {
            node.outcome.get_or_insert(Outcome::NotAttempted);
        }
        // A preflight stop can leave independent prerequisites unassessed.
        self.trace_blockers(spec, |node| {
            !matches!(
                node.outcome,
                Some(Outcome::Current | Outcome::Changed | Outcome::NotAttempted)
            )
        });
        self.summarize_blockers();
    }
}

// Keep these commands out of legacy, forced-command and repository re-exec paths.
pub fn dispatch(arguments: &[String], nix: &Path) -> Option<Result<()>> {
    let first = arguments.first()?;
    let verb = if first == "help" {
        arguments.get(1)?
    } else {
        first
    };
    let local_action = matches!(first.as_str(), "plan" | "run" | "deploy" | "status")
        && arguments.iter().take_while(|arg| *arg != "--").any(|arg| {
            matches!(arg.split('=').next(), Some("--flake" | "--manifest"))
                || (first == "plan" && matches!(arg.as_str(), "--nix-only" | "--details"))
        });
    (local_action || matches!(verb.as_str(), "targets" | "stacks" | "graph" | "bindings"))
        .then(|| run(arguments, nix))
}

fn default_manifest() -> Result<PathBuf> {
    let toml = Path::new("az.toml");
    let json = Path::new("az.json");
    // A broken symlink still counts as a declaration; never silently switch sources.
    let present = |path: &Path| match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    };
    match (present(toml)?, present(json)?) {
        (true, false) => Ok(toml.into()),
        (false, true) => Ok(json.into()),
        (false, false) => bail!("no az.toml or az.json here; specify --manifest PATH"),
        (true, true) => bail!("both az.toml and az.json exist; specify --manifest PATH"),
    }
}

fn run(arguments: &[String], nix: &Path) -> Result<()> {
    let query = match Inspection::try_parse_from(
        std::iter::once("fleet").chain(arguments.iter().map(String::as_str)),
    ) {
        Ok(query) => query,
        Err(error) if error.kind() == clap::error::ErrorKind::DisplayHelp => {
            error.print()?;
            return Ok(());
        }
        Err(error) => bail!("{error}"),
    };
    let result = match query {
        Inspection::Targets(input) => {
            let spec = input.load(nix)?;
            if !json_output() {
                for (id, target) in &spec.targets {
                    println!("{id}  {}", target.kind());
                }
                return Ok(());
            }
            json!({"targets": spec.targets.iter().map(|(id, t)|
                json!({"id": id, "type": t.kind(), "categories": t.categories})
            ).collect::<Vec<_>>()})
        }
        Inspection::Stacks(input) => {
            let spec = input.load(nix)?;
            if !json_output() {
                for (id, roots) in &spec.stacks {
                    println!(
                        "{id}  roots: {}",
                        roots
                            .iter()
                            .map(String::as_str)
                            .collect::<Vec<_>>()
                            .join(", ")
                    );
                }
                return Ok(());
            }
            json!({"stacks": spec.stacks})
        }
        Inspection::Bindings(input) => {
            let spec = input.load(nix)?;
            if !json_output() {
                for b in spec.bindings() {
                    println!(
                        "{} {}  {}  {}  {}",
                        b.kind,
                        b.id,
                        b.target,
                        b.provider.unwrap_or("-"),
                        b.operation
                    );
                }
                return Ok(());
            }
            json!({"bindings": spec.bindings().collect::<Vec<_>>()})
        }
        Inspection::Status(query) => return query.execute(nix, Mode::Status),
        Inspection::Graph {
            input,
            roots,
            scope,
            dot,
            why,
            impact,
            from_output,
            details,
        } => {
            if dot && json_output() {
                bail!("--dot cannot be combined with --json");
            }
            let spec = input.load(nix)?;
            let roots = scope.resolve(&spec, roots)?;
            let mut graph = spec.graph(&roots.target, roots.stack.as_deref(), &roots.allow)?;
            let draw = |view: Dot<'_>| {
                view.write(&spec, io::stdout().lock())
                    .context("write graph as DOT")
            };
            let outputs = from_output.iter().map(String::as_str).collect();
            if let Some(id) = why {
                let reason = graph.why(&spec, &id, outputs)?;
                return if dot {
                    draw(Dot::Why(&reason))
                } else {
                    show_reason(reason)
                };
            }
            if impact {
                let trace = spec.impact(graph.roots, outputs)?;
                return if dot {
                    draw(Dot::Impact(&trace))
                } else {
                    show_impact(trace)
                };
            }
            if dot {
                return draw(Dot::Selection(&graph));
            }
            if details {
                graph.add_details(&spec)?;
            }
            return show_graph(graph);
        }
        Inspection::Run(query) => return query.execute(nix, Mode::Run),
        Inspection::Deploy(query) => return query.execute(nix, Mode::Deploy),
        Inspection::Plan {
            input,
            host,
            status_file,
            nix_only,
            details,
            mut roots,
        } => {
            let Some(flake) = &input.flake else {
                return Execution { input, roots, host }.execute(nix, Mode::Plan);
            };
            let source = Flake::read(flake, nix, input.inventory)?;
            if source.spec.inspection_only {
                bail!("inspection-only projection: use graph");
            }
            roots.resolve(&source.spec)?;
            if let Some(host) = host {
                if source.spec.inventory.is_none() {
                    bail!("--host requires a host inventory; use --target for long-form targets");
                }
                roots.target.push(host);
            }
            let mut graph = source.plan(
                &roots.target,
                roots.stack.as_deref(),
                &roots.allow,
                nix_only,
            )?;
            if details {
                graph.add_details(&source.spec)?;
            }
            if let Some(path) = status_file {
                graph.compare_status(&source.spec, &path)?;
            }
            return show_graph(graph);
        }
    };
    report(result)
}

fn print_selectors(selectors: &Selectors) {
    for service in &selectors.services {
        println!("  service: {service}");
    }
    for resource in &selectors.resources {
        println!("  resource: {resource}");
    }
}

fn print_readiness(outputs: BTreeMap<&str, &str>) {
    for (producer, name) in outputs {
        println!("Readiness gate: {producer}.{name}");
    }
}

fn print_trace_links(id: &str, requires: &DependencyLinks<'_>, inputs: &InputLinks<'_>) {
    if let Some(deps) = requires.get(id) {
        for dep in deps {
            println!("  requires: {dep}");
        }
    }
    if let Some(inputs) = inputs.get(id) {
        for (name, input) in inputs {
            println!(
                "  {name} <- {}.{} ({})",
                input.from, input.output, input.kind
            );
        }
    }
}

fn show_reason(reason: SelectionReason<'_>) -> Result<()> {
    if json_output() {
        return report(reason);
    }
    println!("Why {} is selected (inspection only)", reason.target);
    for name in &reason.from_outputs {
        println!("From output: {name}");
        if let Some(roots) = reason.by_output.get(name) {
            if roots.is_empty() {
                println!("  No selected roots");
            }
            for root in roots {
                println!("  needed by: {root}");
            }
        }
    }
    if reason.roots.is_empty() && reason.from_outputs.len() == 1 {
        println!("No selected roots depend on this output");
    }
    for root in reason.roots {
        println!("Root: {root}");
    }
    for id in reason.check_only {
        println!("Check-only import: {id}");
    }
    print_readiness(reason.readiness_outputs);
    for (id, via) in reason.dependencies {
        for dep in via {
            println!("{id} depends on {dep}");
        }
        print_trace_links(id, &reason.requires, &reason.inputs);
    }
    Ok(())
}

fn show_impact(impact: Impact<'_>) -> Result<()> {
    if json_output() {
        return report(impact);
    }
    println!("Downstream impact (inspection only; no execution authority)");
    let print_affected = |affected: &BTreeSet<&str>| {
        if affected.is_empty() {
            println!("  No downstream consumers");
        }
        for id in affected {
            println!("  affects: {id}");
        }
    };
    for root in impact.roots {
        println!("Producer: {root}");
        if let Some(affected) = impact.by_root.get(root) {
            print_affected(affected);
        }
    }
    for name in impact.from_outputs {
        println!("From output: {name}");
        if let Some(affected) = impact.by_output.get(name) {
            print_affected(affected);
        }
    }
    if impact.by_root.is_empty() && impact.by_output.is_empty() && impact.consumers.is_empty() {
        println!("No downstream consumers");
    }
    for id in impact.affected_project_roots {
        println!("Affected project root: {id}");
    }
    for (stack, ids) in impact.affected_stack_roots {
        for id in ids {
            println!("Affected stack root ({stack}): {id}");
        }
    }
    print_readiness(impact.readiness_outputs);
    for (id, via) in impact.consumers {
        println!(
            "{id}  via {}",
            via.into_iter().collect::<Vec<_>>().join(", ")
        );
        if let Some(selectors) = impact.selectors.get(id) {
            print_selectors(selectors);
        }
        print_trace_links(id, &impact.requires, &impact.inputs);
    }
    Ok(())
}

fn show_graph(graph: Graph<'_>) -> Result<()> {
    let blocked = !graph.blocking_hosts.is_empty()
        || graph
            .targets
            .iter()
            .any(|node| matches!(node.outcome, Some(Outcome::NeedsGrant | Outcome::NotReady)));
    if json_output() {
        if blocked {
            return Err(BlockedPlan(json!(graph)).into());
        }
        return report(graph);
    }
    print_graph(graph);
    if blocked {
        bail!("selected work has missing observations, readiness or authority");
    }
    Ok(())
}

fn change_label(change: GenerationChange) -> &'static str {
    match change {
        GenerationChange::Unchanged => "unchanged",
        GenerationChange::ChangeRequired => "change required",
        GenerationChange::ProfileDrift => "profile drift",
        GenerationChange::Unavailable => "unavailable",
    }
}

fn print_graph(graph: Graph<'_>) {
    if graph.inspection_only {
        println!("Inspection only; no execution authority");
    }
    if graph.nix_only {
        println!("Nix-only preview; no execution readiness assessed");
    }
    for id in graph.blocking_hosts {
        println!("Blocking required host: {id}");
    }
    for (root, hosts) in graph.blocked_roots {
        println!(
            "Root {root} blocked by: {}",
            hosts.into_iter().collect::<Vec<_>>().join(", ")
        );
    }
    for (root, changes) in graph.root_changes {
        println!("Root {root} generation differences (saved status):");
        for (host, change) in changes {
            println!("  {host}: {}", change_label(change));
        }
    }
    for node in graph.targets {
        println!("{}  {}  {}", node.id, node.kind, node.selection);
        if node.unplanned {
            println!("  unplanned (Terraform)");
        }
        println!("  {}: {}", node.operation, node.authority.label());
        let show_nix_names = node.details.is_none();
        if let Some(details) = node.details {
            println!("  wave: {}", details.wave);
            for (id, reason) in details.wave_set_by {
                println!("  wave set by: {id} ({reason})");
            }
            for id in details.check_only {
                println!("  check-only prerequisite: {id}");
            }
            for id in details.required_by_roots {
                println!("  required by root: {id}");
            }
            for (key, value) in details.names {
                println!("  {key}: {value}");
            }
            print_selectors(&details.selectors);
            for (name, kind) in details.declared_outputs {
                println!("  declares: {name} ({kind})");
            }
            if let Some(name) = details.readiness_output {
                println!("  readiness output: {name}");
            }
        }
        if let Some(outcome) = node.outcome {
            let detail = match outcome {
                Outcome::Current => "verified current",
                Outcome::Changed => "changed and verified",
                Outcome::Planned => "change planned",
                Outcome::Drift => "change required",
                Outcome::Unobserved => "host not observed",
                Outcome::Waiting => "waiting for verified prerequisites",
                Outcome::NeedsGrant => "change needed; missing authority",
                Outcome::NotReady => "readiness check failed",
                Outcome::CheckFailed => "check failed before change",
                Outcome::Unconfirmed => "change unconfirmed; inspect before retry",
                Outcome::NotAttempted => "not attempted",
            };
            println!("  {detail}");
        }
        if let Some(artifact) = node.artifact {
            if show_nix_names {
                println!("  package: {}", artifact.package);
                if let Some(output) = artifact.output {
                    println!("  output: {output}");
                }
            }
            println!("  derivation: {}", artifact.drv_path.as_str());
            println!("  desired: {}", artifact.output_path.as_str());
        }
        if let Some(system) = node.nixos {
            if show_nix_names {
                println!("  configuration: {}", system.configuration);
            }
            println!("  derivation: {}", system.drv_path.as_str());
            println!("  desired: {}", system.system_path.as_str());
            if let Some(comparison) = system.comparison {
                let change = change_label(comparison.change);
                let current = comparison
                    .current
                    .as_ref()
                    .map_or("unavailable", SystemGeneration::as_str);
                let profile = comparison
                    .profile
                    .as_ref()
                    .map_or("unavailable", SystemGeneration::as_str);
                if let Some(reason) = comparison.unavailable_reason {
                    println!("  saved status: {change} ({})", reason.label());
                } else if let Some(generation) = comparison.desired_matches {
                    println!("  saved status: {change} ({})", generation.label());
                } else {
                    println!("  saved status: {change}");
                }
                println!("  running: {current}");
                println!("  persistent: {profile}");
                let transition = match system.transition {
                    Transition::NotAssessed => "not assessed",
                    Transition::Unavailable => "incomplete observation",
                    blocker => blocker.reason(),
                };
                println!("  transition: {transition}");
            } else {
                println!("  change and transition: not assessed (no host observation)");
            }
        }
        for id in node.requires {
            let label = if node.waiting_for.contains(id.as_str()) {
                "waiting for"
            } else {
                "requires"
            };
            println!("  {label}: {id}");
        }
        for (key, input) in node.inputs {
            let label = if node.outcome.is_none() || node.waiting_for.contains(input.from) {
                "waiting"
            } else {
                "input"
            };
            println!("  {label}: {key} <- {}.{}", input.from, input.output);
        }
        for id in node.after {
            println!("  after: {id}");
        }
    }
}

fn report(result: impl serde::Serialize) -> Result<()> {
    println!(
        "{}",
        json!({"schema_version":1, "ok":true, "result":result})
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fleet::graph::manifest::OutputType;

    fn dot(spec: &DeploymentSpec, view: Dot<'_>) -> String {
        let mut bytes = Vec::new();
        view.write(spec, &mut bytes).unwrap();
        String::from_utf8(bytes).unwrap()
    }

    fn scoped_spec() -> DeploymentSpec {
        DeploymentSpec::from_projection(Path::new("/absent"), json!({
            "version": 1, "inspectionOnly": true, "roots": ["platform/dns"],
            "stacks": {
                "platform": {"targets": {
                    "dns": {"type": "terraform", "directory": "dns"},
                    "edge": {"type": "terraform", "directory": "edge", "requires": ["dns"], "resources": ["gateway"],
                             "engine": "terraform", "workspace": "prod", "provider": "edge", "categories": ["public"],
                             "readiness": "ready", "outputs": {"address": "string", "ready": "bool"}}
                }},
                "production": {"targets": {
                    "docs": {"type": "artifact", "builder": "nix", "package": "site", "output": "doc",
                             "outputs": {"manual": "path"}, "resources": ["manual"], "services": ["reference"]},
                    "www": {"type": "nixos", "configuration": "api", "services": ["website", "status"], "categories": ["public", "app"],
                            "connection": {"host": {"from": "platform/edge", "output": "address"}}},
                    "worker": {"type": "terraform", "directory": "worker", "categories": ["app"],
                               "requires": ["platform/dns"], "after": ["www"]}
                }}
            }
        })).unwrap()
    }

    #[test]
    fn binding_selectors_combine_whole_owners_by_kind_and_scope() {
        let spec = scoped_spec();
        let select = |resource: &str| -> Result<_> {
            let Inspection::Graph { mut roots, .. } = Inspection::try_parse_from([
                "fleet",
                "graph",
                "--service",
                "production/website",
                "--resource",
                "production/manual",
                "--service",
                "production/reference",
                "--resource",
                resource,
            ])
            .unwrap() else {
                unreachable!()
            };
            roots.resolve(&spec)?;
            Ok(roots.target)
        };
        let owners = select("production/manual").unwrap();
        let graph = spec.graph(&owners, None, &[]).unwrap();
        assert_eq!(
            json!(graph.roots),
            json!(["production/docs", "production/www"])
        );
        assert_eq!(graph.targets.len(), 4);
        assert!(select("production/website").is_err());
        assert!(select("manual").is_err());
    }

    #[test]
    fn all_stacks_traces_declared_roots_without_falling_back_to_project_roots() {
        let mut spec = scoped_spec();
        assert!(spec.all_stack_roots().is_err());
        spec.stacks
            .insert("platform".into(), ["platform/edge".into()].into());
        spec.stacks
            .insert("production".into(), ["production/www".into()].into());
        let Inspection::Graph {
            scope,
            roots,
            why: Some(id),
            ..
        } = Inspection::try_parse_from(["fleet", "graph", "--all-stacks", "--why", "platform/dns"])
            .unwrap()
        else {
            unreachable!()
        };
        let roots = scope.resolve(&spec, roots).unwrap();
        let mut graph = spec.graph(&roots.target, None, &[]).unwrap();
        assert_eq!(graph.targets.len(), 3);
        graph.add_details(&spec).unwrap();
        assert_eq!(
            json!(graph.targets[1])["details"]["required_by_roots"],
            json!(["production/www"])
        );
        let reason = graph.why(&spec, &id, [].into()).unwrap();
        assert_eq!(
            json!(reason.roots),
            json!(["platform/edge", "production/www"])
        );
        assert!(
            Inspection::try_parse_from([
                "fleet",
                "graph",
                "--all-stacks",
                "--allow",
                "apply:platform/edge"
            ])
            .is_err_and(|e| e.kind() == clap::error::ErrorKind::ArgumentConflict)
        );
    }

    #[test]
    fn target_labels_select_across_stacks_without_requiring_bindings() {
        let mut spec = scoped_spec();
        spec.targets.get_mut("production/worker").unwrap().provider = Some("edge".into());
        spec.targets.get_mut("production/docs").unwrap().provider = Some("packages".into());
        let select = |flag: &str, first: &str, second: &str| -> Result<_> {
            let Inspection::Graph { scope, roots, .. } = Inspection::try_parse_from([
                "fleet", "graph", "--impact", "--dot", flag, first, flag, second, flag, first,
            ])
            .unwrap() else {
                unreachable!()
            };
            Ok(scope.resolve(&spec, roots)?.target)
        };
        let owners = select("--provider", "edge", "packages").unwrap();
        assert_eq!(
            owners,
            ["platform/edge", "production/docs", "production/worker"]
        );
        let graph = spec.graph(&owners, None, &[]).unwrap();
        let impact = spec.impact(graph.roots, [].into()).unwrap();
        assert_eq!(
            json!(impact.consumers),
            json!({"production/www": ["platform/edge"]})
        );
        assert_eq!(
            select("--category", "public", "app").unwrap(),
            ["platform/edge", "production/worker", "production/www"]
        );
        assert!(select("--provider", "edge", "missing").is_err());
        assert!(select("--category", "app", "Public").is_err());
        for other in [
            "--provider=edge",
            "--allow=apply:platform/edge",
            "--all-stacks",
        ] {
            assert!(
                Inspection::try_parse_from(["fleet", "graph", "--category=public", other])
                    .is_err_and(|e| e.kind() == clap::error::ErrorKind::ArgumentConflict)
            );
        }
    }

    #[test]
    fn details_show_only_selected_declarations_without_changing_authority() {
        let mut spec = scoped_spec();
        // Both predecessors set the same wave, but DNS is also required.
        spec.targets
            .get_mut("platform/edge")
            .unwrap()
            .after
            .extend(["platform/dns", "production/docs"].map(str::to_owned));
        let roots = ["production/www", "production/docs", "production/worker"].map(str::to_owned);
        let mut graph = spec.graph(&roots, None, &[]).unwrap();
        let dot = dot(&spec, Dot::Selection(&graph));
        assert!(dot.contains("nixos (root)") && dot.contains("terraform (check_only)"));
        assert!(dot.contains(r#""production/www" -> "platform/edge" [label="gate: ready\nconnection.host <- address"]"#));
        assert!(dot.contains(r#""platform/edge" -> "production/docs" [style=dashed"#));
        assert_eq!(
            dot.matches(r#""platform/edge" -> "platform/dns""#).count(),
            1
        );
        let plain = json!(graph.targets[2]);
        assert!(plain.get("details").is_none() && plain.get("wave").is_none());
        graph.add_details(&spec).unwrap();
        let nodes = json!(graph.targets);
        assert!(graph.inspection_only);
        assert_eq!(
            nodes[0]["details"],
            json!({
                "wave": 1, "engine": "tofu", "workspace": "default",
                "required_by_roots": ["production/worker", "production/www"]
            })
        );
        assert_eq!(
            nodes[1]["details"],
            json!({
                "wave": 1, "package": "site", "output": "doc", "declared_outputs": {"manual": "path"},
                "resources": ["production/manual"], "services": ["production/reference"]
            })
        );
        assert_eq!(nodes[2]["authority"], "imported");
        assert_eq!(
            nodes[2]["details"],
            json!({
                "wave": 2, "wave_set_by": {"platform/dns": "hard", "production/docs": "after"},
                "required_by_roots": ["production/www"],
                "engine": "terraform", "workspace": "prod", "provider": "edge",
                "resources": ["platform/gateway"],
                "declared_outputs": {"address": "string", "ready": "bool"},
                "readiness_output": "ready"
            })
        );
        assert_eq!(
            nodes[3]["details"],
            json!({
                "wave": 3, "wave_set_by": {"platform/edge": "hard"},
                "check_only": ["platform/dns", "platform/edge"],
                "configuration": "api", "services": ["production/status", "production/website"]
            })
        );
        // Worker requires only DNS, but orders after the selected www.
        assert_eq!(nodes[4]["details"]["wave"], 4);
        assert_eq!(nodes[4]["details"]["check_only"], json!(["platform/dns"]));
        assert_eq!(
            nodes[4]["details"]["wave_set_by"],
            json!({"production/www": "after"})
        );
        assert!(
            Inspection::try_parse_from(["fleet", "graph", "--impact", "--details"])
                .is_err_and(|e| e.kind() == clap::error::ErrorKind::ArgumentConflict)
        );
    }

    #[test]
    fn nix_only_keeps_unplanned_dependencies_and_runtime_references() {
        let mut spec = scoped_spec();
        spec.inspection_only = false;
        let roots = ["production/www", "production/docs", "platform/dns"].map(str::to_owned);
        let mut graph = spec.graph(&roots, None, &[]).unwrap();
        assert!(graph.nix_targets(&spec, false).is_err());
        graph.nix_targets(&spec, true).unwrap();
        graph.add_details(&spec).unwrap();
        let preview = json!(graph);
        assert_eq!(preview["nix_only"], true);
        let nodes = &preview["targets"];
        assert_eq!(nodes[0]["unplanned"], true);
        assert_eq!(nodes[1]["id"], "production/docs");
        assert_eq!(nodes[2]["unplanned"], true);
        assert_eq!(nodes[2]["authority"], "imported");
        assert_eq!(nodes[2]["details"]["readiness_output"], "ready");
        assert_eq!(nodes[3]["details"]["wave"], 3);
        // Selecting DNS independently removes it from imports without granting a write.
        assert_eq!(nodes[0]["authority"], "not_granted");
        assert_eq!(nodes[3]["details"]["check_only"], json!(["platform/edge"]));
        assert!(nodes[2].get("outcome").is_none());
        assert_eq!(
            nodes[3]["inputs"]["connection.host"],
            json!({"from":"platform/edge", "output":"address", "type":"string"})
        );
        let mut terraform = spec.graph(&[], None, &[]).unwrap();
        assert!(terraform.nix_targets(&spec, true).is_err());
        spec.targets
            .get_mut("production/www")
            .unwrap()
            .outputs
            .insert("address".into(), OutputType::String);
        let mut graph = spec.graph(&roots, None, &[]).unwrap();
        assert!(graph.nix_targets(&spec, true).is_err());

        assert!(
            Inspection::try_parse_from(["fleet", "plan", "--details", "--manifest=az.toml"])
                .is_err()
        );
        let args = ["fleet", "plan", "--nix-only"];
        assert!(
            Inspection::try_parse_from(args.into_iter().chain(["--manifest=az.toml"])).is_err()
        );
        let preview = args.into_iter().chain(["--flake=."]);
        assert!(
            Inspection::try_parse_from(
                preview
                    .clone()
                    .chain(["--details", "--status-file=saved.json"])
            )
            .is_ok()
        );
        assert!(
            Inspection::try_parse_from(preview.chain(["--allow=activate:web"]))
                .is_err_and(|e| e.kind() == clap::error::ErrorKind::ArgumentConflict)
        );
        assert!(
            Inspection::try_parse_from(args)
                .is_err_and(|e| e.kind() == clap::error::ErrorKind::MissingRequiredArgument)
        );
    }

    #[test]
    fn cycle_excludes_a_blocked_consumer() {
        let mut spec = scoped_spec();
        // Worker orders after www only when both are selected.
        for (id, dep) in [
            ("production/docs", "production/www"),
            ("production/www", "production/worker"),
        ] {
            spec.targets
                .get_mut(id)
                .unwrap()
                .requires
                .insert(dep.into());
        }
        assert!(spec.graph(&["production/worker".into()], None, &[]).is_ok());
        let error = spec
            .graph(&["production/docs".into()], None, &[])
            .err()
            .unwrap()
            .to_string();
        let (blocked, cycle) = error.split_once("; cycle: ").unwrap();
        assert!(blocked.contains("production/docs"));
        assert!(!cycle.contains("production/docs"));
        assert!(cycle.contains("production/www -> production/worker -> production/www"));
    }

    #[test]
    fn why_follows_only_selected_hard_dependencies() {
        let spec = scoped_spec();
        let roots = ["production/worker", "production/www"].map(str::to_owned);
        let graph = spec.graph(&roots, None, &[]).unwrap();
        let reason = graph.why(&spec, "platform/dns", [].into()).unwrap();
        assert_eq!(json!(reason.roots), json!(roots));
        assert_eq!(
            json!(reason)["check_only"],
            json!(["platform/dns", "platform/edge"])
        );
        assert_eq!(reason.readiness_outputs["platform/edge"], "ready");
        assert_eq!(
            json!(reason)["requires"],
            json!({"platform/edge": ["platform/dns"], "production/worker": ["platform/dns"]})
        );
        assert_eq!(
            json!(reason.dependencies),
            json!({
                "platform/edge": ["platform/dns"],
                "production/worker": ["platform/dns"],
                "production/www": ["platform/edge"]
            })
        );
        assert_eq!(
            json!(reason.inputs),
            json!({"production/www": {
                "connection.host": {"from": "platform/edge", "output": "address", "type": "string"}
            }})
        );
        // Worker orders after www, but does not select it.
        let direct = graph.why(&spec, "production/www", [].into()).unwrap();
        assert_eq!(json!(direct.roots), json!(["production/www"]));
        assert!(direct.dependencies.is_empty());
        assert!(json!(direct).get("inputs").is_none());
        assert!(graph.why(&spec, "production/docs", [].into()).is_err());
        let selected = graph
            .why(&spec, "platform/edge", ["address"].into())
            .unwrap();
        assert_eq!(json!(selected.roots), json!(["production/www"]));
        assert_eq!(json!(selected)["from_output"], "address");
        assert_eq!(json!(selected.check_only), json!(["platform/edge"]));
        let trace = dot(&spec, Dot::Why(&selected));
        assert!(trace.contains(
            r#""production/www" -> "platform/edge" [label="connection.host <- address"]"#
        ));
        assert!(!trace.contains("platform/dns") && !trace.contains("production/worker"));
        let Inspection::Graph { from_output, .. } = Inspection::try_parse_from([
            "fleet",
            "graph",
            "--dot",
            "--why",
            "platform/edge",
            "--from-output",
            "ready",
            "--from-output",
            "address",
        ])
        .unwrap() else {
            unreachable!()
        };
        let names = from_output.iter().map(String::as_str).collect();
        let both = graph.why(&spec, "platform/edge", names).unwrap();
        assert_eq!(json!(both)["from_outputs"], json!(["address", "ready"]));
        assert_eq!(both.by_output["address"], selected.roots);
        assert_eq!(both.readiness_outputs["platform/edge"], "ready");
        assert_eq!(json!(both.inputs), json!(selected.inputs));
        assert!(
            Inspection::try_parse_from([
                "fleet",
                "graph",
                "--why",
                "platform/dns",
                "--allow",
                "apply:platform/dns"
            ])
            .is_err_and(|e| e.kind() == clap::error::ErrorKind::ArgumentConflict)
        );
    }

    #[test]
    fn impact_follows_hard_edges_not_shared_prerequisites_or_ordering() {
        let mut spec = scoped_spec();
        // Removing the address binding would still leave this dependency.
        spec.targets
            .get_mut("production/www")
            .unwrap()
            .requires
            .insert("platform/edge".into());
        let graph = spec.graph(&[], None, &[]).unwrap();
        let impact = spec.impact(graph.roots, [].into()).unwrap();
        assert_eq!(
            json!(impact)["requires"]["production/www"],
            json!(["platform/edge"])
        );
        assert!(impact.inspection_only);
        assert!(json!(impact).get("by_root").is_none());
        assert_eq!(
            json!(impact)["selectors"],
            json!({
                "platform/edge": {"resources": ["platform/gateway"]},
                "production/www": {"services": ["production/status", "production/website"]}
            })
        );
        let downstream = json!(impact.inputs);
        assert_eq!(
            downstream["production/www"]["connection.host"]["output"],
            "address"
        );
        assert_eq!(
            json!(impact.consumers),
            json!({
                "platform/edge": ["platform/dns"],
                "production/worker": ["platform/dns"],
                "production/www": ["platform/edge"]
            })
        );

        let targets = ["platform/edge".to_owned()];
        let graph = spec.graph(&targets, None, &[]).unwrap();
        assert_eq!(
            json!(spec.impact(graph.roots, [].into()).unwrap().consumers),
            json!({
                "production/www": ["platform/edge"]
            })
        );
        spec.roots.insert("platform/edge".into());
        spec.stacks
            .insert("production".into(), ["production/worker".into()].into());
        let producers = ["platform/dns", "platform/edge", "production/docs"].map(str::to_owned);
        let roots = spec.graph(&producers, None, &[]).unwrap().roots;
        assert!(spec.impact(roots.clone(), ["address"].into()).is_err());
        let combined = spec.impact(roots, [].into()).unwrap();
        assert_eq!(
            json!(combined)["affected_project_roots"],
            json!(["platform/edge"])
        );
        assert_eq!(
            json!(combined)["affected_stack_roots"],
            json!({"production": ["production/worker"]})
        );
        let trace = dot(&spec, Dot::Impact(&combined));
        assert!(trace.contains(r#""platform/edge" -> "platform/dns" [label="requires"]"#));
        assert!(trace.contains("production/docs") && !trace.contains("after"));
        assert_eq!(
            json!(combined)["by_root"],
            json!({
                "platform/dns": ["platform/edge", "production/worker", "production/www"],
                "platform/edge": ["production/www"],
                "production/docs": []
            })
        );
        assert_eq!(
            json!(combined.consumers),
            json!({
                "production/worker": ["platform/dns"],
                "production/www": ["platform/edge"]
            })
        );

        // The worker needs the edge to be ready but doesn't use its address.
        let worker = spec.targets.get_mut("production/worker").unwrap();
        worker.requires.insert("platform/edge".into());
        worker.resources.insert("job".into());
        let roots = spec.graph(&targets, None, &[]).unwrap().roots;
        let address = spec.impact(roots.clone(), ["address"].into()).unwrap();
        assert_eq!(json!(address)["from_output"], "address");
        assert!(json!(address).get("readiness_outputs").is_none());
        assert!(json!(address).get("requires").is_none());
        assert!(json!(address).get("affected_project_roots").is_none());
        assert!(json!(address).get("affected_stack_roots").is_none());
        assert_eq!(
            address.selectors.keys().copied().collect::<Vec<_>>(),
            ["production/www"]
        );
        assert_eq!(json!(address.inputs), downstream);
        let trace = dot(&spec, Dot::Impact(&address));
        assert!(trace.contains("production/www") && !trace.contains("production/worker"));
        assert!(trace.contains(r#"label="connection.host <- address""#));
        assert_eq!(
            json!(address.consumers),
            json!({"production/www": ["platform/edge"]})
        );
        let ready = spec.impact(roots.clone(), ["ready"].into()).unwrap();
        assert!(ready.affected_stack_roots["production"].contains("production/worker"));
        assert!(ready.requires["production/www"].contains("platform/edge"));
        assert_eq!(
            json!(ready)["readiness_outputs"],
            json!({"platform/edge": "ready"})
        );
        assert_eq!(
            ready.selectors["production/worker"].resources,
            ["production/job"]
        );
        assert!(json!(ready).get("inputs").is_none());
        let trace = dot(&spec, Dot::Impact(&ready));
        assert!(trace.contains(r#"label="requires\ngate: ready""#) && !trace.contains("address"));
        let both = spec
            .impact(roots.clone(), ["address", "ready"].into())
            .unwrap();
        assert_eq!(
            json!(both)["by_output"],
            json!({
                "address": ["production/www"],
                "ready": ["production/worker", "production/www"]
            })
        );
        assert_eq!(both.consumers, ready.consumers);
        assert_eq!(both.requires, ready.requires);
        assert_eq!(json!(both.inputs), downstream);
        assert!(spec.impact(roots, ["address", "unknown"].into()).is_err());

        let selected = ["platform/edge", "production/worker"].map(str::to_owned);
        let graph = spec.graph(&selected, None, &[]).unwrap();
        let why = |name| graph.why(&spec, "platform/edge", [name].into()).unwrap();
        assert!(why("address").roots.is_empty());
        let ready = why("ready");
        assert_eq!(json!(ready.roots), json!(["production/worker"]));
        assert!(json!(ready).get("check_only").is_none());
        let both = graph
            .why(&spec, "platform/edge", ["address", "ready"].into())
            .unwrap();
        assert_eq!(
            json!(both)["by_output"],
            json!({"address": [], "ready": ["production/worker"]})
        );

        // Without the explicit edge root, worker imports it but never reads its address.
        let worker = spec.graph(&selected[1..], None, &[]).unwrap();
        let unused = worker
            .why(&spec, "platform/edge", ["address"].into())
            .unwrap();
        assert!(unused.check_only.is_empty());
        assert!(
            Inspection::try_parse_from(["fleet", "graph", "--from-output", "address"]).is_err()
        );
        assert!(
            Inspection::try_parse_from([
                "fleet",
                "graph",
                "--impact",
                "--allow",
                "apply:platform/edge"
            ])
            .is_err_and(|e| e.kind() == clap::error::ErrorKind::ArgumentConflict)
        );
    }

    #[test]
    fn local_blockers_follow_waits_not_ordering_or_unattempted_work() {
        let spec = scoped_spec();
        // Planning DNS blocks its consumer, not DNS itself.
        let roots = ["platform/dns".into(), "platform/edge".into()];
        let mut graph = spec.graph(&roots, None, &[]).unwrap();
        graph.targets[0].outcome = Some(Outcome::Planned);
        graph.targets[1].outcome = Some(Outcome::Waiting);
        graph.targets[1].waiting_for.insert("platform/dns");
        graph.summarize_blockers();
        assert_eq!(
            json!(graph.blocked_roots),
            json!({"platform/edge": ["platform/dns"]})
        );

        let roots = ["production/www".into(), "production/worker".into()];
        let mut graph = spec.graph(&roots, None, &[]).unwrap();
        graph.targets[0].outcome = Some(Outcome::Unconfirmed);
        graph.record_stop(&spec);
        assert_eq!(
            json!(graph.blocked_roots),
            json!({"production/www": ["platform/dns"], "production/worker": ["platform/dns"]})
        );
        let nodes = json!(graph.targets);
        assert_eq!(nodes[0]["outcome"], "unconfirmed");
        assert_eq!(nodes[1]["waiting_for"], json!(["platform/dns"]));
        assert_eq!(nodes[2]["waiting_for"], json!(["platform/edge"]));
        assert_eq!(nodes[2]["outcome"], "not_attempted");

        // Edge preflight failed before DNS was assessed. Worker only orders after www.
        let mut graph = spec.graph(&roots, None, &[]).unwrap();
        graph.targets[1].outcome = Some(Outcome::CheckFailed);
        graph.record_stop(&spec);
        assert_eq!(
            json!(graph.blocked_roots),
            json!({"production/www": ["platform/edge"]})
        );
        let nodes = json!(graph.targets);
        assert_eq!(nodes[2]["waiting_for"], json!(["platform/edge"]));
        assert_eq!(nodes[3]["outcome"], "not_attempted");
        assert!(nodes[3].get("waiting_for").is_none());
    }

    #[test]
    fn flake_planning_never_claims_managed_actions() {
        for args in [
            ["plan", "--host", "web"],
            ["status", "--host", "web"],
            ["plan", "--", "--flake"],
            ["deploy", "--host", "web"],
            ["run", "--group", "public"],
        ] {
            assert!(dispatch(&args.map(String::from), Path::new("/absent")).is_none());
        }
    }
}
