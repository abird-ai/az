//! Inspect deployments and resume an existing writer without entering the build pipeline.

use super::*;
use crate::fleet::plan::{
    BlockedPlan, HostPlan, Observation, Recovery, Transition, TransitionContract, assess_transition,
};
use crate::fleet::{build, deploy, health, health_runtime, inventory, signal, transport};

// Never interpolate an SSH diagnostic, partial receipt or local command into a report.
#[derive(Debug)]
struct ObservationFailure(&'static str);

impl std::fmt::Display for ObservationFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

fn read_observation(host: &str, output: &ProcessOutput) -> Result<Option<Observation>> {
    if output.succeeded() {
        return Observation::parse(host, &output.stdout)
            .map(Some)
            .context(ObservationFailure(
                "invalid or incomplete target observation",
            ));
    }

    // Host key and authentication failures take precedence over a dropped proxy hop.
    let reason = match output.status {
        ProcessStatus::Signal(_) => "target observation interrupted by signal",
        ProcessStatus::Code(124) => "target observation timed out",
        _ if transport::output_indicates_host_key_failure(&output.stderr) => {
            "target not observed; SSH host key verification failed"
        }
        ProcessStatus::Code(255) if output.stderr.contains("Permission denied") => {
            "target not observed; SSH authentication denied"
        }
        ProcessStatus::Code(255)
            if output_indicates_transport_loss(&output.stderr)
                || output.stderr.contains("Connection refused") =>
        {
            return Ok(None);
        }
        ProcessStatus::Code(255) => "target not observed; SSH exited 255; check route and target",
        _ if output.stderr.contains("sudo:") => "target not observed; check sudo read authority",
        _ => "target observation command failed; check read authority and installed state",
    };
    Err(anyhow!(ObservationFailure(reason)))
}

fn observation_detail(error: &anyhow::Error) -> &'static str {
    if let Some(failure) = error.downcast_ref::<ObservationFailure>() {
        return failure.0;
    }
    match error
        .downcast_ref::<std::io::Error>()
        .map(std::io::Error::kind)
    {
        Some(std::io::ErrorKind::BrokenPipe) => {
            "target observation pipe closed before dispatch completed"
        }
        Some(std::io::ErrorKind::NotFound) => "target observation executable or path not found",
        Some(_) => "target observation I/O failed",
        None => Transition::Unavailable.reason(),
    }
}

