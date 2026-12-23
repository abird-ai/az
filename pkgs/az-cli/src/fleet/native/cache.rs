//! Optional builder-side roots. Cache availability is never activation authority.

use super::*;
use crate::fleet::cli::ActivationGoal;

pub(super) enum CacheBatch<'a> {
    Stage,
    Finish { healthy: &'a BTreeSet<String> },
}

impl NativeFleetEffects<'_> {
    pub(super) fn update_fleet_cache(&mut self, batch: CacheBatch<'_>) {
        let Some(url) = self
            .inventory
            .config
            .repo_url
            .as_deref()
            .filter(|url| !url.is_empty())
        else {
            return;
        };
        let options = &self.invocation.options;
        let builder = self.build_host();
        if !matches!(self.invocation.action, Action::Deploy | Action::Run)
            || options.goal != ActivationGoal::Switch
            || options.dry_run
            || options.no_verify
            || self.owned.is_some()
            || !self.inventory.config.builders.contains(&builder)
        {
            return;
        }
        let (operation, phase) = match batch {
            CacheBatch::Stage if self.deploy_failures.is_empty() => ("stage", Phase::Acquire),
            CacheBatch::Finish { .. } if self.cache_staged => ("finish", Phase::Health),
            _ => return,
        };
        // The builder owns the namespace. Match the inventory without forwarding a URL.
        let mut args = vec![
            operation.to_owned(),
            format!("{:x}", Sha256::digest(url.as_bytes())),
            self.invocation_id.to_string(),
        ];
        let header_len = args.len();
        for (host, closure) in &self.builder_closures {
            let include = match batch {
                CacheBatch::Stage => {
                    self.acquired.get(host) == Some(&closure.path)
                        || self.deploy_skipped.contains(host)
                }
                CacheBatch::Finish { healthy } => healthy.contains(host),
            };
            if include {
                args.extend([host.clone(), closure.path.as_str().to_owned()]);
            }
        }
        // An empty finish still discards this run's failed pins.
        if matches!(batch, CacheBatch::Stage) && args.len() == header_len {
            return;
        }
        let command = CommandSpec::new("/run/current-system/sw/bin/az-fleet-cache", args);
        let result = (|| -> Result<bool> {
            let resolved = resolve_host(self.inventory, &builder, options)?;
            let target = self.execution_target_for_resolved(&resolved)?;
            let output = self.host_runtime.execute_remote_command_bounded(
                &target,
                &command,
                EffectKind::Mutation,
                InternalTask::new(format!("fleet-cache-{operation}-{builder}")),
            )?;
            // Builders without the optional helper do not participate.
            if matches!(batch, CacheBatch::Stage) && output.status == ProcessStatus::Code(127) {
                return Ok(false);
            }
            if !output.succeeded() || output.skipped {
                bail!("helper returned {:?}", output.status);
            }
            Ok(matches!(batch, CacheBatch::Stage))
        })();
        self.cache_staged = matches!(result, Ok(true));
        if let Err(error) = result {
            self.workflow_warnings.push(WorkflowWarning {
                phase,
                host: builder,
                detail: format!("fleet cache {operation} skipped: {error:#}"),
            });
        }
    }
}
