use std::ffi::CString;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::instance::{InstanceControlAction, InstanceControlRequest, validate_instance_control};
use crate::service::ServiceTarget;
use crate::sha256::digest_bytes;

static TEMP_FILE_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// A dangling peer is still a binding. Only ENOENT establishes absence.
pub fn binding_present(path: &Path) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error).with_context(|| format!("inspect authority {}", path.display())),
    }
}

fn directory_parent(directory: &Path) -> Result<&Path> {
    if directory.is_absolute()
        && !directory
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir))
        && let Some(parent) = directory.parent()
    {
        return Ok(parent);
    }
    bail!("host-agent admission requires a non-root absolute directory");
}

/// Read-only enrollment/retirement proof; never interpret or remove retained state.
pub fn require_pristine_directory(directory: &Path, allow_state_lock: bool) -> Result<()> {
    directory_parent(directory)?;
    // Inspect ancestors first: a dangling parent or lookup error is not absence.
    for ancestor in directory.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let metadata = match fs::symlink_metadata(ancestor) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => {
                return Err(error).with_context(|| {
                    format!("inspect host-agent directory {}", ancestor.display())
                });
            }
        };
        let metadata = if ancestor != directory && metadata.is_symlink() {
            fs::metadata(ancestor)
                .with_context(|| format!("inspect host-agent directory {}", ancestor.display()))?
        } else {
            metadata
        };
        if !metadata.is_dir() {
            bail!("retained host-agent state: {}", ancestor.display());
        }
    }
    lock_pristine_directory(directory, allow_state_lock, None).map(drop)
}

fn relocation_path(path: &Path, owner: u32, create_parents: bool) -> Result<CString> {
    let parent = directory_parent(path)?;
    if path.components().collect::<PathBuf>().as_os_str() != path.as_os_str() {
        bail!("non-normalized agent state path: {}", path.display());
    }
    for dir in parent.ancestors().collect::<Vec<_>>().into_iter().rev() {
        if create_parents && !binding_present(dir)? {
            use std::os::unix::fs::PermissionsExt;
            // User managers must reach the hold gates even under a private umask.
            fs::DirBuilder::new().mode(0o755).create(dir)?;
            fs::set_permissions(dir, fs::Permissions::from_mode(0o755))?;
        }
        let info = dir.symlink_metadata()?;
        // A sticky ancestor protects the trusted child below it. Neither
        // endpoint's immediate parent may be writable by other accounts.
        let sticky_ancestor = dir != parent && info.mode() & 0o1000 != 0;
        if !info.is_dir()
            || (info.uid() != 0 && info.uid() != owner)
            || (info.mode() & 0o022 != 0 && !sticky_ancestor)
        {
            bail!("untrusted agent state parent: {}", dir.display());
        }
    }
    Ok(CString::new(path.as_os_str().as_encoded_bytes())?)
}

/// Hold a shared lease for an installed command or an exclusive one to move.
pub(crate) fn lease_directory(path: &Path, exclusive: bool) -> Result<File> {
    let directory = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)
        .with_context(|| format!("open installed agent state {}", path.display()))?;
    if exclusive {
        directory
            .try_lock()
            .context("cannot exclude agent writers")?;
    } else {
        directory
            .try_lock_shared()
            .context("agent state relocation in progress")?;
    }
    // A reader may have paused between open and flock across a rename.
    let held = directory.metadata()?;
    let current = path.symlink_metadata()?;
    if (held.dev(), held.ino()) != (current.dev(), current.ino()) {
        bail!("agent state moved: {}", path.display());
    }
    Ok(directory)
}

// A deferred boot keeps the same authority. As for relocation, an idle
// execution mutex is harmless, but no retained work may cross the boundary.
pub(crate) fn require_idle_for_boot(directory: &Path) -> Result<()> {
    let root = directory.symlink_metadata()?;
    if !root.is_dir() || root.uid() != unsafe { libc::geteuid() } || root.mode() & 0o022 != 0 {
        bail!("untrusted agent state: {}", directory.display());
    }
    lock_pristine_directory(directory, true, Some(&root)).map(drop)
}

/// The caller binds both paths to the reviewed configurations before relocation.
pub fn relocate_directory(source: &Path, destination: &Path) -> Result<()> {
    let owner = unsafe { libc::geteuid() };
    let from = relocation_path(source, owner, false)?;
    if destination.starts_with(source) {
        bail!("destination inside agent state");
    }
    let directory = lease_directory(source, true)?;
    let held = directory.metadata()?;
    if held.uid() != owner || held.mode() & 0o022 != 0 {
        bail!("untrusted agent state: {}", source.display());
    }
    let _locks = lock_pristine_directory(source, true, Some(&held))?;
    let to = relocation_path(destination, owner, true)?;
    // One syscall also rejects dangling destinations and cross-mount moves.
    let result = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if result != 0 {
        return Err(std::io::Error::last_os_error()).with_context(|| {
            format!(
                "relocate agent state {} to {}",
                source.display(),
                destination.display()
            )
        });
    }
    Ok(())
}

