use super::store::WorkspaceStoreDocument;
use super::{
    CredentialAuthKind, CredentialProfile, CredentialProfileSource, CredentialProfileStatus,
    WorkspaceService,
};
use crate::config::{Config, ConfigResolutionScope};
use anyhow::{anyhow, bail, Context, Result};
use chrono::Utc;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct ProfileResolution {
    pub provider: String,
    pub secret_keys: HashMap<String, String>,
    pub parameters: BTreeMap<String, String>,
}

impl WorkspaceService {
    pub fn credential_profiles(&self) -> Result<Vec<CredentialProfile>> {
        let document = self.store.load()?;
        Ok(effective_profiles(&document))
    }

    pub(crate) async fn refreshed_credential_profiles(&self) -> Result<Vec<CredentialProfile>> {
        // An alias refresh failure must not hide other stored profiles.
        if let Err(error) = self.sync_global_alias_profiles().await {
            tracing::warn!(%error, "Failed to refresh provider credential profiles");
        }
        self.listed_credential_profiles().await
    }

    /// Profiles as a credential picker presents them: an alias whose provider is
    /// no longer set up (see `set_up_alias_profile`) is listed as `Missing`.
    /// Stored profiles and credential resolution are unchanged, so an existing
    /// binding or pinned chat behaves exactly as before.
    pub async fn listed_credential_profiles(&self) -> Result<Vec<CredentialProfile>> {
        let mut profiles = self.credential_profiles()?;
        for profile in &mut profiles {
            if profile.source == CredentialProfileSource::GlobalConfigurationAlias
                && profile.status == CredentialProfileStatus::Configured
                && set_up_alias_profile(&profile.provider_or_service_id)
                    .await
                    .is_none()
            {
                profile.status = CredentialProfileStatus::Missing;
            }
        }
        Ok(profiles)
    }

    pub fn profile_usage(&self, profile_id: &str) -> Result<Vec<(String, String)>> {
        let document = self.store.load()?;
        Ok(document
            .workspaces
            .iter()
            .filter(|workspace| {
                workspace
                    .credential_bindings
                    .iter()
                    .any(|binding| binding.credential_profile_id == profile_id)
            })
            .map(|workspace| (workspace.id.clone(), workspace.name.clone()))
            .collect())
    }

    pub async fn create_profile(
        &self,
        name: String,
        provider: String,
        auth_kind: super::CredentialAuthKind,
        non_secret_fields: BTreeMap<String, String>,
        secret_fields: Vec<super::CredentialFieldUpdate>,
    ) -> Result<CredentialProfile> {
        let _guard = self.operation_lock.lock().await;
        let _transaction = self.store.lock_credential_transaction()?;
        let declared = declared_provider_keys(&provider).await?;
        validate_profile_fields(&declared, &non_secret_fields, &secret_fields, &[])?;
        let id = Uuid::now_v7().to_string();
        let secret_updates = secret_fields
            .iter()
            .map(|field| {
                (
                    profile_secret_key(&id, &field.key),
                    Value::String(field.value.clone()),
                )
            })
            .collect::<Vec<_>>();
        let now = Utc::now().to_rfc3339();
        let mut profile = CredentialProfile {
            id: id.clone(),
            name: super::service::normalized_name(&name)?,
            provider_or_service_id: provider,
            auth_kind,
            configured_secret_fields: secret_fields
                .iter()
                .map(|field| field.key.clone())
                .collect(),
            non_secret_fields,
            status: CredentialProfileStatus::Missing,
            source: CredentialProfileSource::WorkspaceSecureStorage,
            created_at: now.clone(),
            updated_at: now,
        };
        profile.status = profile_status(&profile, &declared);
        let required_secret_fields = required_secret_fields(&declared);
        self.store.mutate(|document| {
            if document
                .credential_profiles
                .iter()
                .any(|item| item.name.eq_ignore_ascii_case(&profile.name))
            {
                bail!("credential profile name is already in use");
            }
            document
                .workspace_profile_required_secret_fields
                .insert(profile.id.clone(), required_secret_fields.clone());
            document.credential_profiles.push(profile.clone());
            document.credential_profiles.sort_by(profile_order);
            Ok(profile.clone())
        })?;
        if let Err(error) = Config::global().set_secret_values(&secret_updates) {
            let rollback = self.store.mutate(|document| {
                document
                    .credential_profiles
                    .retain(|item| item.id != profile.id);
                document
                    .workspace_profile_required_secret_fields
                    .remove(&profile.id);
                Ok(())
            });
            if let Err(rollback_error) = rollback {
                tracing::error!(%rollback_error, "Failed to roll back credential profile metadata");
            }
            return Err(error.into());
        }
        self.credential_profiles()?
            .into_iter()
            .find(|item| item.id == profile.id)
            .ok_or_else(|| anyhow!("credential profile was not persisted"))
    }

