//! Fixture only: there is no public `show` for a separately persisted child.
use std::{env, error::Error, path::PathBuf};

use az_cli::workflow_runtime::WorkflowStore;

fn main() -> Result<(), Box<dyn Error>> {
    let root = PathBuf::from(env::args_os().nth(1).ok_or("expected fixture root")?);
    let store = WorkflowStore::read_only(root);
    let parent = store.load("move-A")?;
    let child = store.child_store(parent.id())?.load("move-A--mail")?;
    if parent.items.get("mail") != Some(&child) {
        return Err("embedded and separately persisted child disagree".into());
    }
    println!("{}", child.id);
    Ok(())
}
