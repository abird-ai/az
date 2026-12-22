//! Native Terraform state and saved plans. No implicit backend or project conventions.

use std::collections::BTreeMap;
use std::fs::File;
use std::path::PathBuf;

use anyhow::{Context, Result, bail, ensure};
use az_agent::command::{CommandResult, CommandSpec};
use serde::Deserialize;
use serde_json::Value;
use tempfile::TempDir;

use super::{Driver, Values, program};
use crate::fleet::graph::manifest::{Engine, OutputType, TerraformRoot};
use crate::fleet::terraform::saved_apply_args;

pub(super) struct Project<'a> {
    root: &'a TerraformRoot,
    outputs: &'a BTreeMap<String, OutputType>,
    command: CommandSpec,
    // A second local graph must not interleave two saved-plan sequences.
    _lock: File,
    scratch: TempDir,
}

#[derive(Deserialize)]
struct Export {
    sensitive: bool,
    value: Value,
}

impl<'a> Project<'a> {
    pub fn new(
        root: &'a TerraformRoot,
        path: PathBuf,
        outputs: &'a BTreeMap<String, OutputType>,
    ) -> Result<Self> {
        let engine = match root.engine {
            Engine::Tofu => "tofu",
            Engine::Terraform => "terraform",
        };
        ensure!(path.is_dir(), "expected Terraform directory");
        for file in root.var_files.iter().chain(&root.backend_config) {
            ensure!(file.is_file(), "missing declared Terraform input file");
        }
        let lock = File::open(&path)?;
        lock.try_lock()
            .context("Terraform directory has another writer")?;
        let scratch = tempfile::Builder::new().prefix("az-plan-").tempdir()?;
        let mut command = CommandSpec::new(program(engine)?)
            .current_dir(path)
            .env("TF_DATA_DIR", scratch.path().join("data"))
            .env(
                "TF_WORKSPACE",
                root.workspace.as_deref().unwrap_or("default"),
            )
            .env("TF_INPUT", "0")
            .env("TF_IN_AUTOMATION", "1")
            .env("CHECKPOINT_DISABLE", "1");
        // Don't let a caller profile override locking, plan paths or selection.
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("TF_CLI_ARGS")
                || key.to_string_lossy().starts_with("TF_LOG")
            {
                command = command.env_remove(key);
            }
        }
        Ok(Self {
            root,
            outputs,
            command,
            _lock: lock,
            scratch,
        })
    }

    fn execute(&self, command: CommandSpec, step: &str) -> Result<CommandResult> {
        let output = command.output()?;
        ensure!(
            output.success || (step == "plan" && output.exit_code == Some(2)),
            "Terraform {step} failed (status {:?}); provider diagnostics withheld",
            output.exit_code
        );
        Ok(output)
    }

    fn plan(&self, save: bool) -> Result<bool> {
        let mut plan =
            self.command
                .clone()
                .args(["plan", "-input=false", "-detailed-exitcode", "-lock=true"]);
        for file in &self.root.var_files {
            plan = plan.arg(format!("-var-file={}", file.canonicalize()?.display()));
        }
        let inputs = self.scratch.path().join("inputs.tfvars.json");
        if inputs.exists() {
            plan = plan.arg(format!("-var-file={}", inputs.display()));
        }
        if save {
            plan = plan.arg(format!(
                "-out={}",
                self.scratch.path().join("saved").display()
            ));
        }
        Ok(self.execute(plan, "plan")?.success)
    }

    fn exports(&self) -> Result<Values> {
        if self.outputs.is_empty() {
            return Ok(Values::new());
        }
        let data = self.execute(self.command.clone().args(["output", "-json"]), "output")?;
        ensure!(
            data.stdout_truncated_bytes == 0,
            "truncated Terraform output"
        );
        let mut map: BTreeMap<String, Export> = serde_json::from_str(&data.stdout)
            .map_err(|_| anyhow::anyhow!("invalid Terraform output document"))?;
        self.outputs
            .iter()
            .map(|(key, kind)| {
                let export = map
                    .remove(key)
                    .with_context(|| format!("missing output {key}"))?;
                ensure!(
                    !export.sensitive,
                    "sensitive output {key} cannot cross deployment roots"
                );
                ensure!(kind.accepts(&export.value), "wrong output type for {key}");
                Ok((key.clone(), export.value))
            })
            .collect()
    }
}

impl Driver for Project<'_> {
    fn assess(&mut self, inputs: &Values) -> Result<Option<Values>> {
        let mut init = self
            .command
            .clone()
            .args(["init", "-input=false", "-lockfile=readonly"]);
        for file in &self.root.backend_config {
            init = init.arg(format!(
                "-backend-config={}",
                file.canonicalize()?.display()
            ));
        }
        self.execute(init, "init")?;
        if !inputs.is_empty() {
            let file = File::create_new(self.scratch.path().join("inputs.tfvars.json"))?;
            serde_json::to_writer(file, inputs)?;
        }
        if self.plan(true)? {
            Ok(Some(self.exports()?))
        } else {
            Ok(None)
        }
    }

    fn commit(&mut self) -> Result<()> {
        let saved = self.scratch.path().join("saved");
        ensure!(saved.is_file(), "missing saved plan");
        self.execute(self.command.clone().args(saved_apply_args(&saved)), "apply")?;
        Ok(())
    }

    fn verify(&mut self) -> Result<Values> {
        if !self.plan(false)? {
            bail!("Terraform root still has changes");
        }
        self.exports()
    }
}