impl NativeFleetEffects<'_> {
    /// Query only selected contracts. Native plans are optional; a flake
    /// without them still goes through exact, target-side admission.
    fn transition_contracts(&mut self) -> Result<BTreeMap<String, Option<TransitionContract>>> {
        let mut requested = String::new();
        let mut names = BTreeSet::new();
        for host in &self.selection.ordered {
            let name = self.invocation.options.configuration_for(host);
            inventory::validate_host_name(name)?;
            if names.insert(name) {
                requested.push_str(&format!("\"{name}\" = null;"));
            }
        }
        let nix = self.nix_program.to_string_lossy();
        let eval = [
            "--option".into(),
            "allow-import-from-derivation".into(),
            "false".into(),
        ];
        // Select the optional output lazily. Only absence is compatible with
        // older sources; a failed evaluation must not disable early admission.
        let mut query = build::query::FlakeQuery::value(".").command(&nix, &eval, ".");
        query.args.extend([
            "--apply".into(),
            format!(
                "outputs: builtins.mapAttrs (_: plan: plan.transition or null) \
                     (builtins.intersectAttrs {{ {requested} }} (outputs.nixbot.plans or {{}}))"
            ),
        ]);
        let scope: Arc<dyn TaskScope> = self.progress.phase_scope();
        run_step(&scope, PhaseStep::Transition, |task| {
            // Render parsed facts, not the protocol stream, even in verbose mode.
            let output = self.host_runtime.execute_local_command(
                &query,
                EffectKind::ReadOnly,
                InternalTask::child(task.name().to_owned(), task),
            )?;
            if !output.succeeded() {
                bail!(
                    "cannot evaluate selected deployment contracts: {}",
                    output.stderr.trim()
                );
            }
            serde_json::from_str(&output.stdout).context("invalid deployment transition catalog")
        })
    }

    // Unlike execution_target(), inspection must never provision transport.
    fn inspection_target(&mut self, host: &str) -> Result<HostExecutionTarget> {
        let resolved = resolve_host(self.inventory, host, &self.invocation.options)?;
        // The primary login may not exist until explicit bootstrap runs.
        if self.invocation.options.bootstrap && !self.local_target(&resolved)? {
            return self.operator_target(&resolved);
        }
        self.execution_target_for_resolved(&resolved)
    }

    // Only a transport failure, not authentication or a bad record, can mean
    // that a parent needs to provision its child.
    fn observe_transition(&mut self, target: &HostExecutionTarget) -> Result<Option<Observation>> {
        let host = &target.route.endpoint.node;
        let scope: Arc<dyn TaskScope> = self.progress.host_scope(host);
        run_step(&scope, SnapshotStep::Transition, |task| {
            let output = self.host_runtime.execute_remote_root_command_bounded(
                target,
                &deploy::observation_command_for(self.force_admission_for(host)),
                EffectKind::ReadOnly,
                InternalTask::child(task.name().to_owned(), task),
            )?;
            read_observation(host, &output)
        })
    }

    pub(in crate::fleet) fn inspect_transitions(
        &mut self,
        identity: Option<(&str, &str)>,
    ) -> Result<Option<serde_json::Value>> {
        let status = self.invocation.action == Action::Status;
        let explicit = identity.is_some();
        let report = identity.filter(|_| crate::progress::json_output());
        let contracts = if status {
            BTreeMap::new()
        } else {
            self.transition_contracts()?
        };
        let desired_for = |host: &str| {
            let configuration = self.invocation.options.configuration_for(host);
            contracts.get(configuration).and_then(Option::as_ref)
        };
        // The same admission limits as snapshots, without provisioning or
        // waiting for a parent wave. Render in roster order, not finish order.
        let context = self.worker_context();
        let control = self.admission_control(self.invocation.options.deploy_jobs, true)?;
        let targets = self.selection.ordered.iter().map(String::as_str).collect();
        let inventory = self.inventory;
        let inspections = scheduling::dispatch(
            self.domain_tasks(targets, |host| *host)?,
            &control,
            &self.progress,
            |host| {
                let entry = &inventory.hosts[host];
                let desired = desired_for(host);
                let outcome =
                    |transition: Transition, facts| (transition, facts, transition.reason());
                if !status && entry.deploy == DeployMode::Skip {
                    return outcome(Transition::Skipped, None);
                }
                if !explicit && desired.is_none() {
                    return outcome(Transition::NotAssessed, None);
                }
                match context.create().and_then(|mut worker| {
                    let target = worker.inspection_target(host)?;
                    worker.observe_transition(&target)
                }) {
                    Ok(Some(facts)) => {
                        let transition = match desired {
                            Some(contract) => assess_transition(&facts, contract),
                            None if status => Transition::Observed,
                            None => Transition::NotAssessed,
                        };
                        outcome(transition, Some(facts))
                    }
                    Ok(None)
                        if !status
                            && entry.parent.is_some()
                            && entry.parent_reconcile_command.is_some() =>
                    {
                        outcome(Transition::ProvisionParent, None)
                    }
                    Ok(None) => {
                        let detail = if entry.parent.is_some() {
                            "SSH transport lost or refused; check guest presence and address on the parent"
                        } else {
                            "target not observed; SSH transport lost or refused"
                        };
                        (Transition::Unavailable, None, detail)
                    }
                    Err(error) => (Transition::Unavailable, None, observation_detail(&error)),
                }
            },
            |_| context.stopped(),
            |_, _| {},
        )?;
        self.check_forward_work()?;
        signal::check_interrupted()?;
        let mut hosts = Vec::with_capacity(self.selection.ordered.len());
        for (host, inspection) in self.selection.ordered.iter().zip(inspections) {
            let entry = &self.inventory.hosts[host];
            let (transition, observed, detail) =
                inspection.context("deployment inspection interrupted")?;
            if !explicit && !transition.blocks_inspection() {
                continue;
            }
            hosts.push(HostPlan {
                host,
                configuration: self.invocation.options.configuration_for(host),
                deploy: entry.deploy,
                force_admission: self.force_admission_for(host),
                dependencies: &entry.deps,
                parent: entry.parent.as_deref(),
                desired: desired_for(host),
                observed,
                transition,
                detail,
            });
        }
        if !explicit {
            for host in &hosts {
                self.progress.transition_notice(host);
            }
            let blockers = hosts
                .iter()
                .filter(|h| h.deploy == DeployMode::Strict && h.transition.blocks())
                .map(|h| format!("{}: {}", h.host, h.detail))
                .collect::<Vec<_>>();
            anyhow::ensure!(
                blockers.is_empty(),
                "required deployment transitions blocked: {}",
                blockers.join("; ")
            );
            return Ok(None);
        }
        let blockers = hosts.iter().filter(|host| host.blocks_required()).count();
        let goal = deploy_goal(self.invocation.options.goal).as_str();
        if let Some((revision, source)) = report {
            let mut result = serde_json::json!({
                "revision": revision, "source": source, "goal": goal,
                "levels": self.selection.levels, "hosts": hosts, "summary": {"required_blockers": blockers}
            });
            if self.invocation.options.force_admission {
                result["force_admission"] = true.into();
            }
            if blockers > 0 {
                return Err(BlockedPlan(result).into());
            }
            return Ok(Some(result));
        }
        self.progress.inspection_summary(
            &hosts,
            (!status).then_some(goal),
            self.invocation.options.verbose,
            blockers,
        );
        anyhow::ensure!(blockers == 0, "required hosts failed inspection");
        Ok(None)
    }

    pub(in crate::fleet) fn recover_activation(
        &mut self,
        host: &str,
        attempt: &str,
    ) -> Result<Option<serde_json::Value>> {
        anyhow::ensure!(
            self.selection.ordered.iter().any(|name| name == host)
                && self.inventory.hosts[host].deploy != DeployMode::Skip,
            "retained target not in the effective deployment roster"
        );
        let id = format!("{host}:{attempt}");
        let deadline = Instant::now()
            + Duration::from_secs(
                self.settings.remote_activation_runtime_max_seconds
                    + self.settings.remote_activation_stop_timeout_seconds,
            );
        let mut prior = None;
        let target = self.inspection_target(host)?;
        loop {
            self.check_forward_work()?;
            let remaining = deadline.saturating_duration_since(Instant::now());
            anyhow::ensure!(
                !remaining.is_zero(),
                "{id}: observation deadline reached; writer settlement is unknown"
            );
            let receipt = self
                .observe_transition(&target)
                .map_err(|_| {
                    anyhow::anyhow!("{id}: target observation failed; inspect fleet status")
                })?
                .with_context(|| format!("{id}: target unreachable; activation outcome unknown"))?
                .attempt
                .context("no retained deployment on target")?;
            anyhow::ensure!(receipt.id == id, "{id} superseded by {}", receipt.id);
            anyhow::ensure!(
                !receipt.rollback,
                "{id}: superseded by rollback; inspect fleet status"
            );
            if matches!(self.invocation.action, Action::AcknowledgeRejection { .. }) {
                anyhow::ensure!(
                    receipt.reviewable_rejection,
                    "{id}: not a settled switch rejection"
                );
                let command = deploy::acknowledge_rejection_command(
                    &receipt.unit,
                    &receipt.requested,
                    &receipt.previous,
                    Duration::from_secs(self.settings.state_lock_timeout_seconds),
                )?;
                let reviewed = self.host_runtime.execute_remote_root_command_bounded(
                    &target,
                    &command,
                    EffectKind::Mutation,
                    InternalTask::new(format!("review-rejection-{host}")),
                );
                anyhow::ensure!(
                    reviewed.is_ok_and(|output| output.succeeded()),
                    "{id}: rejection review refused or unconfirmed; inspect fleet status"
                );
                if crate::progress::json_output() {
                    return Ok(Some(
                        serde_json::json!({"deployment_id":id,"review":"pre_switch_rejection","activated":false}),
                    ));
                }
                eprintln!(
                    "{id}: rejection acknowledged; no activation submitted; run a fresh plan"
                );
                return Ok(None);
            }
            if let Some(previous) = &prior {
                anyhow::ensure!(
                    receipt.continues(previous),
                    "{id}: activation receipt changed during recovery; inspect fleet status"
                );
            }
            if prior.is_some_and(|previous| previous.recovery == Recovery::Verify) {
                // The original controller may have left this exact candidate
                // rooted when it lost the observer. Never remove a foreign pin.
                let release =
                    deploy::release_candidate_lease_command(attempt, host, &receipt.requested);
                if !self
                    .host_runtime
                    .execute_remote_root_command_bounded(
                        &target,
                        &release,
                        EffectKind::Mutation,
                        InternalTask::new(format!("resume-release-{host}")),
                    )
                    .is_ok_and(|output| output.succeeded())
                {
                    eprintln!("{id}: candidate lease cleanup deferred");
                }
                if !crate::progress::json_output() {
                    eprintln!("{id}: verified {}", receipt.requested.as_str());
                    return Ok(None);
                }
                return Ok(Some(serde_json::json!({
                    "deployment_id":id, "generation":receipt.requested, "health":"verified"
                })));
            }
            match receipt.recovery {
                Recovery::Reattach => {
                    self.progress.detail(format!(
                        "{id}: {} phase={} remaining={}s",
                        receipt.unit,
                        receipt.phase,
                        remaining.as_secs()
                    ));
                    self.host_runtime
                        .wait(remaining.min(Duration::from_secs(2)));
                }
                Recovery::ResumePromotion => {
                    let command = deploy::resume_promotion_command(
                        &receipt.unit,
                        &receipt.requested,
                        &receipt.previous,
                        receipt
                            .previous_profile
                            .as_ref()
                            .context("missing previous profile")?,
                        remaining.min(Duration::from_secs(
                            self.settings.state_lock_timeout_seconds,
                        )),
                    )?;
                    let promoted = self.host_runtime.execute_remote_root_command_bounded(
                        &target,
                        &command,
                        EffectKind::Mutation,
                        InternalTask::new(format!("resume-promotion-{host}")),
                    );
                    anyhow::ensure!(
                        promoted.is_ok_and(|output| output.succeeded()),
                        "{id}: profile promotion unconfirmed; inspect fleet status"
                    );
                }
                Recovery::Verify => {
                    let ignored = self.inventory.hosts[host]
                        .health_check
                        .ignore
                        .iter()
                        .cloned()
                        .collect();
                    let report = health_runtime::check_managed_health_with_ignored_system_units(
                        &mut self.host_runtime,
                        &target,
                        &ignored,
                    )
                    .map_err(|_| {
                        anyhow::anyhow!(
                            "{id}: post-switch health unconfirmed; inspect fleet status"
                        )
                    })?;
                    anyhow::ensure!(
                        matches!(report.decision, health::HealthDecision::Healthy { .. }),
                        "{id}: post-switch health failed; no speculative rollback"
                    );
                }
                Recovery::RetryPreparation => {
                    bail!("{id}: preparation never switched; request a new admitted deployment")
                }
                Recovery::RetryAfterRejection => {
                    bail!("{id}: reviewed pre-switch veto; request a new admitted deployment")
                }
                Recovery::PendingReboot => bail!(
                    "{id}: pending reboot; cannot verify the staged system while its predecessor is running"
                ),
                Recovery::Blocked => bail!(
                    "{id}: unsafe to resume phase {}; no activation replayed",
                    receipt.phase
                ),
            }
            prior = Some(receipt);
        }
    }
}
