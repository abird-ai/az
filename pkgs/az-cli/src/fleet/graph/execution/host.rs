//! Ordinary NixOS systems, using fleet's existing admission, lease and receipt protocol.

use std::collections::BTreeSet;
use std::io::Write;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use az_agent::command::CommandSpec;
use tempfile::NamedTempFile;
use uuid::Uuid;

use super::{Driver, Mode, Values};
use crate::fleet::build::NixStorePath;
use crate::fleet::deploy::{
    self, ActivationGoal, BootEnvironment, GenerationSnapshot, SystemGeneration,
};
use crate::fleet::graph::flake::{Flake, Toplevel, read_systems};
use crate::fleet::graph::manifest::{Address, Connection, DeploymentSpec};
use crate::fleet::health::HealthDecision;
use crate::fleet::health_runtime::check_managed_health_with_ignored_system_units;
use crate::fleet::host_runtime::{
    ActivationExecution, DryRun, EffectKind, HostExecutionTarget, HostRuntime, SystemProcessRunner,
    nix_sshopts_without_control_master, ssh_store_uri,
};
use crate::fleet::plan::{Attempt, Observation, Recovery};
use crate::fleet::task::InternalTask;
use crate::fleet::transport::{HostKeyPolicy, SshEndpoint, SshRoutePlan, TransportRole};
use crate::programs::nix::Nix;

struct Remote {
    target: HostExecutionTarget,
    _pins: Option<NamedTempFile>,
    ignored: BTreeSet<String>,
    runtime: HostRuntime<SystemProcessRunner>,
    receipt: Option<(String, SystemGeneration)>,
    latest: Option<Attempt>,
}

impl Remote {
    fn connect(
        id: &str,
        spec: &DeploymentSpec,
        connection: &Connection,
        inputs: &Values,
    ) -> Result<Self> {
        let host = spec.inventory.as_ref().map(|i| &i.hosts[id]);
        let defaults = spec.inventory.as_ref().map(|i| &i.config.host_defaults);
        let literal = matches!(connection.host, Address::Literal(_));
        let address = match &connection.host {
            Address::Literal(address) => address.as_str(),
            Address::Output(_) => inputs["connection.host"]
                .as_str()
                .context("missing address")?,
        };
        ensure!(
            !address.is_empty()
                && !address.starts_with('-')
                && address
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-:".contains(&b)),
            "invalid SSH destination"
        );
        // Only an authored alias may opt into user-defined SSH routes. An
        // output is a bare address, never a config selector or URI.
        let mut query = CommandSpec::new(super::program("ssh")?).arg("-G");
        if !literal {
            query = query.args(["-F", "/dev/null"]);
        }
        if let Some(user) = connection.user.as_ref().or_else(|| defaults?.user.as_ref()) {
            query = query.args(["-l", user]);
        }
        if let Some(port) = connection.port {
            query = query.arg("-p").arg(port.to_string());
        }
        let config = query.args(["--", address]).output()?;
        ensure!(
            config.success && config.stdout_truncated_bytes == 0,
            "cannot resolve SSH endpoint"
        );
        let field = |prefix: &str| {
            config
                .stdout
                .lines()
                .find_map(|line| line.strip_prefix(prefix))
                .context("incomplete SSH configuration")
        };
        let user = field("user ")?;
        ensure!(
            !user.starts_with('-')
                && user
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
            "invalid SSH user"
        );
        let identity = host
            .and_then(|h| h.identity_key.clone())
            .or_else(|| defaults?.identity_key.clone());
        let endpoint = SshEndpoint::new(
            id,
            address,
            user,
            field("port ")?.parse()?,
            TransportRole::Primary,
            identity,
        )?;
        let mut route = SshRoutePlan::direct(endpoint);
        route.host_key_policy = if literal {
            HostKeyPolicy::OpenSshStrict
        } else {
            HostKeyPolicy::Strict
        };
        let pins = host
            .and_then(|h| h.known_hosts.as_ref())
            .or_else(|| defaults?.known_hosts.as_ref())
            .map(|text| -> Result<_> {
                let mut file = NamedTempFile::new()?;
                writeln!(file, "{text}")?;
                Ok(file)
            })
            .transpose()?;
        let cwd = spec.base.canonicalize()?;
        let target = HostExecutionTarget::new(
            route,
            &cwd,
            pins.as_ref().map(|p| p.path().to_owned()),
            false,
        );
        nix_sshopts_without_control_master(&target)?;
        Ok(Self {
            target,
            _pins: pins,
            runtime: HostRuntime::new(SystemProcessRunner, cwd, DryRun::No)?,
            ignored: host
                .into_iter()
                .flat_map(|h| h.health_check.ignore.iter().cloned())
                .collect(),
            receipt: None,
            latest: None,
        })
    }

