use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Result, ensure};
use serde::Deserialize;

use super::{Driver, Values};
use crate::fleet::build::NixStorePath;
use crate::fleet::graph::manifest::OutputType;
use crate::programs::nix::Nix;

#[derive(Deserialize, Eq, PartialEq)]
struct Output {
    drv: String,
    path: String,
}

pub(super) struct Package<'a> {
    project: &'a Path,
    nix: Nix,
    installable: String,
    output: Option<Output>,
    exports: &'a BTreeMap<String, OutputType>,
}

impl<'a> Package<'a> {
    pub fn new(
        project: &'a Path,
        nix: &Path,
        package: &str,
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
            project,
            nix: Nix::new(nix)?,
            installable: format!(".#{package}"),
            output: None,
            exports,
        })
    }

    fn resolve(&self) -> Result<Output> {
        let output: Output = serde_json::from_value(self.nix.eval_metadata_at(self.project, &self.installable,
            "p: assert p.type == \"derivation\" && p.outputName == \"out\"; { drv = p.drvPath; path = p.outPath; }")?)?;
        NixStorePath::derivation(&output.drv)?;
        NixStorePath::closure_output(&output.path)?;
        Ok(output)
    }
}

impl Driver for Package<'_> {
    fn assess(&mut self, _: &Values) -> Result<Option<Values>> {
        let output = self.resolve()?;
        let present = self.nix.has_output(&output.path)?;
        self.output = Some(output);
        if present {
            Ok(Some(self.verify()?))
        } else {
            Ok(None)
        }
    }

    fn commit(&mut self) -> Result<()> {
        let output = self.output.as_ref().expect("prepared package");
        let installable = NixStorePath::derivation(&output.drv)?.output_installable();
        let built = self
            .nix
            .build_output(self.project, &installable)
            .map_err(|_| anyhow::anyhow!("local Nix artifact build failed"))?;
        ensure!(
            built == Path::new(&output.path),
            "Nix returned a different artifact"
        );
        Ok(())
    }

    fn verify(&mut self) -> Result<Values> {
        let fresh = self.resolve()?;
        ensure!(
            self.output.as_ref() == Some(&fresh) && self.nix.has_output(&fresh.path)?,
            "Nix artifact changed or unavailable"
        );
        Ok(self
            .exports
            .keys()
            .map(|k| (k.clone(), fresh.path.clone().into()))
            .collect())
    }
}
