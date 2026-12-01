use anyhow::Result;
use async_trait::async_trait;
use collections::FxHashMap;
use gpui::{App, BackgroundExecutor, Global, SharedString};
use language::LanguageName;
use parking_lot::RwLock;
use task::{
    AdapterSchema, AdapterSchemas, DebugRequest, DebugScenario, SpawnInTerminal, TaskTemplate,
};

use crate::adapters::{DebugAdapter, DebugAdapterName};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

type BuiltinAdapters = BTreeMap<DebugAdapterName, ()>;

/// Given a user build configuration, locator creates a fill-in debug target ([DebugScenario]) on behalf of the user.
#[async_trait]
pub trait DapLocator: Send + Sync {
    fn name(&self) -> SharedString;
    /// Determines whether this locator can generate debug target for given task.
    async fn create_scenario(
        &self,
        build_config: &TaskTemplate,
        resolved_label: &str,
        adapter: &DebugAdapterName,
    ) -> Option<DebugScenario>;

    async fn run(
        &self,
        build_config: SpawnInTerminal,
        executor: BackgroundExecutor,
    ) -> Result<DebugRequest>;
}

#[derive(Default)]
struct DapRegistryState {
    adapters: BTreeMap<DebugAdapterName, Arc<dyn DebugAdapter>>,
    locators: FxHashMap<SharedString, Arc<dyn DapLocator>>,
    builtin_adapters: BuiltinAdapters,
    builtin_locators: HashSet<SharedString>,
}

#[derive(Clone, Default)]
/// Stores available debug adapters.
pub struct DapRegistry(Arc<RwLock<DapRegistryState>>);
impl Global for DapRegistry {}

impl DapRegistry {
    pub fn global(cx: &mut App) -> &mut Self {
        cx.default_global::<Self>()
    }

    /// Register a built-in debug adapter. Built-in entries cannot be overwritten or removed
    /// by extension registrations with the same name.
    pub fn add_builtin_adapter(&self, adapter: Arc<dyn DebugAdapter>) {
        let name = adapter.name();
        let mut state = self.0.write();
        state.builtin_adapters.insert(name.clone(), ());
        state.adapters.insert(name, adapter);
    }

    /// Register an extension-provided debug adapter. Rejects registration if a built-in
    /// adapter with the same name exists.
    pub fn add_adapter(&self, adapter: Arc<dyn DebugAdapter>) {
        let name = adapter.name();
        let mut state = self.0.write();
        if state.builtin_adapters.contains_key(&name) {
            log::warn!(
                "not registering extension-provided debug adapter {name:?}, since a builtin adapter exists with the same name"
            );
            return;
        }
        let _previous_value = state.adapters.insert(name, adapter);
    }

    /// Register a built-in debug locator. Built-in entries cannot be overwritten or removed
    /// by extension registrations with the same name.
    pub fn add_builtin_locator(&self, locator: Arc<dyn DapLocator>) {
        let name = locator.name();
        let mut state = self.0.write();
        state.builtin_locators.insert(name.clone());
        state.locators.insert(name, locator);
    }

    /// Register an extension-provided debug locator. Rejects registration if a built-in
    /// locator with the same name exists.
    pub fn add_locator(&self, locator: Arc<dyn DapLocator>) {
        let name = locator.name();
        let mut state = self.0.write();
        if state.builtin_locators.contains(&name) {
            log::warn!(
                "not registering extension-provided debug locator {name:?}, since a builtin locator exists with the same name"
            );
            return;
        }
        state.locators.insert(name, locator);
    }

    pub fn remove_adapter(&self, name: &str) {
        let mut state = self.0.write();
        if state.builtin_adapters.contains_key(name) {
            log::warn!("not removing builtin debug adapter {name:?}");
            return;
        }
        state.adapters.remove(name);
    }

    pub fn remove_locator(&self, locator: &str) {
        let mut state = self.0.write();
        if state.builtin_locators.contains(locator) {
            log::warn!("not removing builtin debug locator {locator:?}");
            return;
        }
        state.locators.remove(locator);
    }

    pub fn adapter_language(&self, adapter_name: &str) -> Option<LanguageName> {
        self.adapter(adapter_name)
            .and_then(|adapter| adapter.adapter_language_name())
    }

    pub fn adapters_schema(&self) -> task::AdapterSchemas {
        let mut schemas = vec![];

        let adapters = &self.0.read().adapters;

        for (name, adapter) in adapters.into_iter() {
            schemas.push(AdapterSchema {
                adapter: name.clone().into(),
                schema: adapter.dap_schema(),
            });
        }

        AdapterSchemas(schemas)
    }

    pub fn locators(&self) -> FxHashMap<SharedString, Arc<dyn DapLocator>> {
        self.0.read().locators.clone()
    }

    pub fn adapter(&self, name: &str) -> Option<Arc<dyn DebugAdapter>> {
        self.0.read().adapters.get(name).cloned()
    }

    pub fn enumerate_adapters<B: FromIterator<DebugAdapterName>>(&self) -> B {
        self.0.read().adapters.keys().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::FakeAdapter;

    struct TestLocator(&'static str);

    #[async_trait]
    impl DapLocator for TestLocator {
        fn name(&self) -> SharedString {
            self.0.into()
        }

        async fn create_scenario(
            &self,
            _build_config: &TaskTemplate,
            _resolved_label: &str,
            _adapter: &DebugAdapterName,
        ) -> Option<DebugScenario> {
            None
        }

        async fn run(
            &self,
            _build_config: SpawnInTerminal,
            _executor: BackgroundExecutor,
        ) -> Result<DebugRequest> {
            anyhow::bail!("test locator does not run")
        }
    }

    #[test]
    fn builtin_adapter_is_not_replaced_or_removed() {
        let registry = DapRegistry::default();
        let builtin = Arc::new(FakeAdapter::new()) as Arc<dyn DebugAdapter>;
        registry.add_builtin_adapter(builtin.clone());

        let extension = Arc::new(FakeAdapter::new()) as Arc<dyn DebugAdapter>;
        registry.add_adapter(extension);

        let registered = registry
            .adapter(FakeAdapter::ADAPTER_NAME)
            .expect("builtin adapter should be registered");
        assert!(Arc::ptr_eq(&registered, &builtin));

        registry.remove_adapter(FakeAdapter::ADAPTER_NAME);

        let registered = registry
            .adapter(FakeAdapter::ADAPTER_NAME)
            .expect("builtin adapter must not be removed");
        assert!(Arc::ptr_eq(&registered, &builtin));
    }

    #[test]
    fn builtin_locator_is_not_replaced_or_removed() {
        let registry = DapRegistry::default();
        let builtin = Arc::new(TestLocator("dotnet")) as Arc<dyn DapLocator>;
        registry.add_builtin_locator(builtin.clone());

        let extension = Arc::new(TestLocator("dotnet")) as Arc<dyn DapLocator>;
        registry.add_locator(extension);

        let registered = registry
            .locators()
            .get("dotnet")
            .cloned()
            .expect("builtin locator should be registered");
        assert!(Arc::ptr_eq(&registered, &builtin));

        registry.remove_locator("dotnet");

        let registered = registry
            .locators()
            .get("dotnet")
            .cloned()
            .expect("builtin locator must not be removed");
        assert!(Arc::ptr_eq(&registered, &builtin));
    }
}