fn lock_pristine_directory(
    directory: &Path,
    allow_state_lock: bool,
    trusted_root: Option<&fs::Metadata>,
) -> Result<Vec<(PathBuf, File)>> {
    let mut mutexes = Vec::new();
    if allow_state_lock {
        let jobs = crate::job::JobStore::new(directory);
        mutexes.extend([directory.join("state.lock"), jobs.job_lock_path()]);
        if trusted_root.is_some() {
            mutexes.push(jobs.execution_lock_path());
        }
    }
    // Lock each existing mutex before enumerating its directory. In particular,
    // a writer must not finish a job between a buffered readdir and our lock.
    let mut locks = Vec::new();
    let mut pending = vec![directory.to_owned()];
    while let Some(path) = pending.pop() {
        for mutex in mutexes.extract_if(.., |p| p.parent() == Some(&path)) {
            if !binding_present(&mutex)? {
                continue;
            }
            let info = mutex.symlink_metadata()?;
            if !info.is_file() {
                bail!("retained host-agent state: {}", mutex.display());
            }
            let lock = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(&mutex)
                .with_context(|| format!("inspect agent mutex {}", mutex.display()))?;
            lock.try_lock()
                .with_context(|| format!("cannot exclude agent writer at {}", mutex.display()))?;
            let held = lock.metadata()?;
            if (held.dev(), held.ino()) != (info.dev(), info.ino())
                || held.nlink() != 1
                || held.len() != 0
                || held.uid() != directory.metadata()?.uid()
            {
                bail!("retained host-agent state: {}", mutex.display());
            }
            locks.push((mutex, lock));
        }
        for entry in fs::read_dir(&path)
            .with_context(|| format!("inspect host-agent directory {}", path.display()))?
        {
            let entry = entry
                .with_context(|| format!("inspect host-agent directory {}", path.display()))?;
            let metadata = entry
                .metadata()
                .with_context(|| format!("inspect host-agent state {}", entry.path().display()))?;
            let path = entry.path();
            if let Some(root) = trusted_root
                && (metadata.uid() != root.uid()
                    || metadata.dev() != root.dev()
                    || metadata.mode() & 0o022 != 0)
            {
                bail!("untrusted agent state: {}", path.display());
            }
            if let Some((_, lock)) = locks.iter().find(|(mutex, _)| *mutex == path) {
                let held = lock.metadata()?;
                if (held.dev(), held.ino()) != (metadata.dev(), metadata.ino()) {
                    bail!("retained host-agent state: {}", path.display());
                }
            } else if metadata.is_dir() {
                pending.push(path);
            } else {
                bail!("retained host-agent state: {}", path.display());
            }
        }
    }
    Ok(locks)
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Timestamp {
    pub seconds: u64,
    pub nanoseconds: u32,
}

impl Timestamp {
    pub(crate) fn now() -> Result<Self> {
        let duration = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .context("system clock is before the Unix epoch")?;
        Ok(Self {
            seconds: duration.as_secs(),
            nanoseconds: duration.subsec_nanos(),
        })
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct HoldRecord {
    pub schema_version: u32,
    pub resource: String,
    pub transaction_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declaration_id: Option<String>,
    pub services: Vec<ServiceTarget>,
    /// Optional non-systemd enforcement replayed at boot while this hold owns
    /// an Incus endpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_gate: Option<InstanceControlRequest>,
    /// Immutable projection lineage when this hold is owned by the shared
    /// phase-projection protocol. Runtime-only holds leave this empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projection: Option<ActivationReleaseEvidence>,
    pub acquired_at: Timestamp,
}

#[derive(Debug, Serialize)]
pub struct AcquireOutcome {
    pub changed: bool,
    pub hold: HoldRecord,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct DeclarationRelease {
    pub schema_version: u32,
    pub resource: String,
    pub declaration_id: String,
    pub transaction_id: String,
    pub projection: ActivationReleaseEvidence,
    pub released_at: Timestamp,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ActivationReleaseEvidence {
    pub intent_digest: String,
    pub projection_digest: String,
    pub generation: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activation_requirement_digest: Option<String>,
}

impl ActivationReleaseEvidence {
    fn validate(&self) -> Result<()> {
        validate_sha256("release intent digest", &self.intent_digest)?;
        validate_sha256("release projection digest", &self.projection_digest)?;
        if self.generation == 0 {
            bail!("release projection generation must be greater than zero");
        }
        if let Some(digest) = &self.activation_requirement_digest {
            validate_sha256("release activation requirement digest", digest)?;
        }
        Ok(())
    }
}

#[derive(Debug, Serialize)]
pub struct ReleaseOutcome {
    pub changed: bool,
    pub resource: String,
    pub transaction_id: String,
    pub held: bool,
    pub services_started: bool,
}

#[derive(Debug, Serialize)]
pub struct HoldStatus {
    pub resource: String,
    pub held: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hold: Option<HoldRecord>,
}

#[derive(Clone, Debug)]
pub struct StateStore {
    root: PathBuf,
}

impl StateStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Stable path suitable for Nix-generated systemd cold-start conditions.
    pub fn hold_path(&self, resource: &str) -> PathBuf {
        self.holds_dir().join(hold_file_name(resource))
    }

    /// Stable runtime latch consumed by Nix-generated systemd conditions.
    pub fn declaration_release_path(&self, resource: &str, declaration_id: &str) -> PathBuf {
        self.releases_dir()
            .join(digest_bytes(resource.as_bytes()))
            .join(format!("{}.json", digest_bytes(declaration_id.as_bytes())))
    }

    /// Stable per-resource start capability. Its content remains bound to the
    /// exact projection evidence, while the stable path lets an already
    /// deployed unit admit an authorized runtime activation without requiring
    /// a new Nix generation first. Acquiring a new hold clears it.
    pub fn activation_authorization_path(&self, resource: &str) -> PathBuf {
        self.root
            .join("activation-authorizations")
            .join(format!("{}.json", digest_bytes(resource.as_bytes())))
    }

    pub fn declaration_release(
        &self,
        resource: &str,
        declaration_id: &str,
    ) -> Result<Option<DeclarationRelease>> {
        validate_identifier("resource", resource)?;
        validate_identifier("declaration ID", declaration_id)?;
        let _lock = self.read_lock()?;
        self.read_declaration_release_unlocked(resource, declaration_id)
    }

    /// A release records history. Only an unheld resource with the matching
    /// start grant is still admitted, including on a cache hit in the job store.
    pub(crate) fn current_activation(
        &self,
        resource: &str,
        transaction_id: &str,
        declaration_id: &str,
        evidence: &ActivationReleaseEvidence,
    ) -> Result<DeclarationRelease> {
        validate_identifier("resource", resource)?;
        validate_identifier("declaration ID", declaration_id)?;
        let _lock = self.read_lock()?;
        if self.read_hold_unlocked(resource)?.is_some() {
            bail!("resource {resource:?} is still held");
        }
        self.current_activation_unlocked(resource, transaction_id, declaration_id, evidence)
    }

    fn current_activation_unlocked(
        &self,
        resource: &str,
        transaction_id: &str,
        declaration_id: &str,
        evidence: &ActivationReleaseEvidence,
    ) -> Result<DeclarationRelease> {
        let release = self
            .read_declaration_release_unlocked(resource, declaration_id)?
            .with_context(|| {
                format!("resource {resource:?} has no exact projected release evidence")
            })?;
        if release.transaction_id != transaction_id || &release.projection != evidence {
            bail!("resource {resource:?} release does not match the exact activation job");
        }
        let grant = fs::read(self.activation_authorization_path(resource))
            .with_context(|| format!("read current activation grant for {resource:?}"))?;
        let current: ActivationReleaseEvidence = serde_json::from_slice(&grant)
            .with_context(|| format!("parse current activation grant for {resource:?}"))?;
        if &current != evidence {
            bail!("resource {resource:?} no longer has this activation grant");
        }
        Ok(release)
    }

    pub fn acquire_and_apply<F>(
        &self,
        resource: &str,
        transaction_id: &str,
        services: Vec<ServiceTarget>,
        apply: F,
    ) -> Result<AcquireOutcome>
    where
        F: FnOnce(&HoldRecord) -> Result<()>,
    {
        self.acquire(resource, transaction_id, services, None, apply)
    }

    /// Acquire the exact hold represented by one immutable projection. The
    /// retained lineage prevents runtime-only commands from consuming a
    /// projection-owned capability and permits only monotonic phase updates.
    pub fn acquire_projected_and_apply<F>(
        &self,
        resource: &str,
        projection_id: &str,
        declaration_id: &str,
        services: Vec<ServiceTarget>,
        evidence: ActivationReleaseEvidence,
        apply: F,
    ) -> Result<AcquireOutcome>
    where
        F: FnOnce(&HoldRecord) -> Result<()>,
    {
        evidence.validate()?;
        validate_identifier("declaration ID", declaration_id)?;
        self.acquire(
            resource,
            projection_id,
            services,
            Some((declaration_id, evidence)),
            apply,
        )
    }

    /// Validate that one incoming projection may succeed the durable evidence
    /// already bound to this resource without changing the hold. NixOS uses
    /// this at its pre-switch boundary so a stale system generation is refused
    /// before `/run/current-system` or any projected latch can move backward.
    pub fn preflight_projection_successor(
        &self,
        resource: &str,
        evidence: &ActivationReleaseEvidence,
    ) -> Result<()> {
        validate_identifier("resource", resource)?;
        evidence.validate()?;
        self.with_lock(|| {
            let Some(hold) = self.read_hold_unlocked(resource)? else {
                return Ok(());
            };
            if let Some(existing) = &hold.projection {
                validate_projection_successor(existing, evidence)?;
            }
            Ok(())
        })
    }

    fn acquire<F>(
        &self,
        resource: &str,
        transaction_id: &str,
        services: Vec<ServiceTarget>,
        binding: Option<(&str, ActivationReleaseEvidence)>,
        apply: F,
    ) -> Result<AcquireOutcome>
    where
        F: FnOnce(&HoldRecord) -> Result<()>,
    {
        validate_identifier("resource", resource)?;
        validate_identifier("transaction ID", transaction_id)?;
        reject_duplicate_services(&services)?;
        let (declaration_id, projection) = binding.unzip();

        self.with_lock(|| {
            if let Some(id) = declaration_id
                && binding_present(&self.declaration_release_path(resource, id))?
            {
                bail!("declaration {id:?} for resource {resource:?} was already released");
            }
            let (changed, hold) = match self.read_hold_unlocked(resource)? {
                Some(mut existing) => {
                    if existing.transaction_id != transaction_id {
                        bail!(
                            "resource {resource:?} is held by transaction {:?}, not {:?}",
                            existing.transaction_id, transaction_id
                        );
                    }
                    if let Some(held) = &existing.projection {
                        let requested = projection.as_ref().with_context(|| {
                            format!("resource {resource:?} is projection-owned; use an exact projected hold operation")
                        })?;
                        validate_projection_successor(held, requested)?;
                        if existing.declaration_id.as_deref() != declaration_id {
                            bail!("resource {resource:?} is bound to a different hold epoch");
                        }
                    }
                    let mut changed = false;
                    if existing.services != services {
                        if services.is_empty() {
                            // A reservation must not erase targets learned after deploy.
                        } else if existing.services.is_empty() {
                            existing.services = services;
                            changed = true;
                        } else {
                            bail!(
                                "resource {resource:?} already has different service targets for transaction {transaction_id:?}"
                            );
                        }
                    }
                    if existing.projection != projection {
                        existing.declaration_id = declaration_id.map(str::to_owned);
                        existing.projection = projection;
                        changed = true;
                    }
                    if changed {
                        self.write_hold_unlocked(&existing)?;
                    } else {
                        // A durable hold excludes any prior start capability.
                        self.remove_activation_authorization_unlocked(resource)?;
                    }
                    (changed, existing)
                }
                None => {
                    let hold = HoldRecord {
                        schema_version: 1,
                        resource: resource.to_owned(),
                        transaction_id: transaction_id.to_owned(),
                        declaration_id: declaration_id.map(str::to_owned),
                        services,
                        instance_gate: None,
                        projection,
                        acquired_at: Timestamp::now()?,
                    };
                    self.write_hold_unlocked(&hold)?;
                    (true, hold)
                }
            };
            apply(&hold)?;
            Ok(AcquireOutcome { changed, hold })
        })
    }

    /// Activate only the exact projection-owned hold epoch and persist its
    /// release marker as the cold-start authority.
    pub fn activate_projected_and_apply<T, F>(
        &self,
        resource: &str,
        transaction_id: &str,
        declaration_id: &str,
        services: &[ServiceTarget],
        evidence: ActivationReleaseEvidence,
        apply: F,
    ) -> Result<(ReleaseOutcome, T)>
    where
        F: FnOnce() -> Result<T>,
    {
        evidence.validate()?;
        validate_identifier("resource", resource)?;
        validate_identifier("transaction ID", transaction_id)?;
        validate_identifier("declaration ID", declaration_id)?;
        reject_duplicate_services(services)?;

        self.with_lock(|| {
            let Some(hold) = self.read_hold_unlocked(resource)? else {
                self.current_activation_unlocked(resource, transaction_id, declaration_id, &evidence)?;
                let result = match apply() {
                    Ok(result) => result,
                    Err(error) => {
                        self.remove_activation_authorization_unlocked(resource)?;
                        return Err(error);
                    }
                };
                return Ok((
                    ReleaseOutcome {
                        changed: false,
                        resource: resource.to_owned(),
                        transaction_id: transaction_id.to_owned(),
                        held: false,
                        services_started: true,
                    },
                    result,
                ));
            };
            if hold.transaction_id != transaction_id {
                bail!(
                    "refusing to activate resource {resource:?}: held by transaction {:?}, not {:?}",
                    hold.transaction_id,
                    transaction_id
                );
            }
            if hold.declaration_id.as_deref() != Some(declaration_id) {
                bail!(
                    "resource {resource:?} is associated with declaration {:?}, not {declaration_id:?}",
                    hold.declaration_id
                );
            }
            if hold.services != services {
                bail!(
                    "resource {resource:?} has different service targets for transaction {transaction_id:?}"
                );
            }
            let held = hold.projection.as_ref().context("activation requires a projected hold")?;
            validate_projection_successor(held, &evidence)?;

            self.write_declaration_release_unlocked(
                resource,
                declaration_id,
                transaction_id,
                evidence.clone(),
            )?;
            self.write_activation_authorization_unlocked(resource, &evidence)?;
            // A host aggregate is also the regular, global safety condition on
            // each child unit. Systemd cannot express `(resource unheld OR
            // resource authorized) AND (host unheld OR host authorized)` with
            // trigger conditions. Release the exact host hold after persisting
            // its capability, before starting children, and restore it if the
            // start attempt fails. Service/resource holds keep their narrower
            // authorization-gated start-before-release behavior.
            let release_before_apply = resource.starts_with("host:");
            if release_before_apply {
                fs::remove_file(self.hold_path(resource))
                    .with_context(|| format!("release host hold for {resource:?}"))?;
                sync_directory(&self.holds_dir())?;
            }
            let result = match apply() {
                Ok(result) => result,
                Err(error) => {
                    if release_before_apply {
                        self.write_hold_unlocked(&hold)?;
                    }
                    self.remove_activation_authorization_unlocked(resource)?;
                    self.remove_declaration_release_unlocked(resource, declaration_id)?;
                    return Err(error);
                }
            };
            if !release_before_apply {
                fs::remove_file(self.hold_path(resource))
                    .with_context(|| format!("release hold for {resource:?}"))?;
                sync_directory(&self.holds_dir())?;
            }
            Ok((
                ReleaseOutcome {
                    changed: true,
                    resource: resource.to_owned(),
                    transaction_id: transaction_id.to_owned(),
                    held: false,
                    services_started: true,
                },
                result,
            ))
        })
    }

    pub fn activate_and_apply<T, F>(
        &self,
        resource: &str,
        transaction_id: &str,
        services: &[ServiceTarget],
        apply: F,
    ) -> Result<(ReleaseOutcome, T)>
    where
        F: FnOnce() -> Result<T>,
    {
        validate_identifier("resource", resource)?;
        validate_identifier("transaction ID", transaction_id)?;
        reject_duplicate_services(services)?;

        self.with_lock(|| {
            let hold = self.read_hold_unlocked(resource)?;
            let changed = if let Some(hold) = hold {
                if hold.projection.is_some() {
                    bail!(
                        "resource {resource:?} is projection-owned; use an exact projected activation"
                    );
                }
                if hold.transaction_id != transaction_id {
                    bail!(
                        "refusing to activate resource {resource:?}: held by transaction {:?}, not {:?}",
                        hold.transaction_id,
                        transaction_id
                    );
                }
                if hold.services != services {
                    bail!(
                        "resource {resource:?} has different service targets for transaction {transaction_id:?}"
                    );
                }
                fs::remove_file(self.hold_path(resource))
                    .with_context(|| format!("release hold for {resource:?}"))?;
                sync_directory(&self.holds_dir())?;
                true
            } else {
                false
            };

            let result = apply()?;
            Ok((
                ReleaseOutcome {
                    changed,
                    resource: resource.to_owned(),
                    transaction_id: transaction_id.to_owned(),
                    held: false,
                    services_started: true,
                },
                result,
            ))
        })
    }

    /// Run an owner-authorized activation while the hold is still durable, then
    /// release it only after the activation and its verification succeed.
    /// This is used for non-systemd resources such as whole Incus instances,
    /// where the controlled start can safely bypass its own hold but every
    /// unrelated start path must continue to observe it.
    pub fn activate_after_apply<T, F>(
        &self,
        resource: &str,
        transaction_id: &str,
        services: &[ServiceTarget],
        apply: F,
    ) -> Result<(ReleaseOutcome, T)>
    where
        F: FnOnce() -> Result<T>,
    {
        validate_identifier("resource", resource)?;
        validate_identifier("transaction ID", transaction_id)?;
        reject_duplicate_services(services)?;

        self.with_lock(|| {
            let hold = self
                .read_hold_unlocked(resource)?
                .with_context(|| format!("resource {resource:?} is not held for activation"))?;
            if hold.transaction_id != transaction_id {
                bail!(
                    "refusing to activate resource {resource:?}: held by transaction {:?}, not {:?}",
                    hold.transaction_id,
                    transaction_id
                );
            }
            if hold.projection.is_some() {
                bail!(
                    "resource {resource:?} is projection-owned; use an exact projected activation"
                );
            }
            if hold.services != services {
                bail!(
                    "resource {resource:?} has different service targets for transaction {transaction_id:?}"
                );
            }

            let result = apply()?;
            fs::remove_file(self.hold_path(resource))
                .with_context(|| format!("release hold for {resource:?}"))?;
            sync_directory(&self.holds_dir())?;
            Ok((
                ReleaseOutcome {
                    changed: true,
                    resource: resource.to_owned(),
                    transaction_id: transaction_id.to_owned(),
                    held: false,
                    services_started: true,
                },
                result,
            ))
        })
    }

    /// Attach the exact Incus stop operation to an owned hold before the first
    /// stop attempt. Boot reconciliation can then re-enforce the gate even if
    /// the manager, agent process, or controller disappears mid-operation.
    pub fn attach_instance_gate(
        &self,
        resource: &str,
        transaction_id: &str,
        request: InstanceControlRequest,
    ) -> Result<bool> {
        validate_identifier("resource", resource)?;
        validate_identifier("transaction ID", transaction_id)?;
        validate_instance_control(&request)?;
        if !matches!(&request.operation, InstanceControlAction::Stop { .. }) {
            bail!("instance hold gate must be a stop operation");
        }

        self.with_lock(|| {
            let mut hold = self
                .read_hold_unlocked(resource)?
                .with_context(|| format!("resource {resource:?} is not held for instance gate"))?;
            if hold.transaction_id != transaction_id {
                bail!(
                    "refusing to gate resource {resource:?}: held by transaction {:?}, not {:?}",
                    hold.transaction_id,
                    transaction_id
                );
            }
            match &hold.instance_gate {
                Some(existing) if existing != &request => bail!(
                    "resource {resource:?} already has a different Incus gate for transaction {transaction_id:?}"
                ),
                Some(_) => Ok(false),
                None => {
                    hold.instance_gate = Some(request);
                    self.write_hold_unlocked(&hold)?;
                    Ok(true)
                }
            }
        })
    }

    pub fn release(&self, resource: &str, transaction_id: &str) -> Result<ReleaseOutcome> {
        validate_identifier("resource", resource)?;
        validate_identifier("transaction ID", transaction_id)?;

        self.with_lock(|| {
            let Some(hold) = self.read_hold_unlocked(resource)? else {
                return Ok(ReleaseOutcome {
                    changed: false,
                    resource: resource.to_owned(),
                    transaction_id: transaction_id.to_owned(),
                    held: false,
                    services_started: false,
                });
            };
            if hold.transaction_id != transaction_id {
                bail!(
                    "refusing to release resource {resource:?}: held by transaction {:?}, not {:?}",
                    hold.transaction_id,
                    transaction_id
                );
            }
            if hold.projection.is_some() {
                bail!("resource {resource:?} is projection-owned; use an exact projected release");
            }

            fs::remove_file(self.hold_path(resource))
                .with_context(|| format!("release hold for {resource:?}"))?;
            sync_directory(&self.holds_dir())?;
            Ok(ReleaseOutcome {
                changed: true,
                resource: resource.to_owned(),
                transaction_id: transaction_id.to_owned(),
                held: false,
                services_started: false,
            })
        })
    }

    /// Release one exact projection-owned hold epoch without activating the
    /// resource. The retained evidence makes the operation idempotent across
    /// agent and deploy reconciliation and prevents a stale unhold projection
    /// from releasing a later hold epoch.
    pub fn release_projected(
        &self,
        resource: &str,
        projection_id: &str,
        declaration_id: &str,
        evidence: ActivationReleaseEvidence,
    ) -> Result<ReleaseOutcome> {
        validate_identifier("resource", resource)?;
        validate_identifier("projection ID", projection_id)?;
        validate_identifier("declaration ID", declaration_id)?;
        evidence.validate()?;

        self.with_lock(|| {
            let Some(hold) = self.read_hold_unlocked(resource)? else {
                let release = self
                    .read_declaration_release_unlocked(resource, declaration_id)?
                    .with_context(|| {
                        format!(
                            "resource {resource:?} has neither its exact hold nor release evidence"
                        )
                    })?;
                if release.transaction_id != projection_id
                    || release.projection != evidence
                {
                    bail!(
                        "resource {resource:?} release does not match the exact unhold projection"
                    );
                }
                return Ok(ReleaseOutcome {
                    changed: false,
                    resource: resource.to_owned(),
                    transaction_id: projection_id.to_owned(),
                    held: false,
                    services_started: false,
                });
            };
            if hold.transaction_id != projection_id {
                bail!(
                    "refusing to release resource {resource:?}: held by transaction {:?}, not {:?}",
                    hold.transaction_id,
                    projection_id
                );
            }
            if hold.declaration_id.as_deref() != Some(declaration_id) {
                bail!(
                    "resource {resource:?} is associated with declaration {:?}, not {declaration_id:?}",
                    hold.declaration_id
                );
            }
            let held_projection = hold.projection.as_ref().with_context(|| {
                format!("resource {resource:?} is not bound to a projection hold")
            })?;
            validate_projection_successor(held_projection, &evidence)?;
            self.write_declaration_release_unlocked(
                resource,
                declaration_id,
                projection_id,
                evidence,
            )?;
            fs::remove_file(self.hold_path(resource))
                .with_context(|| format!("release hold for {resource:?}"))?;
            sync_directory(&self.holds_dir())?;
            Ok(ReleaseOutcome {
                changed: true,
                resource: resource.to_owned(),
                transaction_id: projection_id.to_owned(),
                held: false,
                services_started: false,
            })
        })
    }

    pub fn status(&self, resource: &str) -> Result<HoldStatus> {
        validate_identifier("resource", resource)?;
        let _lock = self.read_lock()?;
        let hold = self.read_hold_unlocked(resource)?;
        Ok(HoldStatus {
            resource: resource.to_owned(),
            held: hold.is_some(),
            hold,
        })
    }

    pub fn list(&self) -> Result<Vec<HoldRecord>> {
        let _lock = self.read_lock()?;
        self.list_unlocked()
    }

    /// Prevent release between the inactivity check and the last filesystem
    /// write. Status readers can still inspect holds and job progress.
    pub(crate) fn with_held_resource<T>(
        &self,
        resource: &str,
        operation: &str,
        run: impl FnOnce(&HoldRecord) -> Result<T>,
    ) -> Result<T> {
        validate_identifier("resource", resource)?;
        let _lock = self.read_lock()?;
        let hold = self
            .read_hold_unlocked(resource)?
            .with_context(|| format!("{operation} requires resource {resource:?} to be held"))?;
        run(&hold)
    }

    pub fn apply<F>(&self, resource: Option<&str>, mut apply: F) -> Result<Vec<HoldRecord>>
    where
        F: FnMut(&HoldRecord) -> Result<()>,
    {
        if let Some(resource) = resource {
            validate_identifier("resource", resource)?;
        }
        self.with_lock(|| {
            let holds = match resource {
                Some(resource) => self.read_hold_unlocked(resource)?.into_iter().collect(),
                None => self.list_unlocked()?,
            };
            for hold in &holds {
                apply(hold)?;
            }
            Ok(holds)
        })
    }

    pub fn run_if_service_unheld<T, F>(&self, target: &ServiceTarget, run: F) -> Result<T>
    where
        F: FnOnce() -> Result<T>,
    {
        self.with_lock(|| {
            if let Some(hold) = self
                .list_unlocked()?
                .into_iter()
                .find(|hold| hold.services.contains(target))
            {
                bail!(
                    "refusing to start {target}: resource {:?} is held by transaction {:?}",
                    hold.resource,
                    hold.transaction_id
                );
            }
            run()
        })
    }

    pub fn run_if_resource_unheld<T, F>(&self, resource: &str, run: F) -> Result<T>
    where
        F: FnOnce() -> Result<T>,
    {
        validate_identifier("resource", resource)?;
        self.with_lock(|| {
            if let Some(hold) = self.read_hold_unlocked(resource)? {
                bail!(
                    "refusing to start resource {:?}: held by transaction {:?}",
                    hold.resource,
                    hold.transaction_id
                );
            }
            run()
        })
    }

    fn open_lock(&self) -> Result<File> {
        self.prepare_directories()?;
        let path = self.root.join("state.lock");
        OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(&path)
            .with_context(|| format!("open state lock {}", path.display()))
    }

    fn read_lock(&self) -> Result<File> {
        let lock = self.open_lock()?;
        lock.lock_shared()
            .with_context(|| format!("read-lock state directory {}", self.root.display()))?;
        Ok(lock)
    }

    fn with_lock<T>(&self, operation: impl FnOnce() -> Result<T>) -> Result<T> {
        let lock = self.open_lock()?;
        lock.lock()
            .with_context(|| format!("lock state directory {}", self.root.display()))?;
        operation()
    }

    fn prepare_directories(&self) -> Result<()> {
        create_private_dir(&self.root)?;
        create_private_dir(&self.holds_dir())?;
        create_private_dir(&self.releases_dir())
    }

    fn holds_dir(&self) -> PathBuf {
        self.root.join("holds")
    }

    fn releases_dir(&self) -> PathBuf {
        self.root.join("declaration-releases")
    }

    fn read_hold_unlocked(&self, resource: &str) -> Result<Option<HoldRecord>> {
        let path = self.hold_path(resource);
        let mut file = match File::open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error).with_context(|| format!("open {}", path.display())),
        };
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)
            .with_context(|| format!("read {}", path.display()))?;
        let hold = Self::decode_hold(&path, &bytes)?;
        if hold.resource != resource {
            bail!("hold state integrity error in {}", path.display());
        }
        Ok(Some(hold))
    }

    fn decode_hold(path: &Path, bytes: &[u8]) -> Result<HoldRecord> {
        let hold: HoldRecord =
            serde_json::from_slice(bytes).with_context(|| format!("parse {}", path.display()))?;
        if hold.schema_version != 1 {
            bail!(
                "unsupported hold schema version {} in {}",
                hold.schema_version,
                path.display()
            );
        }
        if hold.declaration_id.is_some() != hold.projection.is_some() {
            bail!(
                "incomplete projection binding in {}; use its original release",
                path.display()
            );
        }
        if let Some(projection) = &hold.projection {
            projection.validate()?;
        }
        Ok(hold)
    }

    fn list_unlocked(&self) -> Result<Vec<HoldRecord>> {
        let mut paths = fs::read_dir(self.holds_dir())
            .with_context(|| format!("list holds in {}", self.holds_dir().display()))?
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<std::io::Result<Vec<_>>>()?;
        paths.retain(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
        });
        paths.sort();

        let mut holds = Vec::with_capacity(paths.len());
        for path in paths {
            let bytes = fs::read(&path).with_context(|| format!("read {}", path.display()))?;
            let hold = Self::decode_hold(&path, &bytes)?;
            if self.hold_path(&hold.resource) != path {
                bail!("hold state integrity error in {}", path.display());
            }
            holds.push(hold);
        }
        holds.sort_by(|left, right| left.resource.cmp(&right.resource));
        Ok(holds)
    }

    fn write_hold_unlocked(&self, hold: &HoldRecord) -> Result<()> {
        // A capability authorizes only the hold epoch it released. Clear it
        // before persisting a new or refreshed hold so it cannot bypass a
        // later transaction.
        self.remove_activation_authorization_unlocked(&hold.resource)?;
        let final_path = self.hold_path(&hold.resource);
        let sequence = TEMP_FILE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let temp_path = self.holds_dir().join(format!(
            ".{}.{}.{}.tmp",
            digest_bytes(hold.resource.as_bytes()),
            std::process::id(),
            sequence
        ));
        let bytes = serde_json::to_vec_pretty(hold)?;

        let write_result = (|| -> Result<()> {
            let mut file = OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&temp_path)
                .with_context(|| format!("create {}", temp_path.display()))?;
            file.write_all(&bytes)
                .with_context(|| format!("write {}", temp_path.display()))?;
            file.write_all(b"\n")
                .with_context(|| format!("write {}", temp_path.display()))?;
            file.sync_all()
                .with_context(|| format!("sync {}", temp_path.display()))?;
            fs::rename(&temp_path, &final_path).with_context(|| {
                format!(
                    "atomically replace {} with {}",
                    final_path.display(),
                    temp_path.display()
                )
            })?;
            sync_directory(&self.holds_dir())?;
            Ok(())
        })();

        if write_result.is_err() {
            let _ = fs::remove_file(&temp_path);
        }
        write_result
    }

    fn write_declaration_release_unlocked(
        &self,
        resource: &str,
        declaration_id: &str,
        transaction_id: &str,
        projection: ActivationReleaseEvidence,
    ) -> Result<()> {
        let final_path = self.declaration_release_path(resource, declaration_id);
        if let Some(release) = self.read_declaration_release_unlocked(resource, declaration_id)? {
            if release.transaction_id != transaction_id || release.projection != projection {
                bail!(
                    "declaration release state conflicts at {}",
                    final_path.display()
                );
            }
            return Ok(());
        }

        let directory = final_path
            .parent()
            .context("declaration release path has no parent")?;
        create_private_dir(directory)?;
        let release = DeclarationRelease {
            schema_version: 1,
            resource: resource.to_owned(),
            declaration_id: declaration_id.to_owned(),
            transaction_id: transaction_id.to_owned(),
            projection,
            released_at: Timestamp::now()?,
        };
        let sequence = TEMP_FILE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let temp_path = directory.join(format!(".{}.{}.tmp", std::process::id(), sequence));
        let bytes = serde_json::to_vec_pretty(&release)?;
        let write_result = (|| -> Result<()> {
            let mut file = OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&temp_path)
                .with_context(|| format!("create {}", temp_path.display()))?;
            file.write_all(&bytes)?;
            file.write_all(b"\n")?;
            file.sync_all()?;
            fs::rename(&temp_path, &final_path)?;
            sync_directory(directory)
        })();
        if write_result.is_err() {
            let _ = fs::remove_file(&temp_path);
        }
        write_result
    }

    fn read_declaration_release_unlocked(
        &self,
        resource: &str,
        declaration_id: &str,
    ) -> Result<Option<DeclarationRelease>> {
        let path = self.declaration_release_path(resource, declaration_id);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error).with_context(|| format!("read {}", path.display())),
        };
        let release: DeclarationRelease =
            serde_json::from_slice(&bytes).with_context(|| format!("parse {}", path.display()))?;
        if release.schema_version != 1
            || release.resource != resource
            || release.declaration_id != declaration_id
        {
            bail!(
                "declaration release state integrity error in {}",
                path.display()
            );
        }
        release.projection.validate()?;
        Ok(Some(release))
    }

    fn write_activation_authorization_unlocked(
        &self,
        resource: &str,
        evidence: &ActivationReleaseEvidence,
    ) -> Result<()> {
        evidence.validate()?;
        let final_path = self.activation_authorization_path(resource);
        let directory = final_path
            .parent()
            .context("activation authorization path has no parent")?;
        create_private_dir(directory)?;
        let sequence = TEMP_FILE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let temp_path = directory.join(format!(".{}.{}.tmp", std::process::id(), sequence));
        let mut bytes = serde_json::to_vec_pretty(evidence)?;
        bytes.push(b'\n');
        let write_result = (|| -> Result<()> {
            let mut file = OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&temp_path)
                .with_context(|| format!("create {}", temp_path.display()))?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            fs::rename(&temp_path, &final_path)?;
            sync_directory(directory)
        })();
        if write_result.is_err() {
            let _ = fs::remove_file(&temp_path);
        }
        write_result
    }

    fn remove_activation_authorization_unlocked(&self, resource: &str) -> Result<()> {
        let path = self.activation_authorization_path(resource);
        match fs::remove_file(&path) {
            Ok(()) => sync_directory(
                path.parent()
                    .context("activation authorization path has no parent")?,
            ),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error).with_context(|| format!("remove {}", path.display())),
        }
    }

    fn remove_declaration_release_unlocked(
        &self,
        resource: &str,
        declaration_id: &str,
    ) -> Result<()> {
        let path = self.declaration_release_path(resource, declaration_id);
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => {
                return Err(error).with_context(|| format!("remove {}", path.display()));
            }
        }
        sync_directory(
            path.parent()
                .context("declaration release path has no parent")?,
        )
    }
}

