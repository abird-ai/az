//! Default journal selection only. Explicit bindings are never reinterpreted.
use std::env;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};

pub(crate) fn state_home() -> Result<PathBuf> {
    let base = match env::var_os("XDG_STATE_HOME").filter(|path| !path.is_empty()) {
        Some(path) => PathBuf::from(path),
        None => PathBuf::from(env::var_os("HOME").context("state needs HOME or XDG_STATE_HOME")?)
            .join(".local/state"),
    };
    ensure!(base.is_absolute(), "state base must be absolute");
    Ok(base)
}

fn workflow_root(canonical: PathBuf, legacy: &Path) -> Result<PathBuf> {
    ensure!(
        !az_agent::state::binding_present(legacy)?,
        "legacy workflow authority exists at {}; explicitly bind it or complete the fenced cutover",
        legacy.display()
    );
    match canonical.symlink_metadata() {
        Ok(meta) => ensure!(
            meta.is_dir(),
            "expected a real workflow directory at {}",
            canonical.display()
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("inspect workflow authority"),
    }
    Ok(canonical)
}

pub fn standalone() -> Result<PathBuf> {
    let base = state_home()?;
    workflow_root(
        base.join("abird/az/workflow"),
        &base.join("abird-host-manager"),
    )
}

pub fn local_run(checkout: &Path, name: &str) -> Result<PathBuf> {
    validate_local_run_name(name)?;
    let base = checkout.join(".agents/runs").join(name);
    workflow_root(base.join("az"), &base.join("host-manager"))
}

pub fn validate_local_run_name(name: &str) -> Result<()> {
    if name.is_empty()
        || name.len() > 128
        || name == "locks"
        || name.starts_with('-')
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    {
        bail!(
            "--local-run must be 1-128 lowercase letters, digits, or non-leading hyphens, and cannot be 'locks'"
        );
    }
    Ok(())
}