    pub async fn update_profile(
        &self,
        profile_id: &str,
        name: String,
        auth_kind: super::CredentialAuthKind,
        non_secret_fields: BTreeMap<String, String>,
        secret_fields: Vec<super::CredentialFieldUpdate>,
        clear_secret_fields: Vec<String>,
    ) -> Result<CredentialProfile> {
        let _guard = self.operation_lock.lock().await;
        let _transaction = self.store.lock_credential_transaction()?;
        let original_document = self.store.load()?;
        let existing = original_document
            .credential_profiles
            .iter()
            .find(|profile| profile.id == profile_id)
            .cloned()
            .ok_or_else(|| anyhow!("credential profile not found"))?;
        if existing.source != CredentialProfileSource::WorkspaceSecureStorage {
            bail!("global and distribution credential profiles cannot be edited here");
        }
        let declared = declared_provider_keys(&existing.provider_or_service_id).await?;
        validate_profile_fields(
            &declared,
            &non_secret_fields,
            &secret_fields,
            &clear_secret_fields,
        )?;
        let name = super::service::normalized_name(&name)?;
        if original_document
            .credential_profiles
            .iter()
            .any(|item| item.id != profile_id && item.name.eq_ignore_ascii_case(&name))
        {
            bail!("credential profile name is already in use");
        }
        let updates = secret_fields
            .iter()
            .map(|field| {
                (
                    profile_secret_key(profile_id, &field.key),
                    Value::String(field.value.clone()),
                )
            })
            .collect::<Vec<_>>();
        let deletions = clear_secret_fields
            .iter()
            .map(|key| profile_secret_key(profile_id, key))
            .collect::<Vec<_>>();
        let old_requirements = original_document
            .workspace_profile_required_secret_fields
            .get(profile_id)
            .cloned();
        let mut desired = existing.clone();
        desired.name = name;
        desired.auth_kind = auth_kind;
        desired.non_secret_fields = non_secret_fields;
        let mut configured: HashSet<_> = desired.configured_secret_fields.drain(..).collect();
        configured.extend(secret_fields.iter().map(|field| field.key.clone()));
        for key in &clear_secret_fields {
            configured.remove(key);
        }
        desired.configured_secret_fields = configured.into_iter().collect();
        desired.configured_secret_fields.sort();
        desired.status = profile_status(&desired, &declared);
        desired.updated_at = Utc::now().to_rfc3339();
        let required_secret_fields = required_secret_fields(&declared);
        self.store.mutate(|document| {
            let profile = document
                .credential_profiles
                .iter_mut()
                .find(|profile| profile.id == profile_id)
                .ok_or_else(|| anyhow!("credential profile not found"))?;
            *profile = desired.clone();
            document
                .workspace_profile_required_secret_fields
                .insert(profile_id.to_string(), required_secret_fields.clone());
            add_pending_deletions(document, &deletions);
            Ok(())
        })?;
        if let Err(error) = Config::global().update_secret_values(&updates, &deletions) {
            let rollback = self.store.mutate(|document| {
                if let Some(profile) = document
                    .credential_profiles
                    .iter_mut()
                    .find(|profile| profile.id == profile_id)
                {
                    *profile = existing.clone();
                }
                match old_requirements.clone() {
                    Some(fields) => {
                        document
                            .workspace_profile_required_secret_fields
                            .insert(profile_id.to_string(), fields);
                    }
                    None => {
                        document
                            .workspace_profile_required_secret_fields
                            .remove(profile_id);
                    }
                }
                remove_pending_deletions(document, &deletions);
                Ok(())
            });
            if let Err(rollback_error) = rollback {
                tracing::error!(%rollback_error, "Failed to roll back credential profile metadata");
            }
            return Err(error.into());
        }
        self.store.mutate(|document| {
            remove_pending_deletions(document, &deletions);
            Ok(())
        })?;
        self.credential_profiles()?
            .into_iter()
            .find(|profile| profile.id == profile_id)
            .ok_or_else(|| anyhow!("credential profile was not persisted"))
    }

