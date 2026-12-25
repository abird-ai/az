use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Result, ensure};

use super::{Driver, Values};
use crate::fleet::graph::flake::{ArtifactPlan, NixPackage};
use crate::fleet::graph::manifest::OutputType;
use crate::programs::nix::Nix;

pub(super) struct Package<'a> {
    project: &'a Path,
    nix: Nix,
    package: NixPackage<'a>,
    output: Option<ArtifactPlan<'a>>,
}

impl<'a> Package<'a> {
    pub fn new(
        project: &'a Path,
        nix: &Path,
        package: &'a str,
        exports: &'a BTreeMap<String, OutputType>,
    ) -> Result<Self> {
        Ok(Self {
            project,
            package: NixPackage::new(package, exports)?,
            nix: Nix::new(nix)?,
            output: None,
        })
    }
}

impl Driver for Package<'_> {
    fn assess(&mut self, _: &Values) -> Result<Option<Values>> {
        let output = self.package.resolve(&self.nix, self.project)?;
        let present = self.nix.has_output(output.output_path.as_str())?;
        self.output = Some(output);
        if present {
            Ok(Some(self.verify()?))
        } else {
            Ok(None)
        }
    }

    fn commit(&mut self) -> Result<()> {
        let output = self.output.as_ref().expect("prepared package");
        let installable = output.drv_path.output_installable();
        let built = self
            .nix
            .build_output(self.project, &installable)
            .map_err(|_| anyhow::anyhow!("local Nix artifact build failed"))?;
        ensure!(
            built == Path::new(output.output_path.as_str()),
            "Nix returned a different artifact"
        );
        Ok(())
    }

    fn verify(&mut self) -> Result<Values> {
        let fresh = self.package.resolve(&self.nix, self.project)?;
        ensure!(
            self.output.as_ref() == Some(&fresh)
                && self.nix.has_output(fresh.output_path.as_str())?,
            "Nix artifact changed or unavailable"
        );
        Ok(self
            .package
            .exports
            .keys()
            .map(|k| (k.clone(), fresh.output_path.as_str().into()))
            .collect())
    }
}
