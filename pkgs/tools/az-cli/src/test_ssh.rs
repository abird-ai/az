use std::path::Path;
use std::process::Command;

/// Generate a disposable identity in the test's temporary directory.
pub(crate) fn key_pair(path: &Path, kind: &str, encrypted: bool) -> String {
    let status = Command::new("ssh-keygen")
        .args([
            "-q",
            "-t",
            kind,
            "-C",
            "az bootstrap public key fixture",
            "-N",
        ])
        .arg(if encrypted { "fixture" } else { "" })
        .arg("-f")
        .arg(path)
        .status()
        .unwrap();
    assert!(status.success());
    std::fs::read_to_string(path.with_added_extension("pub"))
        .unwrap()
        .trim_end()
        .to_owned()
}