    pub async fn delete_profile(&self, profile_id: &str, confirm_referenced: bool) -> Result<()> {
        let _guard = self.operation_lock.lock().await;
        let _transaction = self.store.lock_credential_transaction()?;
        let document = self.store.load()?;
        let profile = document
            .credential_profiles
            .iter()
            .find(|profile| profile.id == profile_id)
            .cloned()
            .ok_or_else(|| anyhow!("credential profile not found"))?;
        let referenced = document.workspaces.iter().any(|workspace| {
            workspace
                .credential_bindings
                .iter()
                .any(|binding| binding.credential_profile_id == profile_id)
        });
        if referenced && !confirm_referenced {
            bail!("credential profile is referenced by one or more workspaces");
        }
        if profile.source != CredentialProfileSource::WorkspaceSecureStorage {
            bail!("global and distribution credential profiles cannot be deleted here");
        }
        let keys = profile
            .configured_secret_fields
            .iter()
            .map(|key| profile_secret_key(profile_id, key))
            .collect::<Vec<_>>();
        self.store.mutate(|document| {
            document
                .credential_profiles
                .retain(|profile| profile.id != profile_id);
            document
                .distribution_profile_secret_fields
                .remove(profile_id);
            document
                .workspace_profile_required_secret_fields
                .remove(profile_id);
            add_pending_deletions(document, &keys);
            Ok(())
        })?;
        Config::global().delete_secret_values(&keys)?;
        self.store.mutate(|document| {
            remove_pending_deletions(document, &keys);
            Ok(())
        })
    }

    pub fn profile_resolution(&self, profile_id: &str) -> Result<ProfileResolution> {
        let document = self.store.load()?;
        let profile = effective_profiles(&document)
            .into_iter()
            .find(|profile| profile.id == profile_id)
            .ok_or_else(|| anyhow!("credential profile must be relinked"))?;
        if profile.status != CredentialProfileStatus::Configured {
            bail!("credential profile requires setup or relinking");
        }
        let mut secret_keys = HashMap::new();
        for key in &profile.configured_secret_fields {
            let stored = match profile.source {
                CredentialProfileSource::WorkspaceSecureStorage => {
                    profile_secret_key(&profile.id, key)
                }
                CredentialProfileSource::GlobalConfigurationAlias => key.clone(),
                CredentialProfileSource::DistributionTemplate => {
                    profile_secret_key(&profile.id, key)
                }
            };
            secret_keys.insert(key.clone(), stored);
        }
        Ok(ProfileResolution {
            provider: profile.provider_or_service_id,
            secret_keys,
            parameters: profile.non_secret_fields,
        })
    }

    pub async fn config_scope(&self, profile_id: &str) -> Result<ConfigResolutionScope> {
        let resolution = self.profile_resolution(profile_id)?;
        let entry = crate::providers::get_from_registry(&resolution.provider).await?;
        let scoped_keys = entry
            .metadata()
            .config_keys
            .iter()
            .map(|key| key.name.clone())
            .collect::<Vec<_>>();
        let parameter_values = resolution
            .parameters
            .into_iter()
            .map(|(key, value)| (key, Value::String(value)))
            .collect();
        Ok(ConfigResolutionScope::new(
            scoped_keys,
            resolution.secret_keys,
            parameter_values,
        ))
    }