fn create_private_dir(path: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true).mode(0o700);
    builder
        .create(path)
        .with_context(|| format!("create state directory {}", path.display()))
}

fn sync_directory(path: &Path) -> Result<()> {
    File::open(path)
        .with_context(|| format!("open directory {} for sync", path.display()))?
        .sync_all()
        .with_context(|| format!("sync directory {}", path.display()))
}

fn validate_identifier(name: &str, value: &str) -> Result<()> {
    if value.trim().is_empty() {
        bail!("{name} cannot be empty");
    }
    if value.contains('\0') {
        bail!("{name} cannot contain NUL");
    }
    Ok(())
}

fn validate_sha256(label: &str, value: &str) -> Result<()> {
    if value.len() != 64
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
    {
        bail!("{label} must be a lowercase SHA-256 digest");
    }
    Ok(())
}

fn validate_projection_successor(
    existing: &ActivationReleaseEvidence,
    requested: &ActivationReleaseEvidence,
) -> Result<()> {
    if existing.intent_digest != requested.intent_digest {
        bail!("projection hold intent digest changed across one hold epoch");
    }
    if requested.generation < existing.generation {
        bail!(
            "projection hold generation regressed from {} to {}",
            existing.generation,
            requested.generation
        );
    }
    if requested.generation == existing.generation && requested != existing {
        bail!(
            "projection hold evidence drifted within generation {}",
            requested.generation
        );
    }
    Ok(())
}