    fn observe(&mut self) -> Result<GenerationSnapshot> {
        let output = self.runtime.execute_remote_root_command_bounded(
            &self.target,
            &deploy::observation_command(),
            EffectKind::ReadOnly,
            InternalTask::new("observe"),
        )?;
        ensure!(output.succeeded(), "target observation unavailable");
        let observation = Observation::parse(&self.target.route.endpoint.node, &output.stdout)
            .map_err(|_| anyhow::anyhow!("incomplete or invalid target observation"))?;
        if let Some((unit, desired)) = &self.receipt {
            ensure!(
                observation.attempt.as_ref().is_some_and(|a| &a.unit == unit
                    && &a.requested == desired
                    && a.goal == "switch"
                    && a.phase == "complete"),
                "activation receipt missing or superseded"
            );
        }
        let snapshot = observation.plain_snapshot()?;
        self.latest = observation.attempt;
        Ok(snapshot)
    }

    fn healthy(&mut self, desired: &SystemGeneration) -> Result<()> {
        let report = check_managed_health_with_ignored_system_units(
            &mut self.runtime,
            &self.target,
            &self.ignored,
        )
        .map_err(|_| anyhow::anyhow!("health observation unavailable"))?;
        ensure!(
            matches!(report.decision, HealthDecision::Healthy { .. }),
            "host not healthy"
        );
        ensure!(
            self.observe()? == GenerationSnapshot::captured(desired.clone()),
            "running system or persistent profile changed during verification"
        );
        Ok(())
    }

    fn lease(&mut self, generation: &SystemGeneration, id: &str, acquire: bool) -> Result<()> {
        let command = if acquire {
            deploy::acquire_candidate_lease_command
        } else {
            deploy::release_candidate_lease_command
        };
        let output = self.runtime.execute_remote_root_command_bounded(
            &self.target,
            &command(id, &self.target.route.endpoint.node, generation),
            EffectKind::Mutation,
            InternalTask::new("lease"),
        )?;
        ensure!(output.succeeded(), "could not update candidate lease");
        Ok(())
    }
}

pub(super) struct Host<'a> {
    id: &'a str,
    spec: &'a DeploymentSpec,
    source: Option<&'a Flake<'a>>,
    configuration: &'a str,
    connection: &'a Connection,
    nix: Nix,
    top: Toplevel,
    desired: SystemGeneration,
    mode: Mode,
    remote: Option<Remote>,
    snapshot: GenerationSnapshot,
    rollback_of: Option<String>,
}

impl<'a> Host<'a> {
    pub fn new(
        node: &super::Node<'a>,
        configuration: &'a str,
        connection: &'a Connection,
        spec: &'a DeploymentSpec,
        source: Option<&'a Flake<'a>>,
        nix: &Path,
        mode: Mode,
    ) -> Result<Self> {
        let id = node.id;
        ensure!(
            node.rollback_of.is_none() || mode == Mode::Deploy,
            "rollback requires deploy"
        );
        if let Some(i) = &spec.inventory {
            let h = &i.hosts[id];
            ensure!(
                h.proxy_jump.is_none()
                    && h.proxy_command.is_none()
                    && h.routing.is_none()
                    && h.parent_reconcile_command.is_none()
                    && h.parent_settle_command.is_none()
                    && h.wait == 0
                    && i.config.controller.is_none(),
                "{id}: managed transport or provisioning requires the managed workflow"
            );
        }
        if mode != Mode::Plan {
            ensure!(
                CommandSpec::new(super::program("ssh")?)
                    .arg("-V")
                    .output()?
                    .success,
                "selected host requires OpenSSH"
            );
        }
        let nix = Nix::new(nix)?;
        let top = read_systems(&nix, &spec.base, source, [configuration])?
            .remove(configuration)
            .unwrap();
        NixStorePath::derivation(&top.drv)?;
        let desired = SystemGeneration::parse(&top.system)?;
        Ok(Self {
            id,
            spec,
            source,
            configuration,
            connection,
            nix,
            top,
            desired,
            mode,
            remote: None,
            snapshot: GenerationSnapshot::NotRequested,
            rollback_of: node.rollback_of.clone(),
        })
    }
}