    pub(super) async fn migrate_global_provider_profile(&self) -> Result<()> {
        let _guard = self.operation_lock.lock().await;
        let _transaction = self.store.lock_credential_transaction()?;
        let document = self.store.load()?;
        if document.migration_completed {
            return Ok(());
        }
        let provider = Config::global().get_gosling_provider().ok();
        let profile = if let Some(provider) = provider {
            set_up_alias_profile(&provider).await
        } else {
            None
        };
        self.store.mutate(|document| {
            if let Some((profile, required_secret_fields)) = profile {
                if !document
                    .credential_profiles
                    .iter()
                    .any(|item| item.id == profile.id)
                {
                    if let Some(default) = document
                        .workspaces
                        .iter_mut()
                        .find(|item| item.id == document.default_workspace_id)
                    {
                        let binding_id = Uuid::now_v7().to_string();
                        default.default_provider = Some(profile.provider_or_service_id.clone());
                        default.credential_bindings.push(super::CredentialBinding {
                            id: binding_id.clone(),
                            label: profile.name.clone(),
                            credential_profile_id: profile.id.clone(),
                            target_kind: super::CredentialTargetKind::Provider,
                            target_id: profile.provider_or_service_id.clone(),
                            is_default: true,
                        });
                        default.default_credential_binding_id = Some(binding_id);
                    }
                    document
                        .workspace_profile_required_secret_fields
                        .insert(profile.id.clone(), required_secret_fields);
                    document.credential_profiles.push(profile);
                }
            }
            document.migration_completed = true;
            Ok(())
        })
    }

    /// Record an alias profile for every provider the user has set up in global
    /// configuration, so a workspace can bind a key the user saved on the
    /// Providers screen instead of re-entering it here. The secret itself stays
    /// in global storage; only the reference is recorded.
    ///
    /// A provider whose credentials are later removed keeps its profile, which
    /// recomputes to `Missing` rather than vanishing, so an existing binding
    /// reports that it needs relinking instead of silently resolving to nothing.
    pub async fn sync_global_alias_profiles(&self) -> Result<()> {
        let mut discovered = Vec::new();
        for (metadata, _) in crate::providers::providers().await {
            if let Some(alias) = set_up_alias_profile(&metadata.name).await {
                discovered.push(alias);
            }
        }
        if discovered.is_empty() {
            return Ok(());
        }
        let _guard = self.operation_lock.lock().await;
        let _transaction = self.store.lock_credential_transaction()?;
        self.store.mutate(|document| {
            merge_alias_profiles(document, &discovered);
            Ok(())
        })
    }

    pub(super) async fn cleanup_pending_secret_deletions(&self) -> Result<()> {
        let _guard = self.operation_lock.lock().await;
        let _transaction = self.store.lock_credential_transaction()?;
        let pending = self.store.load()?.pending_secret_deletions;
        if pending.is_empty() {
            return Ok(());
        }
        if let Err(error) = Config::global().delete_secret_values(&pending) {
            tracing::warn!(%error, "Deferred credential cleanup remains pending");
            return Ok(());
        }
        self.store.mutate(|document| {
            remove_pending_deletions(document, &pending);
            Ok(())
        })
    }
}

/// The alias profile for `provider` when the user has set it up: its declared
/// keys qualify (see `alias_profile_from_declared`) and the provider inventory
/// reports it configured, the same test the provider lists use.
async fn set_up_alias_profile(provider: &str) -> Option<(CredentialProfile, Vec<String>)> {
    let entry = crate::providers::get_from_registry(provider).await.ok()?;
    let alias = alias_profile_from_declared(provider, &entry.metadata().config_keys)?;
    entry.inventory_configured().then_some(alias)
}

/// Adds alias profiles the document does not already carry. Re-running with the
/// same input is a no-op, so this is safe on every profile listing.
fn merge_alias_profiles(
    document: &mut WorkspaceStoreDocument,
    discovered: &[(CredentialProfile, Vec<String>)],
) {
    for (profile, required_secret_fields) in discovered {
        let known = document
            .credential_profiles
            .iter()
            .any(|item| item.id == profile.id);
        // Profile names are unique case-insensitively; yield to a name the user
        // already chose rather than failing the whole sync.
        let name_taken = document
            .credential_profiles
            .iter()
            .any(|item| item.id != profile.id && item.name.eq_ignore_ascii_case(&profile.name));
        if known || name_taken {
            continue;
        }
        document
            .workspace_profile_required_secret_fields
            .insert(profile.id.clone(), required_secret_fields.clone());
        document.credential_profiles.push(profile.clone());
    }
    document.credential_profiles.sort_by(profile_order);
}

