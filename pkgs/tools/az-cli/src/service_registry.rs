use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

use crate::agent_adapter::AgentInventory;
use crate::programs::nix::Nix;
use crate::repository::Repository;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum BindingKind {
    Host,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostBinding {
    #[serde(rename = "kind")]
    _kind: BindingKind,
    pub host: String,
    host_resource: Option<String>,
    pub resource: String,
}

impl HostBinding {
    pub fn check_inventory(&self, config: &AgentInventory, explicitly_named: bool) -> Result<()> {
        let host = config.host(&self.host)?;
        let agrees = match (&self.host_resource, &host.host_resource) {
            (Some(expected), Some(configured)) => expected == configured,
            (Some(expected), None) => {
                explicitly_named || expected.strip_prefix("host:") == Some(self.host.as_str())
            }
            (None, _) => explicitly_named,
        };
        ensure!(
            agrees,
            "service binding disagrees with configured inventory identity for {:?}",
            self.host
        );
        ensure!(
            self.resource
                .strip_prefix("service:")
                .is_some_and(|id| !id.is_empty()),
            "invalid agent service binding {:?}",
            self.resource
        );
        Ok(())
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServicePlacement {
    pub scope: String,
    pub stack: String,
    pub owner: String,
    pub stable: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Resolution {
    service: String,
    placement: Option<ServicePlacement>,
    binding: HostBinding,
    destination: Option<HostBinding>,
}

pub struct ResolvedServiceMove {
    pub placement: ServicePlacement,
    pub source: HostBinding,
    pub target: HostBinding,
}

pub struct ServiceMoveResolutionRequest<'a> {
    pub stack: Option<&'a str>,
    pub scope: Option<&'a str>,
    pub services: &'a [String],
    pub source: &'a str,
    pub target: &'a str,
}

#[derive(Default, Serialize)]
struct Query<'a> {
    services: Vec<&'a str>,
    stack: Option<&'a str>,
    scope: Option<&'a str>,
    host: Option<&'a str>,
    source: Option<&'a str>,
    target: Option<&'a str>,
}

impl Query<'_> {
    fn evaluate(&self, repository: &Repository, nix_program: &Path) -> Result<Vec<Resolution>> {
        ensure!(
            self.stack.is_none() || self.scope.is_none(),
            "--stack and --scope are mutually exclusive"
        );
        for (kind, value) in [
            ("scope", self.scope),
            ("stack", self.stack),
            ("host", self.host),
            ("source host", self.source),
            ("target host", self.target),
        ] {
            if let Some(value) = value {
                validate_registry_name(kind, value)?;
            }
        }
        for service in &self.services {
            validate_registry_name("service", service)?;
        }
        let literal = serde_json::to_string(&serde_json::to_string(self)?)?;
        let value = Nix::new(nix_program.to_owned())?.eval_installable_apply_json(
            repository.root(),
            ".#az",
            &format!(
                "manager: if manager ? serviceBindingsFor then manager.serviceBindingsFor (builtins.fromJSON {literal}) else throw \"this repository predates the exact AZ service-binding contract; use its matching manager or update the checkout\""
            ),
        )?;
        let rows: Vec<Resolution> =
            serde_json::from_value(value).context("decode exact service bindings")?;
        ensure!(
            rows.iter()
                .map(|r| r.service.as_str())
                .eq(self.services.iter().copied()),
            "repository returned bindings for a different service set"
        );
        for row in &rows {
            ensure!(
                self.host
                    .or(self.source)
                    .is_none_or(|host| row.binding.host == host),
                "repository bound a foreign service host"
            );
            ensure!(
                row.destination
                    .as_ref()
                    .map(|endpoint| endpoint.host.as_str())
                    == self.target,
                "repository bound a foreign move destination"
            );
            ensure!(
                row.placement.is_some() == self.host.is_none(),
                "repository returned unexpected service placement"
            );
            if let Some(placement) = &row.placement {
                ensure!(
                    self.stack.is_none_or(|s| placement.stack == s)
                        && self.scope.is_none_or(|s| placement.scope == s),
                    "repository selected a foreign scope"
                );
            }
        }
        Ok(rows)
    }
}

/// A retained move already owns an exact scope and resource binding. A stack
/// selector on retry is a constraint on that scope's identity, not a request
/// to select current placement. Keep old journals and projection hashes intact.
pub fn validate_retained_stack(
    repository: &Repository,
    nix_program: &Path,
    stack: &str,
    scope: &str,
    owner: &str,
) -> Result<()> {
    for (kind, value) in [("stack", stack), ("scope", scope), ("owner", owner)] {
        validate_registry_name(kind, value)?;
    }
    let scope_literal = serde_json::to_string(scope)?;
    let identity = Nix::new(nix_program.to_owned())?.eval_installable_apply_json(
        repository.root(),
        ".#az.scopeCatalog",
        &format!("catalog: let row = builtins.getAttr {scope_literal} catalog; in {{ inherit (row) stack owner; }}"),
    ).with_context(|| format!("cannot verify retained scope {scope:?}; omit --stack, pass its exact --scope, or use transaction resume"))?;
    ensure!(
        identity.get("stack").and_then(serde_json::Value::as_str) == Some(stack)
            && identity.get("owner").and_then(serde_json::Value::as_str) == Some(owner),
        "requested stack {stack:?} does not match retained scope {scope:?} and owner {owner:?}"
    );
    Ok(())
}

pub fn resolve_service_moves(
    repository: &Repository,
    nix_program: &Path,
    request: ServiceMoveResolutionRequest<'_>,
) -> Result<Vec<ResolvedServiceMove>> {
    Query {
        services: request.services.iter().map(String::as_str).collect(),
        stack: request.stack,
        scope: request.scope,
        source: Some(request.source),
        target: Some(request.target),
        ..Query::default()
    }
    .evaluate(repository, nix_program)?
    .into_iter()
    .map(|row| {
        Ok(ResolvedServiceMove {
            placement: row.placement.context("missing move placement")?,
            source: row.binding,
            target: row.destination.context("missing move destination")?,
        })
    })
    .collect()
}

pub fn resolve_service_host(
    repository: &Repository,
    nix_program: &Path,
    stack: Option<&str>,
    scope: Option<&str>,
    service: &str,
    host: Option<&str>,
) -> Result<HostBinding> {
    Ok(Query {
        services: vec![service],
        stack: if host.is_some() { None } else { stack },
        scope: if host.is_some() { None } else { scope },
        host,
        ..Query::default()
    }
    .evaluate(repository, nix_program)?
    .pop()
    .context("missing service binding")?
    .binding)
}

fn validate_registry_name(kind: &str, value: &str) -> Result<()> {
    if value.is_empty()
        || value.len() > 64
        || !value
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        bail!("{kind} name {value:?} contains unsupported characters");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_names_are_deliberately_narrow() {
        assert!(validate_registry_name("service", "zulip-main_2").is_ok());
        for invalid in ["x${bad}", "-zulip", "", &"z".repeat(65)] {
            assert!(validate_registry_name("service", invalid).is_err());
        }
    }

    #[test]
    fn unsupported_binding_kind_is_not_a_host() {
        assert!(serde_json::from_value::<HostBinding>(serde_json::json!({
            "kind": "cluster", "host": "target", "host_resource": "host:target", "resource": "service:mail"
        })).is_err());
    }
}
