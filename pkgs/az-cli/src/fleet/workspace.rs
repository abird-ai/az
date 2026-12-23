//! Isolated Git worktrees used as fleet execution authority.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use super::repository::{
    CommandRunner, CommitSha, ManagedRepository, RepositoryManager, StagedPatch,
};
use super::run_state::DirectoryIdentity;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExecutionWorkspaceRequest {
    pub source_root: PathBuf,
    pub execution_root: PathBuf,
    pub target: Option<String>,
    pub managed: Option<ManagedRepository>,
    pub allow_dirty: bool,
    pub staged_patch: Option<StagedPatch>,
    /// The caller already entered an isolated worktree created by its parent.
    pub inherited: bool,
}

#[derive(Debug)]
pub struct ExecutionWorkspace {
    pub source_root: PathBuf,
    pub root: PathBuf,
    pub commit: CommitSha,
    owner: Option<DirectoryIdentity>,
}

impl ExecutionWorkspace {
    pub fn is_owned(&self) -> bool {
        self.owner.is_some()
    }

    pub(super) fn create<R: CommandRunner>(
        manager: &mut RepositoryManager<R>,
        source: &Path,
        root: &Path,
        target: &CommitSha,
    ) -> Result<Self> {
        // Git accepts an empty directory. Reserve it exclusively before add,
        // and never turn a caller-supplied path into cleanup authority.
        let owner = DirectoryIdentity::create(root)?;
        let detached = manager.create_detached_worktree_at(source, root, target)?;
        owner.verify(root)?;
        Ok(Self {
            source_root: source.to_owned(),
            root: detached.path,
            commit: detached.commit,
            owner: Some(owner),
        })
    }
}

pub fn prepare_execution_workspace<R: CommandRunner>(
    manager: &mut RepositoryManager<R>,
    request: &ExecutionWorkspaceRequest,
) -> Result<ExecutionWorkspace> {
    if request.inherited {
        if !request.execution_root.is_dir() {
            bail!(
                "inherited execution worktree does not exist: {}",
                request.execution_root.display()
            );
        }
        // Only the parent resolves a user ref and applies staged input. The
        // child must observe the exact snapshot, not resolve a moving ref again.
        let commit = manager.resolve_commit(&request.execution_root, "HEAD")?;
        if !commit.is_full() || request.target.as_deref() != Some(commit.as_str()) {
            bail!("inherited execution worktree HEAD does not match the exact parent commit");
        }
        if request.managed.is_some() || request.staged_patch.is_some() {
            bail!("inherited execution worktree cannot be synchronized or patched again");
        }
        return Ok(ExecutionWorkspace {
            source_root: request.source_root.clone(),
            root: request.execution_root.clone(),
            commit,
            owner: None,
        });
    }

    let fetched = if let Some(managed) = &request.managed {
        if managed.root != request.source_root {
            bail!("managed repository root must equal the selected source root");
        }
        Some(manager.prepare_managed(managed)?.head)
    } else {
        manager.ensure_clean(&request.source_root, request.allow_dirty)?;
        None
    };
    let target = match (request.target.as_deref(), fetched) {
        (None, Some(head)) => head,
        (revision, _) => {
            manager.resolve_commit(&request.source_root, revision.unwrap_or("HEAD"))?
        }
    };

    if let Some(patch) = &request.staged_patch
        && !target.matches_prefix(&patch.base)
    {
        bail!(
            "staged patch base {} does not match requested target {}",
            patch.base.as_str(),
            target.as_str()
        );
    }
    if let Some(parent) = request.execution_root.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("create execution worktree parent {}", parent.display()))?;
    }
    let workspace = ExecutionWorkspace::create(
        manager,
        &request.source_root,
        &request.execution_root,
        &target,
    )?;

    let apply = (|| -> Result<()> {
        if let Some(patch) = &request.staged_patch {
            manager.validate_staged_base(
                &workspace.root,
                workspace.commit.as_str(),
                &patch.base,
            )?;
            manager.apply_staged_patch(&workspace.root, patch)?;
        }
        Ok(())
    })();
    if let Err(action_error) = apply {
        let cleanup = cleanup_execution_workspace(manager, &workspace);
        return match cleanup {
            Ok(()) => Err(action_error),
            Err(cleanup_error) => Err(anyhow::anyhow!(
                "{action_error:#}; execution worktree cleanup also failed: {cleanup_error:#}"
            )),
        };
    }

    Ok(workspace)
}

pub fn cleanup_execution_workspace<R: CommandRunner>(
    manager: &mut RepositoryManager<R>,
    workspace: &ExecutionWorkspace,
) -> Result<()> {
    if let Some(owner) = &workspace.owner {
        owner.verify(&workspace.root)?;
        manager
            .remove_worktree(&workspace.source_root, &workspace.root)
            .with_context(|| format!("remove checkout {}", workspace.root.display()))?;
    }
    Ok(())
}