/// An alias profile points at the provider's own global config keys instead of
/// copying the secret into workspace storage, so it only exists while those
/// keys are complete and at least one of them holds a value the user supplied.
/// Returns `None` otherwise, which is what keeps a half-configured provider out
/// of the selectable list — and a provider whose keys are all optional or
/// defaulted, which is trivially complete without the user setting anything.
fn alias_profile_from_declared(
    provider: &str,
    declared: &[crate::providers::base::ConfigKey],
) -> Option<(CredentialProfile, Vec<String>)> {
    let configured = declared
        .iter()
        .filter(|key| key.secret && Config::global().get_secret::<Value>(&key.name).is_ok())
        .map(|key| key.name.clone())
        .collect::<Vec<_>>();
    let non_secret_fields: BTreeMap<String, String> = declared
        .iter()
        .filter(|key| !key.secret)
        .filter_map(|key| {
            Config::global()
                .get_param::<Value>(&key.name)
                .ok()
                .map(|value| (key.name.clone(), config_value_string(value)))
        })
        .collect();
    if configured.is_empty() && non_secret_fields.is_empty() {
        return None;
    }
    let mut profile = CredentialProfile {
        id: format!("global-provider::{provider}"),
        name: format!("Current {provider} configuration"),
        provider_or_service_id: provider.to_string(),
        auth_kind: super::CredentialAuthKind::ConfigFields,
        configured_secret_fields: configured,
        non_secret_fields,
        status: CredentialProfileStatus::Missing,
        source: CredentialProfileSource::GlobalConfigurationAlias,
        created_at: String::new(),
        updated_at: String::new(),
    };
    profile.status = profile_status(&profile, declared);
    if profile.status != CredentialProfileStatus::Configured {
        return None;
    }
    let now = Utc::now().to_rfc3339();
    profile.created_at = now.clone();
    profile.updated_at = now;
    Some((profile, required_secret_fields(declared)))
}

pub(super) fn effective_profiles(document: &WorkspaceStoreDocument) -> Vec<CredentialProfile> {
    document
        .credential_profiles
        .iter()
        .cloned()
        .map(|profile| {
            effective_profile_with(document, profile, |key| {
                Config::global().get_secret::<Value>(key).is_ok()
            })
        })
        .collect()
}

fn effective_profile_with(
    document: &WorkspaceStoreDocument,
    mut profile: CredentialProfile,
    has_secret: impl Fn(&str) -> bool,
) -> CredentialProfile {
    let intended = if profile.source == CredentialProfileSource::DistributionTemplate {
        document
            .distribution_profile_secret_fields
            .get(&profile.id)
            .cloned()
            .unwrap_or_default()
    } else {
        profile.configured_secret_fields.clone()
    };
    profile.configured_secret_fields = intended
        .iter()
        .filter(|field| has_secret(&secret_storage_key(&profile, field)))
        .cloned()
        .collect();

    let required = if profile.source == CredentialProfileSource::DistributionTemplate {
        document
            .distribution_profile_secret_fields
            .get(&profile.id)
            .cloned()
            .unwrap_or_default()
    } else {
        document
            .workspace_profile_required_secret_fields
            .get(&profile.id)
            .cloned()
            .unwrap_or_default()
    };
    let required_available = required
        .iter()
        .all(|field| profile.configured_secret_fields.contains(field));
    profile.status = match profile.source {
        CredentialProfileSource::DistributionTemplate if required.is_empty() => {
            if profile.auth_kind == CredentialAuthKind::Local {
                CredentialProfileStatus::Configured
            } else {
                CredentialProfileStatus::NeedsAuthentication
            }
        }
        CredentialProfileSource::DistributionTemplate => {
            if required_available {
                CredentialProfileStatus::Configured
            } else {
                CredentialProfileStatus::Missing
            }
        }
        _ if !required_available || profile.status == CredentialProfileStatus::Missing => {
            CredentialProfileStatus::Missing
        }
        _ => profile.status,
    };
    profile
}

