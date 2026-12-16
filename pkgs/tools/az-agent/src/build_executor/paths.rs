//! User fleet journals and installed service stores are independent authorities.
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};

const OLD_EXECUTOR: &str = "abird/abird-host-agent/owned-build";
pub(super) const SOURCES: &str = "az/executor/data/sources";
pub(super) const CAPTURE: &str = "az/capture";

fn check_base(base: &Path, retired: &str) -> Result<()> {
    ensure!(base.is_absolute(), "AZ state or data base must be absolute");
    let old = base.join(retired);
    ensure!(
        !crate::state::binding_present(&old)?,
        "retained build authority at {}; keep its original generation pinned",
        old.display()
    );
    Ok(())
}

pub fn fleet_root(state_home: &Path) -> Result<PathBuf> {
    check_base(state_home, "abird/abird-host-manager/fleet-owned")?;
    Ok(state_home.join("abird/az/fleet"))
}

pub(super) fn check_capture(state: &Path) -> Result<()> {
    ensure!(state.ends_with(CAPTURE), "invalid capture state root");
    let base = state
        .ancestors()
        .nth(2)
        .context("missing capture state base")?;
    check_base(base, "abird/abird-host-manager/owned-capture")
}

pub fn state_root(base: &Path) -> Result<PathBuf> {
    check_base(base, OLD_EXECUTOR)?;
    Ok(base.join("az/executor/state"))
}

pub fn data_root(base: &Path) -> Result<PathBuf> {
    if base == Path::new("/var/lib") {
        // The previous default put data on a separately named base.
        check_base(Path::new("/var/lib/abird-data"), OLD_EXECUTOR)?;
    }
    check_base(base, OLD_EXECUTOR)?;
    Ok(base.join(SOURCES))
}

pub(super) fn installed_state_root() -> Result<PathBuf> {
    state_root(Path::new(
        &std::env::var_os("XDG_STATE_HOME").context("executor state base required")?,
    ))
}

pub(super) fn installed_data_root() -> Result<PathBuf> {
    data_root(Path::new(
        &std::env::var_os("XDG_DATA_HOME").context("executor data base required")?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_stores_never_adopt_or_replace_retained_authorities() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        assert_eq!(state_root(base).unwrap(), base.join("az/executor/state"));
        assert_eq!(
            data_root(base).unwrap(),
            base.join("az/executor/data/sources")
        );
        assert_eq!(fleet_root(base).unwrap(), base.join("abird/az/fleet"));
        assert!(state_root(Path::new("relative")).is_err());
        assert!(data_root(Path::new("")).is_err());
        std::fs::create_dir_all(base.join(OLD_EXECUTOR)).unwrap();
        assert!(state_root(base).is_err());
        assert!(data_root(base).is_err());
        let old = base.join("abird/abird-host-manager/fleet-owned");
        std::fs::create_dir_all(old.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink("missing", old).unwrap();
        assert!(fleet_root(base).is_err());
        let capture = base.join(CAPTURE);
        check_capture(&capture).unwrap();
        std::fs::create_dir(base.join("abird/abird-host-manager/owned-capture")).unwrap();
        assert!(check_capture(&capture).is_err());
        assert!(!base.join("abird/az").exists());
    }
}