fn reject_duplicate_services(services: &[ServiceTarget]) -> Result<()> {
    for (index, service) in services.iter().enumerate() {
        if services[..index].contains(service) {
            bail!("duplicate service target {service}");
        }
    }
    Ok(())
}

/// Epochs are opaque, even if they already start with the transaction ID.
pub(crate) fn hold_declaration_id(transaction_id: &str, epoch: &str) -> String {
    format!("{transaction_id}:{epoch}")
}

/// Stable filename used for the durable hold record of a declared resource.
pub fn hold_file_name(resource: &str) -> String {
    format!("{}.json", digest_bytes(resource.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pristine_directory_is_read_only_and_checks_lock_identity() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().join("state");
        require_pristine_directory(&directory, true).unwrap();
        assert!(!directory.exists());
        fs::create_dir_all(directory.join("empty/nested")).unwrap();
        let lock = directory.join("state.lock");
        fs::write(&lock, b"").unwrap();
        require_pristine_directory(&directory, true).unwrap();
        assert!(require_pristine_directory(&directory, false).is_err());
        let alias = temp.path().join("lock-alias");
        fs::hard_link(&lock, &alias).unwrap();
        assert!(require_pristine_directory(&directory, true).is_err());
        fs::remove_file(alias).unwrap();
        fs::write(&lock, b"retained").unwrap();
        assert!(require_pristine_directory(&directory, true).is_err());
        assert_eq!(fs::read(&lock).unwrap(), b"retained");
    }

    #[test]
    fn pristine_directory_accepts_only_an_idle_empty_job_store() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let jobs = crate::job::JobStore::new(root);
        assert!(jobs.list().unwrap().is_empty());
        let path = jobs.job_lock_path();
        let mutex = File::open(&path).unwrap();
        let inode = mutex.metadata().unwrap().ino();
        require_pristine_directory(root, true).unwrap();
        assert!(require_pristine_directory(root, false).is_err());
        mutex.lock().unwrap();
        assert!(require_pristine_directory(root, true).is_err());
        drop(mutex);
        assert_eq!(path.metadata().unwrap().ino(), inode);

        let alias = root.join("alias");
        fs::hard_link(&path, &alias).unwrap();
        assert!(require_pristine_directory(root, true).is_err());
        fs::remove_file(alias).unwrap();
        fs::write(root.join("jobs/retained.json"), b"job").unwrap();
        assert!(require_pristine_directory(root, true).is_err());
    }

    #[test]
    fn pristine_directory_rejects_unavailable_ancestors_and_links() {
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir().unwrap();
        let parent = temp.path().join("parent");
        fs::write(&parent, b"not a directory").unwrap();
        assert!(require_pristine_directory(&parent.join("state"), true).is_err());
        fs::remove_file(&parent).unwrap();
        symlink(temp.path().join("missing"), &parent).unwrap();
        assert!(require_pristine_directory(&parent.join("state"), true).is_err());
        fs::remove_file(&parent).unwrap();
        let directory = temp.path().join("state");
        fs::create_dir(&directory).unwrap();
        symlink(&directory, &parent).unwrap();
        assert!(require_pristine_directory(&parent, true).is_err());
        require_pristine_directory(&parent.join("missing"), true).unwrap();
        symlink("/missing", directory.join("unknown")).unwrap();
        assert!(require_pristine_directory(&directory, true).is_err());
        assert!(require_pristine_directory(Path::new("/"), true).is_err());
        assert!(require_pristine_directory(Path::new("relative"), true).is_err());
        assert!(require_pristine_directory(&directory.join("../other"), true).is_err());
    }

    fn relocation_tempdir() -> tempfile::TempDir {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir_in("/tmp").unwrap();
        fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700)).unwrap();
        temp
    }

    #[test]
    fn relocation_checks_the_execution_lock_without_relaxing_retirement() {
        let temp = relocation_tempdir();
        let source = temp.path().join("state");
        create_private_dir(&source.join("jobs")).unwrap();
        let jobs = crate::job::JobStore::new(&source);
        let execution = File::create(jobs.execution_lock_path()).unwrap();
        assert!(require_pristine_directory(&source, true).is_err());
        require_idle_for_boot(&source).unwrap();
        execution.lock().unwrap();
        assert!(require_idle_for_boot(&source).is_err());
        let error = relocate_directory(&source, &temp.path().join("new")).unwrap_err();
        assert!(error.to_string().contains("cannot exclude agent writer at"));
    }

    #[test]
    fn relocation_refuses_active_or_populated_state_and_existing_destinations() {
        use std::os::unix::fs::symlink;
        let temp = relocation_tempdir();
        let source = temp.path().join("state");
        let destination = temp.path().join("new");
        create_private_dir(&source).unwrap();
        let writer = lease_directory(&source, false).unwrap();
        assert!(relocate_directory(&source, &destination).is_err());
        drop(writer);
        create_private_dir(&destination).unwrap();
        assert!(relocate_directory(&source, &destination).is_err());
        fs::remove_dir(&destination).unwrap();
        symlink("missing", &destination).unwrap();
        assert!(relocate_directory(&source, &destination).is_err());
        assert!(destination.is_symlink());
        fs::remove_file(&destination).unwrap();
        fs::write(source.join("jobs-wakeup"), b"").unwrap();
        assert!(relocate_directory(&source, &destination).is_err());
        assert!(source.join("jobs-wakeup").is_file());
        assert!(!binding_present(&destination).unwrap());
    }

    #[test]
    fn relocation_requires_normalized_paths_and_trusted_parents() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let temp = relocation_tempdir();
        let source = temp.path().join("state");
        let parent = temp.path().join("parent");
        let destination = parent.join("new");
        create_private_dir(&source).unwrap();
        assert!(relocate_directory(&source, &source.join("nested/new")).is_err());
        symlink(temp.path(), &parent).unwrap();
        assert!(relocate_directory(&source, &destination).is_err());
        fs::remove_file(&parent).unwrap();
        create_private_dir(&parent).unwrap();
        assert!(relocate_directory(&source, &parent.join("./new")).is_err());
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o777)).unwrap();
        assert!(relocate_directory(&source, &destination).is_err());
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
        relocate_directory(&source, &destination).unwrap();
        assert!(destination.read_dir().unwrap().next().is_none());
    }

    #[test]
    fn acquire_is_idempotent_and_release_requires_owner() {
        let temp = tempfile::tempdir().unwrap();
        let store = StateStore::new(temp.path());
        let services = vec![ServiceTarget::system("zulip.service")];

        let first = store
            .acquire_and_apply("service:zulip", "tx-1", services.clone(), |_| Ok(()))
            .unwrap();
        assert!(first.changed);
        let second = store
            .acquire_and_apply("service:zulip", "tx-1", services, |_| Ok(()))
            .unwrap();
        assert!(!second.changed);
        assert_eq!(first.hold.acquired_at, second.hold.acquired_at);

        let error = store.release("service:zulip", "tx-2").unwrap_err();
        assert!(error.to_string().contains("refusing to release"));
        assert!(store.status("service:zulip").unwrap().held);

        let released = store.release("service:zulip", "tx-1").unwrap();
        assert!(released.changed);
        assert!(!released.services_started);
        assert!(!store.release("service:zulip", "tx-1").unwrap().changed);
    }

    #[test]
    fn external_activation_releases_only_after_success() {
        let temp = tempfile::tempdir().unwrap();
        let store = StateStore::new(temp.path());
        store
            .acquire_and_apply("instance:zulip", "tx-1", Vec::new(), |_| Ok(()))
            .unwrap();

        let failed = store.activate_after_apply("instance:zulip", "tx-1", &[], || -> Result<()> {
            anyhow::bail!("injected activation failure")
        });
        assert!(failed.is_err());
        assert!(store.status("instance:zulip").unwrap().held);

        let (release, value) = store
            .activate_after_apply("instance:zulip", "tx-1", &[], || Ok("running"))
            .unwrap();
        assert_eq!(value, "running");
        assert!(!release.held);
        assert!(!store.status("instance:zulip").unwrap().held);
    }

    #[test]
    fn instance_gate_is_persisted_before_stop_and_is_immutable() {
        let temp = tempfile::tempdir().unwrap();
        let store = StateStore::new(temp.path());
        store
            .acquire_and_apply("instance:zulip", "tx-1", Vec::new(), |_| Ok(()))
            .unwrap();
        let request = InstanceControlRequest {
            identity: crate::instance::IncusIdentity::Az,
            program: "/bin/incus".into(),
            remote: "local".to_owned(),
            project: "default".to_owned(),
            instance: "zulip".to_owned(),
            stop_timeout_seconds: 60,
            force_after_timeout: false,
            operation: InstanceControlAction::Stop { allow_absent: true },
        };

        assert!(
            store
                .attach_instance_gate("instance:zulip", "tx-1", request.clone())
                .unwrap()
        );
        assert!(
            !store
                .attach_instance_gate("instance:zulip", "tx-1", request.clone())
                .unwrap()
        );
        assert_eq!(
            store
                .status("instance:zulip")
                .unwrap()
                .hold
                .unwrap()
                .instance_gate,
            Some(request.clone())
        );

        let mut changed = request;
        changed.instance = "other".to_owned();
        assert!(
            store
                .attach_instance_gate("instance:zulip", "tx-1", changed)
                .is_err()
        );
    }

    fn projection_at(generation: u64) -> ActivationReleaseEvidence {
        ActivationReleaseEvidence {
            intent_digest: "a".repeat(64),
            projection_digest: format!("{generation:064x}"),
            generation,
            activation_requirement_digest: None,
        }
    }

    #[test]
    fn incomplete_hold_cannot_be_adopted_or_released() {
        let temp = tempfile::tempdir().unwrap();
        let store = StateStore::new(temp.path());
        let id = "service:zulip";
        let mut held = store
            .acquire_and_apply(id, "tx", vec![], |_| Ok(()))
            .unwrap()
            .hold;
        held.declaration_id = Some("bootstrap".to_owned());
        let bytes = serde_json::to_vec(&held).unwrap();
        fs::write(store.hold_path(id), &bytes).unwrap();
        assert!(store.release(id, "tx").is_err());
        assert!(
            store
                .acquire_projected_and_apply(
                    id,
                    "tx",
                    "tx:epoch",
                    vec![],
                    projection_at(1),
                    |_| Ok(())
                )
                .is_err()
        );
        assert_eq!(fs::read(store.hold_path(id)).unwrap(), bytes);
    }

    #[test]
    fn transaction_owned_projection_declaration_cannot_be_replaced() {
        let temp = tempfile::tempdir().unwrap();
        let store = StateStore::new(temp.path());
        let resource = "service:zulip";
        let services = vec![ServiceTarget::system("zulip.service")];
        let first = "move-1:target:seeded";

        store
            .acquire_projected_and_apply(
                resource,
                "move-1",
                first,
                services.clone(),
                projection_at(1),
                |_| Ok(()),
            )
            .unwrap();
        let error = store
            .acquire_projected_and_apply(
                resource,
                "move-1",
                "move-1:target:prepared",
                services,
                projection_at(2),
                |_| Ok(()),
            )
            .unwrap_err();

        assert!(error.to_string().contains("different hold epoch"));
        let hold = store.status(resource).unwrap().hold.unwrap();
        assert_eq!(hold.transaction_id, "move-1");
        assert_eq!(hold.declaration_id.as_deref(), Some(first));
    }

    #[test]
    fn projection_hold_activation_persists_the_exact_epoch_release() {
        let temp = tempfile::tempdir().unwrap();
        let store = StateStore::new(temp.path());
        let services = vec![ServiceTarget::system("zulip.service")];
        let declaration = "tx-1:target:g3";
        let evidence = ActivationReleaseEvidence {
            intent_digest: "a".repeat(64),
            projection_digest: "b".repeat(64),
            generation: 3,
            activation_requirement_digest: Some("c".repeat(64)),
        };
        store
            .acquire_projected_and_apply(
                "service:zulip",
                "tx-1",
                declaration,
                services.clone(),
                evidence.clone(),
                |_| Ok(()),
            )
            .unwrap();

        assert!(
            store
                .activate_projected_and_apply(
                    "service:zulip",
                    "tx-1",
                    "tx-1:target:g2",
                    &services,
                    evidence.clone(),
                    || Ok(())
                )
                .is_err()
        );
        store
            .activate_projected_and_apply(
                "service:zulip",
                "tx-1",
                declaration,
                &services,
                evidence.clone(),
                || Ok(()),
            )
            .unwrap();
        assert!(
            store
                .declaration_release_path("service:zulip", declaration)
                .exists()
        );
        assert!(
            store
                .activation_authorization_path("service:zulip")
                .exists()
        );
        assert!(!store.status("service:zulip").unwrap().held);
        store
            .acquire_projected_and_apply(
                "service:zulip",
                "tx-1",
                "tx-1:target:g4",
                services,
                projection_at(4),
                |_| Ok(()),
            )
            .unwrap();
        assert!(
            !store
                .activation_authorization_path("service:zulip")
                .exists()
        );
    }

    #[test]
    fn runtime_commands_cannot_consume_a_projection_owned_hold() {
        let temp = tempfile::tempdir().unwrap();
        let store = StateStore::new(temp.path());
        let resource = "service:zulip";
        let projection = "move-zulip";
        let declaration = "move-zulip:target:g1";
        let services = vec![ServiceTarget::system("zulip.service")];
        let evidence = ActivationReleaseEvidence {
            intent_digest: "a".repeat(64),
            projection_digest: "b".repeat(64),
            generation: 1,
            activation_requirement_digest: None,
        };
        store
            .acquire_projected_and_apply(
                resource,
                projection,
                declaration,
                services.clone(),
                evidence,
                |_| Ok(()),
            )
            .unwrap();

        assert!(store.release(resource, projection).is_err());
        assert!(
            store
                .activate_and_apply(resource, projection, &services, || Ok(()))
                .is_err()
        );
        assert!(
            store
                .activate_after_apply(resource, projection, &services, || Ok(()))
                .is_err()
        );
        assert!(
            store
                .acquire_and_apply(resource, projection, services, |_| Ok(()))
                .is_err()
        );
        assert!(store.status(resource).unwrap().held);
    }

    #[test]
    fn projection_unhold_releases_only_the_exact_epoch_without_activation() {
        let temp = tempfile::tempdir().unwrap();
        let store = StateStore::new(temp.path());
        let resource = "service:zulip";
        let projection = "hold-zulip";
        let declaration = "hold-zulip:hold-v1";
        let services = vec![ServiceTarget::system("zulip.service")];
        let evidence = ActivationReleaseEvidence {
            intent_digest: "a".repeat(64),
            projection_digest: "b".repeat(64),
            generation: 2,
            activation_requirement_digest: None,
        };
        let held_evidence = ActivationReleaseEvidence {
            intent_digest: evidence.intent_digest.clone(),
            projection_digest: "d".repeat(64),
            generation: 1,
            activation_requirement_digest: None,
        };
        store
            .acquire_projected_and_apply(
                resource,
                projection,
                declaration,
                services.clone(),
                held_evidence,
                |_| Ok(()),
            )
            .unwrap();

        let released = store
            .release_projected(resource, projection, declaration, evidence.clone())
            .unwrap();
        assert!(released.changed);
        assert!(!released.services_started);
        assert!(!store.status(resource).unwrap().held);
        assert_eq!(
            store
                .declaration_release(resource, declaration)
                .unwrap()
                .unwrap()
                .projection,
            evidence.clone()
        );
        assert!(
            !store
                .activation_authorization_path(resource)
                .try_exists()
                .unwrap()
        );

        assert!(
            !store
                .release_projected(resource, projection, declaration, evidence.clone())
                .unwrap()
                .changed
        );
        assert!(
            store
                .release_projected(
                    resource,
                    projection,
                    declaration,
                    ActivationReleaseEvidence {
                        intent_digest: "a".repeat(64),
                        projection_digest: "c".repeat(64),
                        generation: 3,
                        activation_requirement_digest: None,
                    },
                )
                .is_err()
        );
        let next_declaration = "hold-zulip:hold-v3";
        store
            .acquire_projected_and_apply(
                resource,
                projection,
                next_declaration,
                services,
                projection_at(3),
                |_| Ok(()),
            )
            .unwrap();
        assert!(
            store
                .release_projected(resource, projection, declaration, evidence)
                .is_err()
        );
        assert_eq!(
            store
                .status(resource)
                .unwrap()
                .hold
                .unwrap()
                .declaration_id
                .as_deref(),
            Some(next_declaration)
        );
    }

    #[test]
    fn projected_host_activation_releases_global_gate_before_start_and_restores_on_failure() {
        let temp = tempfile::tempdir().unwrap();
        let store = StateStore::new(temp.path());
        let resource = "host:target";
        let transaction = "move-host";
        let declaration = "move-host:cutover";
        let services = vec![ServiceTarget::system("target.service")];
        let evidence = ActivationReleaseEvidence {
            intent_digest: "a".repeat(64),
            projection_digest: "b".repeat(64),
            generation: 3,
            activation_requirement_digest: Some("c".repeat(64)),
        };
        store
            .acquire_projected_and_apply(
                resource,
                transaction,
                declaration,
                services.clone(),
                evidence.clone(),
                |_| Ok(()),
            )
            .unwrap();

        let failed = store.activate_projected_and_apply(
            resource,
            transaction,
            declaration,
            &services,
            evidence.clone(),
            || -> Result<()> {
                assert!(!store.hold_path(resource).exists());
                anyhow::bail!("injected host start failure")
            },
        );
        assert!(failed.is_err());
        assert!(store.status(resource).unwrap().held);

        store
            .activate_projected_and_apply(
                resource,
                transaction,
                declaration,
                &services,
                evidence,
                || {
                    assert!(!store.hold_path(resource).exists());
                    Ok(())
                },
            )
            .unwrap();
        assert!(!store.status(resource).unwrap().held);
    }

    #[test]
    fn rollback_epoch_reacquires_despite_the_prior_cutover_release() {
        let temp = tempfile::tempdir().unwrap();
        let store = StateStore::new(temp.path());
        let services = vec![ServiceTarget::system("zulip.service")];
        let cutover = "tx-1:target:g3";
        let rollback = "tx-1:source:g4";
        store
            .acquire_projected_and_apply(
                "service:zulip",
                "tx-1",
                cutover,
                services.clone(),
                projection_at(3),
                |_| Ok(()),
            )
            .unwrap();
        store
            .activate_projected_and_apply(
                "service:zulip",
                "tx-1",
                cutover,
                &services,
                projection_at(3),
                || Ok(()),
            )
            .unwrap();

        let reacquired = store
            .acquire_projected_and_apply(
                "service:zulip",
                "tx-1",
                rollback,
                services,
                projection_at(4),
                |_| Ok(()),
            )
            .unwrap();
        assert_eq!(reacquired.hold.declaration_id.as_deref(), Some(rollback));
        assert!(
            store
                .declaration_release_path("service:zulip", cutover)
                .exists()
        );
        assert!(
            !store
                .declaration_release_path("service:zulip", rollback)
                .exists()
        );
    }

    #[test]
    fn failed_projection_activation_removes_release_and_retains_hold() {
        let temp = tempfile::tempdir().unwrap();
        let store = StateStore::new(temp.path());
        let services = vec![ServiceTarget::system("zulip.service")];
        let declaration = "tx-1:target:g3";
        let evidence = ActivationReleaseEvidence {
            intent_digest: "a".repeat(64),
            projection_digest: "b".repeat(64),
            generation: 3,
            activation_requirement_digest: Some("c".repeat(64)),
        };
        store
            .acquire_projected_and_apply(
                "service:zulip",
                "tx-1",
                declaration,
                services.clone(),
                evidence.clone(),
                |_| Ok(()),
            )
            .unwrap();

        assert!(
            store
                .activate_projected_and_apply(
                    "service:zulip",
                    "tx-1",
                    declaration,
                    &services,
                    evidence.clone(),
                    || -> Result<()> { bail!("injected start failure") }
                )
                .is_err()
        );
        assert!(store.status("service:zulip").unwrap().held);
        assert!(
            !store
                .declaration_release_path("service:zulip", declaration)
                .exists()
        );
        assert!(
            !store
                .activation_authorization_path("service:zulip")
                .exists()
        );
    }

    #[test]
    fn idempotent_projected_hold_reconciliation_revokes_stale_activation_authority() {
        let temp = tempfile::tempdir().unwrap();
        let store = StateStore::new(temp.path());
        let resource = "service:zulip";
        let declaration = "tx-1:target:g3";
        let services = vec![ServiceTarget::system("zulip.service")];
        let evidence = ActivationReleaseEvidence {
            intent_digest: "a".repeat(64),
            projection_digest: "b".repeat(64),
            generation: 3,
            activation_requirement_digest: Some("c".repeat(64)),
        };
        store
            .acquire_projected_and_apply(
                resource,
                "tx-1",
                declaration,
                services.clone(),
                evidence.clone(),
                |_| Ok(()),
            )
            .unwrap();
        store
            .write_activation_authorization_unlocked(resource, &evidence)
            .unwrap();
        assert!(store.activation_authorization_path(resource).exists());

        let outcome = store
            .acquire_projected_and_apply(resource, "tx-1", declaration, services, evidence, |_| {
                Ok(())
            })
            .unwrap();

        assert!(!outcome.changed);
        assert!(!store.activation_authorization_path(resource).exists());
        assert!(store.status(resource).unwrap().held);
    }

    #[test]
    fn failed_apply_preserves_the_hold_for_retry() {
        let temp = tempfile::tempdir().unwrap();
        let store = StateStore::new(temp.path());
        let result = store.acquire_and_apply("service:zulip", "tx-1", Vec::new(), |_| {
            bail!("injected enforcement failure")
        });
        assert!(result.is_err());
        assert!(store.status("service:zulip").unwrap().held);
    }

    #[test]
    fn reservation_learns_services_after_the_target_generation_exists() {
        let temp = tempfile::tempdir().unwrap();
        let store = StateStore::new(temp.path());
        store
            .acquire_and_apply("service:zulip", "tx-1", Vec::new(), |_| Ok(()))
            .unwrap();

        let services = vec![ServiceTarget::system("zulip.service")];
        let reconciled = store
            .acquire_and_apply("service:zulip", "tx-1", services.clone(), |_| Ok(()))
            .unwrap();
        assert!(reconciled.changed);
        assert_eq!(reconciled.hold.services, services);

        let repeated_reservation = store
            .acquire_and_apply("service:zulip", "tx-1", Vec::new(), |_| Ok(()))
            .unwrap();
        assert!(!repeated_reservation.changed);
        assert_eq!(repeated_reservation.hold.services, services);
    }

    #[test]
    fn held_service_cannot_start_through_the_store() {
        let temp = tempfile::tempdir().unwrap();
        let store = StateStore::new(temp.path());
        let target = ServiceTarget::system("zulip.service");
        store
            .acquire_and_apply("service:zulip", "tx-1", vec![target.clone()], |_| Ok(()))
            .unwrap();

        let error = store.run_if_service_unheld(&target, || Ok(())).unwrap_err();
        assert!(error.to_string().contains("refusing to start"));
    }

    #[test]
    fn writes_only_complete_json_state_files() {
        let temp = tempfile::tempdir().unwrap();
        let store = StateStore::new(temp.path());
        store
            .acquire_and_apply("service:zulip", "tx-1", Vec::new(), |_| Ok(()))
            .unwrap();

        let files = fs::read_dir(temp.path().join("holds"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect::<Vec<_>>();
        assert_eq!(files.len(), 1);
        let hold: HoldRecord = serde_json::from_slice(&fs::read(&files[0]).unwrap()).unwrap();
        assert_eq!(hold.resource, "service:zulip");
    }

    #[test]
    fn hold_filename_is_stable_for_cold_start_conditions() {
        assert_eq!(
            hold_file_name("service:zulip"),
            "68e46dc2fa58b18984f9aa48ab19bc95e522c72a3ea503c826cc482e63f720c1.json"
        );
    }
}