fn secret_storage_key(profile: &CredentialProfile, field: &str) -> String {
    match profile.source {
        CredentialProfileSource::GlobalConfigurationAlias => field.to_string(),
        CredentialProfileSource::WorkspaceSecureStorage
        | CredentialProfileSource::DistributionTemplate => profile_secret_key(&profile.id, field),
    }
}

fn required_secret_fields(declared: &[crate::providers::base::ConfigKey]) -> Vec<String> {
    declared
        .iter()
        .filter(|key| key.secret && key.required)
        .map(|key| key.name.clone())
        .collect()
}

fn add_pending_deletions(document: &mut WorkspaceStoreDocument, keys: &[String]) {
    for key in keys {
        if !document.pending_secret_deletions.contains(key) {
            document.pending_secret_deletions.push(key.clone());
        }
    }
    document.pending_secret_deletions.sort();
}

fn remove_pending_deletions(document: &mut WorkspaceStoreDocument, keys: &[String]) {
    document
        .pending_secret_deletions
        .retain(|pending| !keys.contains(pending));
}

fn config_value_string(value: Value) -> String {
    match value {
        Value::String(value) => value,
        value => value.to_string(),
    }
}

fn profile_order(left: &CredentialProfile, right: &CredentialProfile) -> std::cmp::Ordering {
    left.name
        .to_lowercase()
        .cmp(&right.name.to_lowercase())
        .then_with(|| left.id.cmp(&right.id))
}

const PROFILE_SECRET_KEY_PREFIX: &str = "workspace-credential::";

fn profile_secret_key(profile_id: &str, field: &str) -> String {
    format!("{PROFILE_SECRET_KEY_PREFIX}{profile_id}::{field}")
}

pub(crate) fn is_profile_secret_key(key: &str) -> bool {
    key.starts_with(PROFILE_SECRET_KEY_PREFIX)
}

async fn declared_provider_keys(provider: &str) -> Result<Vec<crate::providers::base::ConfigKey>> {
    Ok(crate::providers::get_from_registry(provider)
        .await
        .with_context(|| format!("unknown provider {provider}"))?
        .metadata()
        .config_keys
        .clone())
}

fn validate_profile_fields(
    declared: &[crate::providers::base::ConfigKey],
    parameters: &BTreeMap<String, String>,
    secrets: &[super::CredentialFieldUpdate],
    cleared: &[String],
) -> Result<()> {
    let secret_names: HashSet<_> = declared
        .iter()
        .filter(|key| key.secret)
        .map(|key| key.name.as_str())
        .collect();
    let parameter_names: HashSet<_> = declared
        .iter()
        .filter(|key| !key.secret)
        .map(|key| key.name.as_str())
        .collect();
    if secrets
        .iter()
        .any(|field| field.value.is_empty() || !secret_names.contains(field.key.as_str()))
        || cleared
            .iter()
            .any(|field| !secret_names.contains(field.as_str()))
    {
        bail!("credential request contains an undeclared or empty secret field");
    }
    if parameters
        .keys()
        .any(|key| !parameter_names.contains(key.as_str()))
    {
        bail!("credential request contains an undeclared non-secret field");
    }
    Ok(())
}