impl Driver for Host<'_> {
    fn assess(&mut self, inputs: &Values) -> Result<Option<Values>> {
        if self.mode == Mode::Plan {
            return Ok(None);
        }
        let mut remote = Remote::connect(self.id, self.spec, self.connection, inputs)?;
        self.snapshot = remote.observe()?;
        if let Some(attempt) = &remote.latest {
            eprintln!("{}: latest {} ({})", self.id, attempt.id, attempt.phase);
        }
        if let Some(run) = &self.rollback_of {
            ensure!(
                remote.latest.as_ref().is_some_and(|a| a.unit
                    == deploy::deploy_unit_name(run, self.id, 1)
                    && a.recovery == Recovery::Verify
                    && a.previous == self.desired
                    && a.previous_profile.as_ref() == Some(&self.desired)
                    && a.requested != self.desired),
                "rollback requires the current completed switch and its exact previous declaration"
            );
        }
        self.remote = Some(remote);
        if self.snapshot == GenerationSnapshot::captured(self.desired.clone()) {
            return Ok(Some(self.verify()?));
        }
        Ok(None)
    }

    fn commit(&mut self) -> Result<()> {
        let remote = self.remote.as_mut().expect("observed host");
        if self.rollback_of.is_none() {
            let installable = NixStorePath::derivation(&self.top.drv)?.output_installable();
            let output = self
                .nix
                .build_output(&self.spec.base, &installable)
                .map_err(|_| anyhow::anyhow!("NixOS build failed"))?;
            ensure!(
                output == Path::new(self.desired.as_str()),
                "unexpected NixOS build output"
            );
        }
        let current = read_systems(
            &self.nix,
            &self.spec.base,
            self.source,
            [self.configuration],
        )?;
        ensure!(
            current[self.configuration] == self.top,
            "NixOS selection changed; replan"
        );
        ensure!(
            remote.observe()? == self.snapshot,
            "stale generation snapshot"
        );
        let goal = ActivationGoal::Switch;
        let boot_environment = if self.top.container {
            BootEnvironment::Container
        } else {
            BootEnvironment::Physical
        };
        let runtime_max = Duration::from_secs(900);
        let stop_timeout = Duration::from_secs(30);
        let lock_wait = Duration::from_secs(30);
        let run_id = self
            .rollback_of
            .clone()
            .unwrap_or_else(|| Uuid::new_v4().simple().to_string());
        let command = if self.rollback_of.is_some() {
            // The supervisor rechecks ownership, generation pair and admission under the writer lock.
            deploy::rollback_command(
                &run_id,
                self.id,
                self.desired.clone(),
                boot_environment,
                runtime_max,
                stop_timeout,
                lock_wait,
                true,
            )
        } else {
            self.nix.copy_to_ssh(
                self.desired.as_str(),
                &ssh_store_uri(&remote.target)?,
                &nix_sshopts_without_control_master(&remote.target)?,
            )?;
            let admission = remote.runtime.admit_generation(
                &remote.target,
                &deploy::generation_admission_command(&self.desired, goal),
                InternalTask::new("admit"),
            )?;
            ensure!(
                admission.succeeded()
                    && !admission
                        .stdout
                        .contains(deploy::GENERATION_ADMISSION_ACQUISITION_DEFERRED_MARKER),
                "generation admission failed or requires managed acquisition"
            );
            deploy::activation_command(deploy::ActivationCommand {
                run_id: run_id.clone(),
                host: self.id.to_owned(),
                attempt: 1,
                snapshot: self.snapshot.clone(),
                generation: self.desired.clone(),
                goal,
                boot_environment,
                restart_managed: false,
                runtime_max,
                stop_timeout,
                lock_wait,
                acquire_host_lock: true,
            })
        };
        eprintln!("{}: activation {}", self.id, command.unit);
        remote.lease(&self.desired, &run_id, true)?;
        // An unconfirmed writer can still be running. Retain its lease and
        // receipt; never submit another switch or infer rollback authority.
        let result = remote
            .runtime
            .activate(
                &remote.target,
                &command,
                &self.desired,
                goal,
                InternalTask::new("activate"),
            )
            .map_err(|_| anyhow::anyhow!("activation unconfirmed; inspect {}", command.unit))?;
        ensure!(
            matches!(
                result,
                ActivationExecution::Succeeded | ActivationExecution::SucceededAfterVerification
            ),
            "activation failed; inspect {}",
            command.unit
        );
        remote.receipt = Some((command.unit, self.desired.clone()));
        remote.lease(&self.desired, &run_id, false)
    }

    fn verify(&mut self) -> Result<Values> {
        self.remote
            .as_mut()
            .expect("observed host")
            .healthy(&self.desired)?;
        Ok(Values::new())
    }
}
