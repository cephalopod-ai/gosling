use super::CanonicalModel;
use anyhow::{Context, Result};
use once_cell::sync::Lazy;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, OnceLock};

type CatalogResolver = fn() -> Option<Arc<CanonicalModelRegistry>>;
static CATALOG_RESOLVER: OnceLock<CatalogResolver> = OnceLock::new();

/// Cached bundled canonical model registry
static BUNDLED_REGISTRY: Lazy<Result<Arc<CanonicalModelRegistry>>> = Lazy::new(|| {
    const COMPRESSED: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/canonical_models.json.gz"));
    let mut json = Vec::new();
    std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(COMPRESSED), &mut json)?;
    let models: Vec<CanonicalModel> =
        serde_json::from_slice(&json).context("Failed to parse bundled canonical models JSON")?;

    let mut registry = CanonicalModelRegistry::new();
    for model in models {
        // Extract provider and model from id (format: "provider/model")
        if let Some((provider, model_name)) = model.id.split_once('/') {
            let provider = provider.to_string();
            let model_name = model_name.to_string();
            registry.register(&provider, &model_name, model);
        }
    }

    // Fill gaps offline. Keep provider metadata and curated overrides authoritative.
    registry.add_shared_defaults(include_str!("data/control_hooks.json"))?;

    // The 1.5 catalog still resolves these older session IDs. Keep them
    // addressable without recommending them as current provider inventory.
    let compatibility: Vec<CanonicalModel> =
        serde_json::from_str(include_str!("data/compatibility_models.json"))?;
    for model in compatibility {
        if let Some((provider, name)) = model.id.split_once('/') {
            if registry.get(provider, name).is_none() {
                let (provider, name) = (provider.to_owned(), name.to_owned());
                registry.register_compatibility(&provider, &name, model);
            }
        }
    }
    super::apply_curated_model_contracts(&mut registry);

    Ok(Arc::new(registry))
});

#[derive(Debug, Clone)]
pub struct CanonicalModelRegistry {
    // Key: (provider, model) tuple
    models: HashMap<(String, String), CanonicalModel>,
    // Retired models remain resolvable without returning to model pickers.
    compatibility_models: HashMap<(String, String), CanonicalModel>,
}

impl CanonicalModelRegistry {
    pub fn new() -> Self {
        Self {
            models: HashMap::new(),
            compatibility_models: HashMap::new(),
        }
    }

    fn add_shared_defaults(&mut self, data: &str) -> Result<()> {
        for model in serde_json::from_str::<Vec<CanonicalModel>>(data)? {
            let (provider, name) = model
                .id
                .split_once('/')
                .context("Invalid shared model ID")?;
            self.models
                .entry((provider.to_owned(), name.to_owned()))
                .or_insert(model);
        }
        Ok(())
    }

    pub fn bundled() -> Result<&'static Self> {
        BUNDLED_REGISTRY
            .as_deref()
            .map_err(|e| anyhow::anyhow!("{}", e))
    }

    /// The host owns cache lifetime and selects the snapshot for its runtime paths.
    pub fn set_catalog_resolver(resolver: fn() -> Option<Arc<Self>>) {
        let _ = CATALOG_RESOLVER.set(resolver);
    }

    pub fn current() -> Result<Arc<Self>> {
        if let Some(snapshot) = CATALOG_RESOLVER.get().and_then(|resolve| resolve()) {
            return Ok(super::runtime::supplement(snapshot));
        }
        BUNDLED_REGISTRY
            .as_ref()
            .map(Arc::clone)
            .map(super::runtime::supplement)
            .map_err(|e| anyhow::anyhow!("{e}"))
    }

    pub fn to_file(&self, path: impl AsRef<Path>) -> Result<()> {
        let mut models: Vec<&CanonicalModel> = self.models.values().collect();
        models.sort_by(|a, b| a.id.cmp(&b.id));

        let mut json = serde_json::to_string_pretty(&models)
            .context("Failed to serialize canonical models")?;
        json.push('\n');

        std::fs::write(path.as_ref(), json).context("Failed to write canonical models file")?;

        Ok(())
    }

    pub fn register(&mut self, provider: &str, model: &str, canonical_model: CanonicalModel) {
        self.models
            .insert((provider.to_string(), model.to_string()), canonical_model);
    }

    pub fn get(&self, provider: &str, model: &str) -> Option<&CanonicalModel> {
        let key = (provider.to_string(), model.to_string());
        self.models
            .get(&key)
            .or_else(|| self.compatibility_models.get(&key))
    }

    pub fn get_active(&self, provider: &str, model: &str) -> Option<&CanonicalModel> {
        self.models.get(&(provider.to_string(), model.to_string()))
    }

    pub(super) fn get_mut(&mut self, provider: &str, model: &str) -> Option<&mut CanonicalModel> {
        self.models
            .get_mut(&(provider.to_string(), model.to_string()))
    }

    pub(super) fn provider_models_mut<'a>(
        &'a mut self,
        provider: &'a str,
    ) -> impl Iterator<Item = &'a mut CanonicalModel> + 'a {
        self.models
            .iter_mut()
            .filter(move |((owner, _), _)| owner == provider)
            .map(|(_, model)| model)
    }

    pub(super) fn register_compatibility(
        &mut self,
        provider: &str,
        model: &str,
        canonical_model: CanonicalModel,
    ) {
        let key = (provider.to_string(), model.to_string());
        self.models.remove(&key);
        self.compatibility_models.insert(key, canonical_model);
    }

    pub fn get_all_models_for_provider(&self, provider: &str) -> Vec<CanonicalModel> {
        self.models
            .iter()
            .filter(|((p, _), _)| p == provider)
            .map(|(_, model)| model.clone())
            .collect()
    }

    pub fn all_models(&self) -> Vec<&CanonicalModel> {
        self.models.values().collect()
    }

    pub fn count(&self) -> usize {
        self.models.len()
    }
}

impl Default for CanonicalModelRegistry {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_models_fill_gaps_without_overwriting_native_limits() {
        let mut registry = CanonicalModelRegistry::new();
        let native = r#"[{"id":"test/one","name":"Native","limit":{"context":10}}]"#;
        let shared = r#"[{"id":"test/one","name":"Shared"},{"id":"test/two","name":"Other"}]"#;
        registry.add_shared_defaults(native).unwrap();
        registry.add_shared_defaults(shared).unwrap();
        assert_eq!(
            registry.get_active("test", "one").unwrap().limit.context,
            10
        );
        assert_eq!(registry.get_active("test", "two").unwrap().name, "Other");
    }

    #[test]
    fn serialized_registry_ends_with_newline() {
        let file = tempfile::NamedTempFile::new().unwrap();
        CanonicalModelRegistry::new().to_file(file.path()).unwrap();

        assert_eq!(std::fs::read_to_string(file.path()).unwrap(), "[]\n");
    }
}