fn profile_status(
    profile: &CredentialProfile,
    declared: &[crate::providers::base::ConfigKey],
) -> CredentialProfileStatus {
    let configured: HashSet<_> = profile.configured_secret_fields.iter().collect();
    let missing = declared.iter().any(|key| {
        key.required
            && if key.secret {
                !configured.contains(&key.name)
            } else {
                !profile.non_secret_fields.contains_key(&key.name) && key.default.is_none()
            }
    });
    if missing {
        CredentialProfileStatus::Missing
    } else {
        CredentialProfileStatus::Configured
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn required_secret_status_is_derived_from_secure_storage_presence() {
        let mut document = WorkspaceStoreDocument::create_default_for_test();
        let profile = CredentialProfile {
            id: "profile".into(),
            name: "Profile".into(),
            provider_or_service_id: "provider".into(),
            configured_secret_fields: vec!["API_KEY".into()],
            status: CredentialProfileStatus::Configured,
            source: CredentialProfileSource::WorkspaceSecureStorage,
            ..CredentialProfile::default()
        };
        document
            .workspace_profile_required_secret_fields
            .insert(profile.id.clone(), vec!["API_KEY".into()]);

        let missing = effective_profile_with(&document, profile.clone(), |_| false);
        let configured = effective_profile_with(&document, profile, |_| true);

        assert_eq!(missing.status, CredentialProfileStatus::Missing);
        assert!(missing.configured_secret_fields.is_empty());
        assert_eq!(configured.status, CredentialProfileStatus::Configured);
        assert_eq!(configured.configured_secret_fields, vec!["API_KEY"]);
    }

    fn alias(id: &str, name: &str) -> (CredentialProfile, Vec<String>) {
        (
            CredentialProfile {
                id: id.into(),
                name: name.into(),
                provider_or_service_id: name.into(),
                configured_secret_fields: vec!["API_KEY".into()],
                status: CredentialProfileStatus::Configured,
                source: CredentialProfileSource::GlobalConfigurationAlias,
                ..CredentialProfile::default()
            },
            vec!["API_KEY".to_string()],
        )
    }

    #[test]
    fn alias_profiles_merge_once_and_never_displace_a_user_profile() {
        let mut document = WorkspaceStoreDocument::create_default_for_test();
        let discovered = vec![
            alias("global-provider::featherless", "featherless"),
            alias("global-provider::anthropic", "anthropic"),
        ];

        merge_alias_profiles(&mut document, &discovered);
        assert_eq!(document.credential_profiles.len(), 2);
        assert_eq!(
            document
                .workspace_profile_required_secret_fields
                .get("global-provider::featherless"),
            Some(&vec!["API_KEY".to_string()])
        );

        // Listing profiles runs this on every call, so a repeat must not
        // duplicate what is already recorded.
        merge_alias_profiles(&mut document, &discovered);
        assert_eq!(document.credential_profiles.len(), 2);
    }

    #[test]
    fn a_name_the_user_already_took_blocks_the_alias_rather_than_failing() {
        let mut document = WorkspaceStoreDocument::create_default_for_test();
        document.credential_profiles.push(CredentialProfile {
            id: "user-owned".into(),
            name: "Featherless".into(),
            source: CredentialProfileSource::WorkspaceSecureStorage,
            ..CredentialProfile::default()
        });

        // Profile names are unique case-insensitively; the user's own record wins.
        merge_alias_profiles(
            &mut document,
            &[
                alias("global-provider::featherless", "featherless"),
                alias("global-provider::anthropic", "anthropic"),
            ],
        );

        let names: Vec<_> = document
            .credential_profiles
            .iter()
            .map(|item| item.name.as_str())
            .collect();
        assert!(names.contains(&"Featherless"));
        assert!(names.contains(&"anthropic"));
        assert_eq!(
            names
                .iter()
                .filter(|name| name.eq_ignore_ascii_case("featherless"))
                .count(),
            1
        );
        assert!(!document
            .workspace_profile_required_secret_fields
            .contains_key("global-provider::featherless"));
    }

    const OLLAMA_ALIAS: &str = "global-provider::ollama";

    fn alias_status(
        profiles: &[CredentialProfile],
        profile_id: &str,
    ) -> Option<CredentialProfileStatus> {
        profiles
            .iter()
            .find(|profile| profile.id == profile_id)
            .map(|profile| profile.status)
    }

    // Ollama declares OLLAMA_HOST as required with a default, so its keys are
    // trivially complete; the provider inventory only counts it as configured
    // once a host is actually set.
    #[tokio::test]
    #[serial_test::serial]
    async fn a_provider_that_is_not_set_up_gets_no_alias_profile() {
        let _env = env_lock::lock_env([("OLLAMA_HOST", None::<&str>)]);
        let data = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let service = WorkspaceService::initialize(data.path(), root.path())
            .await
            .unwrap();

        service.sync_global_alias_profiles().await.unwrap();

        let listed = service.listed_credential_profiles().await.unwrap();
        assert_eq!(alias_status(&listed, OLLAMA_ALIAS), None);
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn a_configured_provider_gets_a_configured_alias_profile() {
        let _env = env_lock::lock_env([("OLLAMA_HOST", Some("http://127.0.0.1:9"))]);
        let data = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let service = WorkspaceService::initialize(data.path(), root.path())
            .await
            .unwrap();

        service.sync_global_alias_profiles().await.unwrap();

        let listed = service.listed_credential_profiles().await.unwrap();
        assert_eq!(
            alias_status(&listed, OLLAMA_ALIAS),
            Some(CredentialProfileStatus::Configured)
        );
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn a_stored_alias_whose_provider_is_no_longer_set_up_is_listed_as_missing() {
        let data = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let service = WorkspaceService::initialize(data.path(), root.path())
            .await
            .unwrap();
        {
            let _env = env_lock::lock_env([("OLLAMA_HOST", Some("http://127.0.0.1:9"))]);
            service.sync_global_alias_profiles().await.unwrap();
        }

        let _env = env_lock::lock_env([("OLLAMA_HOST", None::<&str>)]);
        service.sync_global_alias_profiles().await.unwrap();

        let listed = service.listed_credential_profiles().await.unwrap();
        assert_eq!(
            alias_status(&listed, OLLAMA_ALIAS),
            Some(CredentialProfileStatus::Missing)
        );
        // Only the listing changes: a binding or chat already pinned to the
        // alias resolves exactly as before.
        let stored = service.credential_profiles().unwrap();
        assert_eq!(
            alias_status(&stored, OLLAMA_ALIAS),
            Some(CredentialProfileStatus::Configured)
        );
        assert_eq!(
            service.profile_resolution(OLLAMA_ALIAS).unwrap().provider,
            "ollama"
        );
    }

    const GEMINI_CLI_ALIAS: &str = "global-provider::gemini-cli";

    // gemini-cli's only key is required but defaulted, and the inventory counts
    // that as configured, so nothing the user set is needed for it to look
    // "complete".
    #[tokio::test]
    #[serial_test::serial]
    async fn a_provider_whose_keys_are_only_defaulted_gets_no_alias_profile() {
        let _env = env_lock::lock_env([("GEMINI_CLI_COMMAND", None::<&str>)]);
        let data = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let service = WorkspaceService::initialize(data.path(), root.path())
            .await
            .unwrap();

        service.sync_global_alias_profiles().await.unwrap();

        let listed = service.listed_credential_profiles().await.unwrap();
        assert_eq!(alias_status(&listed, GEMINI_CLI_ALIAS), None);
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn an_alias_recorded_for_a_provider_nothing_was_set_up_for_is_listed_as_missing() {
        let _env = env_lock::lock_env([("GEMINI_CLI_COMMAND", None::<&str>)]);
        let data = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let service = WorkspaceService::initialize(data.path(), root.path())
            .await
            .unwrap();
        // What earlier builds recorded for such a provider on every listing.
        service
            .store
            .mutate(|document| {
                merge_alias_profiles(
                    document,
                    &[(
                        CredentialProfile {
                            id: GEMINI_CLI_ALIAS.into(),
                            name: "Current gemini-cli configuration".into(),
                            provider_or_service_id: "gemini-cli".into(),
                            status: CredentialProfileStatus::Configured,
                            source: CredentialProfileSource::GlobalConfigurationAlias,
                            ..CredentialProfile::default()
                        },
                        Vec::new(),
                    )],
                );
                Ok(())
            })
            .unwrap();

        let listed = service.listed_credential_profiles().await.unwrap();
        assert_eq!(
            alias_status(&listed, GEMINI_CLI_ALIAS),
            Some(CredentialProfileStatus::Missing)
        );
        let stored = service.credential_profiles().unwrap();
        assert_eq!(
            alias_status(&stored, GEMINI_CLI_ALIAS),
            Some(CredentialProfileStatus::Configured)
        );
    }
}
