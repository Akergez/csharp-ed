//! GPUI entity that owns the solution of one worktree.
//!
//! It coordinates three things: the .NET backend (tree and restore), the Roslyn
//! language server (which is sent `solution/open`), and the dock panel that
//! renders snapshots. The entity never blocks the foreground executor; all
//! backend work goes through `cx.spawn`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use gpui::{App, AsyncApp, Context, Entity, EventEmitter, Subscription, Task, WeakEntity};
use lsp::{LanguageServer, LanguageServerId};
use project::{
    CreateOptions, Project, RemoveOptions, RenameOptions, UpdatedEntriesSet, WorktreeId,
    lsp_store::roslyn_ext, trusted_worktrees::TrustedWorktrees,
};
use std::collections::HashSet;

use crate::coordinator::{RoslynAction, RoslynCoordinator, SolutionState};
use crate::model::{NodeId, SolutionSnapshot};
use crate::operations::{Operation, OperationPlan, fingerprint_files, is_within};
use crate::session::{LoadOutcome, SolutionBackend};

/// The narrow surface of Roslyn the store needs. Implementations talk to the
/// real `LspStore`; tests can record calls without a language server.
pub trait RoslynClient: Send + Sync + 'static {
    fn is_available(&self, cx: &App) -> bool;

    fn open_solution(&self, solution_path: &Path, cx: &AsyncApp) -> Task<Result<()>>;

    fn restore(&self, project_paths: Vec<PathBuf>, cx: &AsyncApp) -> Task<Result<()>>;
}

/// Roslyn client backed by the worktree's running language server.
pub struct LspRoslynClient {
    project: Entity<Project>,
    worktree_id: WorktreeId,
}

impl LspRoslynClient {
    pub fn new(project: Entity<Project>, worktree_id: WorktreeId) -> Self {
        Self {
            project,
            worktree_id,
        }
    }

    fn server(&self, cx: &App) -> Option<Arc<LanguageServer>> {
        self.project
            .read(cx)
            .lsp_store()
            .read(cx)
            .roslyn_server_for_worktree(self.worktree_id)
    }
}

impl RoslynClient for LspRoslynClient {
    fn is_available(&self, cx: &App) -> bool {
        self.server(cx).is_some()
    }

    fn open_solution(&self, solution_path: &Path, cx: &AsyncApp) -> Task<Result<()>> {
        let Some(server) = cx.update(|cx| self.server(cx)) else {
            return Task::ready(Err(anyhow::anyhow!(
                "Roslyn is not running for this worktree"
            )));
        };
        roslyn_ext::open_solution(server, solution_path, cx)
    }

    fn restore(&self, project_paths: Vec<PathBuf>, cx: &AsyncApp) -> Task<Result<()>> {
        let Some(server) = cx.update(|cx| self.server(cx)) else {
            return Task::ready(Err(anyhow::anyhow!(
                "Roslyn is not running for this worktree"
            )));
        };
        roslyn_ext::restore(server, &project_paths, cx)
    }
}

/// Per-solution choices that must survive reopening the workspace.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SolutionSelection {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub startup_project: Option<NodeId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configuration: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_framework: Option<String>,
}

impl SolutionSelection {
    /// Drops values that are no longer present in `snapshot`, without silently
    /// substituting a different project or configuration.
    fn reconcile(&mut self, snapshot: &SolutionSnapshot) {
        if let Some(project) = &self.startup_project {
            if snapshot.project(project).is_none() {
                self.startup_project = None;
            }
        }
        if let Some(configuration) = &self.configuration {
            if !snapshot
                .configurations
                .iter()
                .any(|value| value == configuration)
            {
                self.configuration = None;
            }
        }
        if let Some(platform) = &self.platform {
            if !snapshot.platforms.iter().any(|value| value == platform) {
                self.platform = None;
            }
        }
        if let Some(target_framework) = &self.target_framework {
            let known = snapshot
                .all_projects()
                .flat_map(|project| project.descendants())
                .any(|node| node.target_framework.as_deref() == Some(target_framework.as_str()));
            if !known {
                self.target_framework = None;
            }
        }
    }
}

#[derive(Debug)]
pub enum SolutionStoreEvent {
    StateChanged,
    SolutionLoaded,
    RoslynUnavailable,
    OperationFailed(String),
    OperationApplied(Vec<String>),
}

#[derive(Debug, Clone)]
struct TrashedNode {
    path: PathBuf,
    project_path: String,
    logical_path: Option<String>,
    worktree_id: Option<WorktreeId>,
    trash_id: project::TrashId,
}

pub struct SolutionStore {
    project: Option<Entity<Project>>,
    worktree_id: Option<WorktreeId>,
    backend: Arc<dyn SolutionBackend>,
    roslyn_ids: HashSet<LanguageServerId>,
    roslyn: Arc<dyn RoslynClient>,
    coordinator: RoslynCoordinator,
    snapshot: Option<Arc<SolutionSnapshot>>,
    changed_projects: Vec<NodeId>,
    selection: SolutionSelection,
    file_operation_in_flight: bool,
    last_error: Option<String>,
    load_task: Option<Task<()>>,
    roslyn_task: Option<Task<()>>,
    file_operation_task: Option<Task<()>>,
    roslyn_start_task: Option<Task<()>>,
    roslyn_buffer_handle: Option<project::lsp_store::OpenLspBufferHandle>,
    operation_task: Option<Task<()>>,
    last_operation_details: Option<serde_json::Value>,
    last_trashed: Option<TrashedNode>,
    reload_after_operation: bool,
    restore_after_operation: bool,
    pending_reload: Option<Task<()>>,
    debounce: Duration,
    subscriptions: Vec<Subscription>,
}

const DEFAULT_DEBOUNCE: Duration = Duration::from_millis(200);

impl EventEmitter<SolutionStoreEvent> for SolutionStore {}

impl SolutionStore {
    /// Creates a store attached to a real worktree and its Roslyn server.
    pub fn new(
        project: Entity<Project>,
        worktree_id: WorktreeId,
        backend: Arc<dyn SolutionBackend>,
        cx: &mut Context<Self>,
    ) -> Self {
        let roslyn = Arc::new(LspRoslynClient::new(project.clone(), worktree_id));
        Self::with_roslyn(project, worktree_id, backend, roslyn, cx)
    }

    /// Creates a store attached to a worktree with an explicit Roslyn client.
    /// Tests use this to observe the restart path without a language server.
    fn with_roslyn(
        project: Entity<Project>,
        worktree_id: WorktreeId,
        backend: Arc<dyn SolutionBackend>,
        roslyn: Arc<dyn RoslynClient>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut store = Self {
            project: Some(project.clone()),
            worktree_id: Some(worktree_id),
            backend,
            roslyn_ids: HashSet::new(),
            roslyn,
            coordinator: RoslynCoordinator::new(),
            snapshot: None,
            changed_projects: Vec::new(),
            selection: SolutionSelection::default(),
            file_operation_in_flight: false,
            last_error: None,
            load_task: None,
            roslyn_task: None,
            file_operation_task: None,
            roslyn_start_task: None,
            roslyn_buffer_handle: None,
            operation_task: None,
            last_operation_details: None,
            last_trashed: None,
            reload_after_operation: false,
            restore_after_operation: false,
            pending_reload: None,
            debounce: DEFAULT_DEBOUNCE,
            subscriptions: Vec::new(),
        };

        if store.roslyn.is_available(cx) {
            store.coordinator.on_roslyn_started();
        }

        let lsp_store = project.read(cx).lsp_store();
        store
            .subscriptions
            .push(cx.subscribe(&project, |this, _, event, cx| {
                this.on_project_event(event, cx)
            }));
        store
            .subscriptions
            .push(cx.subscribe(&lsp_store, |this, _, event, cx| {
                this.on_lsp_store_event(event, cx)
            }));

        store
    }

    /// Creates a store without a project. Used by tests and headless callers.
    pub fn new_detached(
        backend: Arc<dyn SolutionBackend>,
        roslyn: Arc<dyn RoslynClient>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut store = Self {
            project: None,
            worktree_id: None,
            backend,
            roslyn_ids: HashSet::new(),
            roslyn,
            coordinator: RoslynCoordinator::new(),
            snapshot: None,
            changed_projects: Vec::new(),
            selection: SolutionSelection::default(),
            file_operation_in_flight: false,
            last_error: None,
            load_task: None,
            roslyn_task: None,
            file_operation_task: None,
            roslyn_start_task: None,
            roslyn_buffer_handle: None,
            operation_task: None,
            last_operation_details: None,
            last_trashed: None,
            reload_after_operation: false,
            restore_after_operation: false,
            pending_reload: None,
            debounce: DEFAULT_DEBOUNCE,
            subscriptions: Vec::new(),
        };
        if store.roslyn.is_available(cx) {
            store.coordinator.on_roslyn_started();
        }
        store
    }

    pub fn state(&self) -> &SolutionState {
        self.coordinator.state()
    }

    pub fn snapshot(&self) -> Option<&Arc<SolutionSnapshot>> {
        self.snapshot.as_ref()
    }

    /// Projects whose project file changed in the most recent reload. An empty
    /// list means the reload found nothing new.
    pub fn changed_projects(&self) -> &[NodeId] {
        &self.changed_projects
    }

    pub fn selected_solution(&self) -> Option<&Path> {
        self.coordinator.selected_solution()
    }

    pub fn file_operation_in_flight(&self) -> bool {
        self.file_operation_in_flight
    }

    pub fn selection(&self) -> &SolutionSelection {
        &self.selection
    }

    pub fn restore_selection(&mut self, mut selection: SolutionSelection) {
        if let Some(snapshot) = &self.snapshot {
            selection.reconcile(snapshot);
        }
        self.selection = selection;
    }

    /// Selects the startup project, rejecting ids that are not projects of the
    /// current snapshot.
    pub fn set_startup_project(&mut self, project: Option<NodeId>) -> bool {
        if let Some(project) = &project {
            let Some(snapshot) = &self.snapshot else {
                return false;
            };
            if snapshot.project(project).is_none() {
                return false;
            }
        }
        self.selection.startup_project = project;
        true
    }

    pub fn set_configuration(
        &mut self,
        configuration: Option<String>,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(configuration) = &configuration {
            let Some(snapshot) = &self.snapshot else {
                return false;
            };
            if !snapshot
                .configurations
                .iter()
                .any(|value| value == configuration)
            {
                return false;
            }
        }
        let changed = self.selection.configuration != configuration;
        self.selection.configuration = configuration;
        if changed {
            // Launch targets (TargetPath, OutputPath) depend on the active
            // configuration, so the model has to be recomputed instead of
            // reusing paths produced for the previous configuration.
            self.reload(cx);
        }
        changed
    }

    pub fn set_platform(&mut self, platform: Option<String>, cx: &mut Context<Self>) -> bool {
        if let Some(platform) = &platform {
            let Some(snapshot) = &self.snapshot else {
                return false;
            };
            if !snapshot.platforms.iter().any(|value| value == platform) {
                return false;
            }
        }
        let changed = self.selection.platform != platform;
        self.selection.platform = platform;
        if changed {
            self.reload(cx);
        }
        changed
    }

    pub fn set_target_framework(&mut self, target_framework: Option<String>) -> bool {
        if let Some(target_framework) = &target_framework {
            let Some(snapshot) = &self.snapshot else {
                return false;
            };
            let known = snapshot
                .all_projects()
                .flat_map(|project| project.descendants())
                .any(|node| node.target_framework.as_deref() == Some(target_framework.as_str()));
            if !known {
                return false;
            }
        }
        self.selection.target_framework = target_framework;
        true
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    pub fn roslyn_available(&self, cx: &App) -> bool {
        self.roslyn.is_available(cx)
    }

    /// Selects the solution to load. Deselects the previous model immediately
    /// so a stale tree is never shown for a different solution.
    pub fn select_solution(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.coordinator.select_solution(path);
        self.snapshot = None;
        self.last_error = None;
        self.load(cx);
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.coordinator.clear_solution();
        self.snapshot = None;
        self.last_error = None;
        cx.emit(SolutionStoreEvent::StateChanged);
        cx.notify();
    }

    /// Loads the currently selected solution through the backend.
    pub fn load(&mut self, cx: &mut Context<Self>) {
        if self.file_operation_in_flight {
            self.reload_after_operation = true;
            return;
        }
        let Some(path) = self.coordinator.selected_solution().map(Path::to_path_buf) else {
            self.coordinator.no_solution();
            cx.emit(SolutionStoreEvent::StateChanged);
            return;
        };

        match self.environment_block(cx) {
            Some(SolutionState::Remote) => {
                self.coordinator.remote();
                cx.emit(SolutionStoreEvent::StateChanged);
                cx.notify();
                return;
            }
            Some(SolutionState::Untrusted) => {
                self.coordinator.untrusted();
                cx.emit(SolutionStoreEvent::StateChanged);
                cx.notify();
                return;
            }
            _ => {}
        }

        self.coordinator.begin_load();

        cx.emit(SolutionStoreEvent::StateChanged);
        cx.notify();

        let backend = self.backend.clone();
        let configuration = self.selection.configuration.clone();
        let platform = self.selection.platform.clone();
        self.load_task = Some(cx.spawn(async move |this, cx| {
            let outcome = backend
                .load_with_build(&path, configuration, platform)
                .await;
            Self::finish_load(this, outcome, cx);
        }));
    }

    /// The backend must not run MSBuild or `dotnet` for remote or untrusted
    /// worktrees, so the other states are reported instead of loading.
    fn environment_block(&mut self, cx: &mut Context<Self>) -> Option<SolutionState> {
        let project = self.project.clone()?;
        let worktree_id = self.worktree_id?;

        let is_local = project.read(cx).is_local();
        let trusted = TrustedWorktrees::try_get_global(cx).map(|trusted| {
            let worktree_store = project.read(cx).worktree_store();
            trusted.update(cx, |trusted, cx| {
                trusted.can_trust(&worktree_store, worktree_id, cx)
            })
        });

        crate::coordinator::environment_state(is_local, trusted.unwrap_or(true))
    }

    /// Reloads the current solution without changing the selection.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        if self.file_operation_in_flight {
            self.reload_after_operation = true;
            return;
        }
        if self.coordinator.selected_solution().is_none() {
            return;
        }
        self.coordinator.begin_load();
        cx.emit(SolutionStoreEvent::StateChanged);
        cx.notify();

        let backend = self.backend.clone();
        let configuration = self.selection.configuration.clone();
        let platform = self.selection.platform.clone();
        self.load_task = Some(cx.spawn(async move |this, cx| {
            let outcome = backend.reload_with_build(configuration, platform).await;
            Self::finish_load(this, outcome, cx);
        }));
    }

    fn finish_load(
        this: WeakEntity<Self>,
        outcome: std::result::Result<LoadOutcome, crate::session::SessionError>,
        cx: &mut AsyncApp,
    ) {
        let _ = this.update(cx, |this, cx| {
            match outcome {
                Ok(LoadOutcome::Applied(snapshot)) => {
                    let previous = this.snapshot.take();
                    this.changed_projects = match &previous {
                        Some(previous) if previous.solution_path == snapshot.solution_path => {
                            snapshot.changed_project_ids(previous)
                        }
                        _ => snapshot
                            .projects
                            .iter()
                            .map(|project| project.id.clone())
                            .collect(),
                    };
                    let unchanged = previous.is_some() && this.changed_projects.is_empty();
                    this.selection.reconcile(&snapshot);
                    this.snapshot = Some(snapshot);
                    this.last_error = None;
                    if let Some(action) = this.coordinator.on_snapshot_loaded() {
                        this.dispatch_roslyn_action(action, cx);
                    }
                    if matches!(this.coordinator.state(), SolutionState::RoslynUnavailable) {
                        // A solution loaded before any C# file existed cannot start
                        // Roslyn. Retry on every later load so the first document
                        // created or added to the worktree is picked up without
                        // reopening the panel.
                        this.start_roslyn(cx);
                    }
                    // A reload that found no changed project file is still a
                    // successful load, but the tree did not change.
                    if unchanged {
                        cx.emit(SolutionStoreEvent::StateChanged);
                    } else {
                        cx.emit(SolutionStoreEvent::SolutionLoaded);
                    }
                }
                Ok(LoadOutcome::Superseded) => {}
                Err(error) => {
                    this.last_error = Some(error.to_string());
                    this.coordinator.load_failed(error.to_string());
                    cx.emit(SolutionStoreEvent::OperationFailed(error.to_string()));
                }
            }
            if this.restore_after_operation && !this.file_operation_in_flight {
                this.restore_after_operation = false;
                let action = this.coordinator.on_restore_requested();
                this.dispatch_roslyn_action(action, cx);
            }
            cx.emit(SolutionStoreEvent::StateChanged);
            cx.notify();
        });
    }

    /// Called by the LSP subscription when Roslyn starts for the worktree.
    /// Starts the C# language server without requiring the user to open a
    /// `.cs` file first. Zed starts language servers per open buffer, so the
    /// solution panel opens the first C# document in the background and keeps
    /// the resulting LSP registration alive for as long as the store exists.
    pub fn start_roslyn(&mut self, cx: &mut Context<Self>) {
        if self.roslyn.is_available(cx) {
            return;
        }
        if self
            .roslyn_start_task
            .as_ref()
            .is_some_and(|task| !task.is_ready())
        {
            return;
        }
        let (Some(project), Some(worktree_id)) = (self.project.clone(), self.worktree_id) else {
            return;
        };
        let worktree = project
            .read(cx)
            .worktree_store()
            .read(cx)
            .worktree_for_id(worktree_id, cx);
        let Some(worktree) = worktree else {
            return;
        };
        let path = worktree
            .read(cx)
            .files(false, 0)
            .find(|entry| {
                entry.kind.is_file()
                    && entry
                        .path
                        .extension()
                        .is_some_and(|extension| extension.eq_ignore_ascii_case("cs"))
            })
            .map(|entry| entry.path.clone());
        let Some(path) = path else {
            return;
        };

        let project_path = project::ProjectPath { worktree_id, path };
        let opened = project.update(cx, |project, cx| project.open_buffer(project_path, cx));
        self.roslyn_start_task = Some(cx.spawn(async move |this, cx| {
            let buffer = match opened.await {
                Ok(buffer) => buffer,
                Err(error) => {
                    log::warn!("failed to open a C# document for Roslyn: {error:#}");
                    return;
                }
            };
            let handle = project.update(cx, |project, cx| {
                project.register_buffer_with_language_servers(&buffer, cx)
            });
            let _ = this.update(cx, |this, cx| {
                this.roslyn_buffer_handle = Some(handle);
                cx.notify();
            });
        }));
    }

    pub fn notify_roslyn_available(&mut self, cx: &mut Context<Self>) {
        let Some(action) = self.coordinator.on_roslyn_started() else {
            return;
        };
        self.dispatch_roslyn_action(action, cx);
    }

    /// Called when the Roslyn server for this worktree stops.
    pub fn notify_roslyn_stopped(&mut self, cx: &mut Context<Self>) {
        self.coordinator.on_roslyn_stopped();
        cx.emit(SolutionStoreEvent::StateChanged);
        cx.notify();
    }

    /// Overrides the debounce window; used by tests.
    pub fn set_debounce(&mut self, debounce: Duration) {
        self.debounce = debounce;
    }

    /// Handles a batch of worktree changes, reloading the model when a
    /// solution or project file changed.
    pub fn notify_updated_entries(&mut self, entries: &UpdatedEntriesSet, cx: &mut Context<Self>) {
        let relevant = entries.iter().any(|(path, _, _)| {
            let path = path.as_std_path().to_string_lossy().to_ascii_lowercase();
            path.ends_with(".sln")
                || path.ends_with(".slnx")
                || path.ends_with(".csproj")
                || path.ends_with(".props")
                || path.ends_with(".targets")
        });
        if !relevant {
            return;
        }
        self.schedule_reload(cx);
    }

    fn schedule_reload(&mut self, cx: &mut Context<Self>) {
        let debounce = self.debounce;
        // Replacing the task drops the previous timer, so a burst of file
        // events results in one reload instead of one per event.
        self.pending_reload = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(debounce).await;
            let _ = this.update(cx, |this, cx| {
                this.pending_reload = None;
                this.reload(cx);
            });
        }));
    }

    /// Called when Roslyn needs dependencies restored.
    pub fn notify_restore_requested(&mut self, cx: &mut Context<Self>) {
        let action = self.coordinator.on_restore_requested();
        self.dispatch_roslyn_action(action, cx);
    }

    fn dispatch_roslyn_action(&mut self, action: RoslynAction, cx: &mut Context<Self>) {
        if self.file_operation_in_flight && matches!(action, RoslynAction::RestoreSolution) {
            self.restore_after_operation = true;
            return;
        }
        match action {
            RoslynAction::OpenSolution(path) => {
                let roslyn = self.roslyn.clone();
                self.roslyn_task = Some(cx.spawn(async move |this, cx| {
                    if let Err(error) = roslyn.open_solution(&path, cx).await {
                        let _ = this.update(cx, |this, cx| {
                            let message = format!("Roslyn rejected {}: {error:#}", path.display());
                            this.last_error = Some(message.clone());
                            cx.emit(SolutionStoreEvent::OperationFailed(message));
                            cx.notify();
                        });
                    }
                }));
            }
            RoslynAction::RestoreSolution => {
                let backend = self.backend.clone();
                let roslyn = self.roslyn.clone();
                let project_paths = self
                    .snapshot
                    .as_ref()
                    .map(|snapshot| {
                        snapshot
                            .all_projects()
                            .filter_map(|project| project.physical_path.clone())
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                self.roslyn_task = Some(cx.spawn(async move |this, cx| {
                    if let Err(error) = roslyn.restore(project_paths, cx).await {
                        let _ = this.update(cx, |this, cx| {
                            let message = format!("Roslyn restore failed: {error:#}");
                            this.last_error = Some(message.clone());
                            this.coordinator.restore_finished();
                            cx.emit(SolutionStoreEvent::OperationFailed(message));
                            cx.notify();
                        });
                        return;
                    }

                    match backend.restore(None).await {
                        Ok(outcome) if outcome.success => {
                            let _ = this.update(cx, |this, cx| {
                                this.coordinator.restore_finished();
                                this.reload(cx);
                            });
                        }
                        Ok(outcome) => {
                            let _ = this.update(cx, |this, cx| {
                                let message = if outcome.timed_out {
                                    "dotnet restore timed out".to_string()
                                } else {
                                    format!(
                                        "dotnet restore failed with exit code {}",
                                        outcome
                                            .exit_code
                                            .map(|code| code.to_string())
                                            .unwrap_or_else(|| "unknown".to_string())
                                    )
                                };
                                this.last_error = Some(message.clone());
                                this.coordinator.restore_finished();
                                cx.emit(SolutionStoreEvent::OperationFailed(message));
                                cx.notify();
                            });
                        }
                        Err(error) => {
                            let _ = this.update(cx, |this, cx| {
                                let message = format!("dotnet restore failed: {error}");
                                this.last_error = Some(message.clone());
                                this.coordinator.restore_finished();
                                cx.emit(SolutionStoreEvent::OperationFailed(message));
                                cx.notify();
                            });
                        }
                    }
                }));
            }
        }
    }

    pub fn project(&self) -> Option<&Entity<Project>> {
        self.project.as_ref()
    }

    fn on_project_event(&mut self, event: &project::Event, cx: &mut Context<Self>) {
        match event {
            project::Event::WorktreeRemoved(worktree_id) => {
                if Some(*worktree_id) == self.worktree_id {
                    self.clear(cx);
                }
            }
            project::Event::WorktreeUpdatedEntries(worktree_id, entries) => {
                if Some(*worktree_id) == self.worktree_id {
                    self.notify_updated_entries(entries, cx);
                }
            }
            _ => {}
        }
    }

    fn on_lsp_store_event(&mut self, event: &project::LspStoreEvent, cx: &mut Context<Self>) {
        match event {
            project::LspStoreEvent::LanguageServerAdded(server_id, name, Some(worktree_id)) => {
                if roslyn_ext::is_roslyn_name(name) && Some(*worktree_id) == self.worktree_id {
                    self.roslyn_ids.insert(*server_id);
                    self.notify_roslyn_available(cx);
                }
            }
            project::LspStoreEvent::LanguageServerRemoved(server_id) => {
                if self.roslyn_ids.remove(server_id) {
                    self.notify_roslyn_stopped(cx);
                }
            }
            project::LspStoreEvent::RoslynProjectNeedsRestore { .. } => {
                self.notify_restore_requested(cx);
            }
            project::LspStoreEvent::RoslynProjectInitialized { .. } => {
                cx.emit(SolutionStoreEvent::StateChanged);
                cx.notify();
            }
            _ => {}
        }
    }

    /// Runs both validation passes before the physical write, then coordinates
    /// the include edit and physical compensation as one writer operation.
    pub fn apply_file_operation(&mut self, operation: Operation, cx: &mut Context<Self>) -> bool {
        let Some(include) = Self::include_operation(&operation) else {
            return self.apply_operation(operation, cx);
        };
        let request = PhysicalRequest::Operation(operation.clone());
        self.start_coordinated_file_operation(operation, include, request, cx)
    }

    fn include_operation(operation: &Operation) -> Option<Option<Operation>> {
        match operation {
            Operation::CreateFile {
                parent,
                path,
                project_path,
                ..
            } => Some(Some(Operation::AddInclude {
                parent: parent.clone(),
                path: path.clone(),
                project_path: project_path.clone(),
                logical_path: None,
            })),
            Operation::CreateFolder { .. } => Some(None),
            Operation::RenameNode {
                target,
                from,
                to,
                project_path,
            } => Some(Some(Operation::RenameInclude {
                target: target.clone(),
                from: from.clone(),
                to: to.clone(),
                project_path: project_path.clone(),
                is_directory: from.is_dir(),
            })),
            Operation::DeleteNode {
                target,
                path,
                project_path,
            } => Some(Some(Operation::RemoveInclude {
                target: target.clone(),
                path: path.clone(),
                project_path: project_path.clone(),
            })),
            Operation::MoveNode {
                target,
                destination,
                from,
                to,
                source_project,
                target_project,
                logical_path,
            } => Some(Some(Operation::MoveInclude {
                target: target.clone(),
                destination: destination.clone(),
                from: from.clone(),
                to: to.clone(),
                source_project: source_project.clone(),
                target_project: target_project.clone(),
                logical_path: logical_path.clone(),
            })),
            _ => None,
        }
    }

    fn validated_plan(&self, operation: Operation) -> Result<OperationPlan, String> {
        let snapshot = self
            .snapshot
            .as_ref()
            .ok_or_else(|| "no solution is loaded".to_string())?;
        let mut fingerprints = Vec::new();
        for project_path in operation.project_paths() {
            let path = PathBuf::from(project_path);
            if !is_within(&snapshot.root_directory, &path) {
                return Err(format!("{} is outside the solution", path.display()));
            }
            let expected = snapshot
                .all_projects()
                .find(|project| project.physical_path.as_ref() == Some(&path))
                .and_then(|project| project.fingerprint.clone())
                .unwrap_or_else(|| fingerprint_files([path.as_path()]));
            fingerprints.push((path, expected));
        }
        let plan = OperationPlan {
            generation: snapshot.generation(),
            fingerprints,
            operation,
        };
        snapshot
            .preflight(&snapshot.root_directory, &plan)
            .map_err(|error| format!("operation rejected: {error}"))?;
        Ok(plan)
    }

    fn start_coordinated_file_operation(
        &mut self,
        operation: Operation,
        include: Option<Operation>,
        request: PhysicalRequest,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.file_operation_in_flight {
            self.fail_file_operation(
                "another file operation is still running; wait for it to finish".to_string(),
                cx,
            );
            return false;
        }
        match self.validated_plan(operation) {
            Ok(_) => {}
            Err(error) => {
                self.fail_file_operation(error, cx);
                return false;
            }
        };
        let include_plan = match include
            .map(|include| self.validated_plan(include))
            .transpose()
        {
            Ok(plan) => plan,
            Err(error) => {
                self.fail_file_operation(error, cx);
                return false;
            }
        };
        let Some(project) = self.project.clone() else {
            self.fail_file_operation("no local project is available".to_string(), cx);
            return false;
        };

        self.file_operation_in_flight = true;
        self.last_error = None;
        self.reload_after_operation = false;
        let restoring = matches!(request, PhysicalRequest::Restore(_));
        let backend = self.backend.clone();
        self.operation_task = Some(cx.spawn(async move |this, cx| {
            let physical = perform_physical_request(&project, &request, cx).await;
            let change = match physical {
                Ok(change) => change,
                Err(error) => {
                    this.update(cx, |this, cx| {
                        this.operation_task = None;
                        this.file_operation_in_flight = false;
                        this.fail_file_operation(format!("file operation failed: {error:#}"), cx);
                        this.reload_after_mutation(cx);
                    })
                    .ok();
                    return;
                }
            };

            let physical_step = change.description();
            let outcome = match &include_plan {
                Some(plan) => backend.apply_operation(plan.to_json()).await,
                None => Ok(crate::session::OperationOutcome {
                    applied: true,
                    reload_required: true,
                    details: serde_json::json!({}),
                    steps: Vec::new(),
                }),
            };
            let mut recovered_trash = None;
            let failure = match outcome {
                Ok(outcome) => {
                    let steps = outcome.steps;
                    let details = outcome.details;
                    this.update(cx, |this, cx| {
                        this.operation_task = None;
                        this.file_operation_in_flight = false;
                        this.reload_after_operation = false;
                        this.last_operation_details = Some(details);
                        if restoring {
                            this.last_trashed = None;
                        } else if let PhysicalChange::Trashed(trashed) = &change {
                            this.last_trashed = Some(trashed.clone());
                        }
                        let mut messages = vec![physical_step.clone()];
                        messages.extend(steps);
                        cx.emit(SolutionStoreEvent::OperationApplied(messages));
                        this.reload_after_mutation(cx);
                    })
                    .ok();
                    return;
                }
                Err(error) => error.to_string(),
            };

            let compensation = match compensate_physical_change(&project, &change, cx).await {
                Ok(trash) => {
                    recovered_trash = trash;
                    "physical change was rolled back".to_string()
                }
                Err(error) => format!("physical rollback failed: {error:#}"),
            };
            this.update(cx, |this, cx| {
                this.operation_task = None;
                this.file_operation_in_flight = false;
                this.reload_after_operation = false;
                if restoring {
                    this.last_trashed = recovered_trash;
                }
                let messages = vec![
                    physical_step,
                    format!("project update failed: {failure}"),
                    compensation.clone(),
                ];
                this.last_operation_details = Some(serde_json::json!({
                    "success": false,
                    "steps": messages,
                }));
                cx.emit(SolutionStoreEvent::OperationApplied(messages));
                this.fail_file_operation(
                    format!("solution operation failed: {failure}; {compensation}"),
                    cx,
                );
                this.reload_after_mutation(cx);
            })
            .ok();
        }));
        cx.notify();
        true
    }

    pub fn can_restore_trashed(&self) -> bool {
        self.last_trashed.is_some()
    }

    pub fn restore_last_trashed(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(trashed) = self.last_trashed.clone() else {
            self.fail_file_operation(
                "there is no recently deleted item to restore".to_string(),
                cx,
            );
            return false;
        };
        let Some(snapshot) = self.snapshot.clone() else {
            self.fail_file_operation("no solution is loaded".to_string(), cx);
            return false;
        };
        let project_path = PathBuf::from(&trashed.project_path);
        let Some(project_node) = snapshot
            .all_projects()
            .find(|project| project.physical_path.as_ref() == Some(&project_path))
        else {
            self.fail_file_operation(
                "the deleted item's project is no longer loaded".to_string(),
                cx,
            );
            return false;
        };
        let include = Operation::AddInclude {
            parent: project_node.id.clone(),
            path: trashed.path.clone(),
            project_path: trashed.project_path.clone(),
            logical_path: trashed.logical_path.clone(),
        };
        self.start_coordinated_file_operation(
            include.clone(),
            Some(include),
            PhysicalRequest::Restore(trashed),
            cx,
        )
    }

    /// Creates a file or directory through the worktree when the path belongs to
    /// one, so watchers, open buffers and LSP renames see the change. Paths
    /// outside the worktree go through `Fs`.
    pub fn create_file(&mut self, path: PathBuf, is_directory: bool, cx: &mut Context<Self>) {
        if !self.begin_file_operation(cx) {
            return;
        }
        let Some(project) = self.project.clone() else {
            self.file_operation_in_flight = false;
            return;
        };
        let exists = project
            .read(cx)
            .find_project_path(&path, cx)
            .is_some_and(|project_path| {
                project.read(cx).entry_for_path(&project_path, cx).is_some()
            });
        if exists {
            self.file_operation_in_flight = false;
            self.fail_file_operation(
                format!(
                    "{} already exists; refusing to overwrite it",
                    path.display()
                ),
                cx,
            );
            return;
        }
        let project_path = project.read(cx).project_path_for_absolute_path(&path, cx);

        let task = match project_path {
            Some(project_path) => {
                let task = project.update(cx, |project, cx| {
                    project.create_entry(project_path, is_directory, cx)
                });
                cx.spawn(async move |_, _| task.await.map(|_| ()))
            }
            None => {
                let fs = project.read(cx).fs().clone();
                cx.background_executor().spawn(async move {
                    if is_directory {
                        fs.create_dir(&path).await
                    } else {
                        fs.create_file(&path, CreateOptions::default()).await
                    }
                })
            }
        };

        self.track_file_change(task, cx);
    }

    pub fn rename_file(&mut self, from: PathBuf, to: PathBuf, cx: &mut Context<Self>) {
        if !self.begin_file_operation(cx) {
            return;
        }
        let Some(project) = self.project.clone() else {
            self.file_operation_in_flight = false;
            return;
        };

        let from_project_path = project.read(cx).project_path_for_absolute_path(&from, cx);
        let to_project_path = project.read(cx).project_path_for_absolute_path(&to, cx);

        let task = match (from_project_path, to_project_path) {
            (Some(from_project_path), Some(to_project_path)) => {
                let entry_id = project
                    .read(cx)
                    .entry_for_path(&from_project_path, cx)
                    .map(|entry| entry.id);
                let Some(entry_id) = entry_id else {
                    self.fail_file_operation(
                        format!("{} is not a tracked project entry", from.display()),
                        cx,
                    );
                    return;
                };
                let task = project.update(cx, |project, cx| {
                    project.rename_entry(entry_id, to_project_path, cx)
                });
                cx.spawn(async move |_, _| task.await.map(|_| ()))
            }
            _ => {
                let fs = project.read(cx).fs().clone();
                cx.background_executor().spawn(async move {
                    fs.rename(
                        &from,
                        &to,
                        RenameOptions {
                            overwrite: false,
                            create_parents: true,
                            ..Default::default()
                        },
                    )
                    .await
                })
            }
        };

        self.track_file_change(task, cx);
    }

    pub fn delete_file(&mut self, path: PathBuf, _is_directory: bool, cx: &mut Context<Self>) {
        if !self.begin_file_operation(cx) {
            return;
        }
        let Some(project) = self.project.clone() else {
            self.file_operation_in_flight = false;
            return;
        };

        let project_path = project.read(cx).project_path_for_absolute_path(&path, cx);

        let task = match project_path {
            Some(project_path) => {
                let entry_id = project
                    .read(cx)
                    .entry_for_path(&project_path, cx)
                    .map(|entry| entry.id);
                let Some(entry_id) = entry_id else {
                    self.fail_file_operation(
                        format!("{} is not a tracked project entry", path.display()),
                        cx,
                    );
                    return;
                };
                match project.update(cx, |project, cx| project.trash_entry(entry_id, cx)) {
                    Some(task) => cx.spawn(async move |_, _| task.await.map(|_| ())),
                    None => {
                        self.fail_file_operation(
                            format!("{} is not a project entry", path.display()),
                            cx,
                        );
                        return;
                    }
                }
            }
            None => {
                let fs = project.read(cx).fs().clone();
                cx.background_executor().spawn(async move {
                    fs.trash(
                        &path,
                        RemoveOptions {
                            recursive: true,
                            ignore_if_not_exists: false,
                        },
                    )
                    .await
                    .map(|_| ())
                })
            }
        };

        self.track_file_change(task, cx);
    }

    fn begin_file_operation(&mut self, cx: &mut Context<Self>) -> bool {
        if self.file_operation_in_flight {
            self.fail_file_operation(
                "another file operation is still running; wait for it to finish".to_string(),
                cx,
            );
            return false;
        }
        self.file_operation_in_flight = true;
        true
    }

    fn track_file_change(&mut self, task: Task<anyhow::Result<()>>, cx: &mut Context<Self>) {
        self.file_operation_task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.file_operation_in_flight = false;
                match result {
                    Ok(()) => this.reload_after_mutation(cx),
                    Err(error) => {
                        this.fail_file_operation(format!("file operation failed: {error:#}"), cx)
                    }
                }
            });
        }));
    }

    pub fn restore_with_sources(
        &mut self,
        path: Option<PathBuf>,
        sources: Vec<String>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.file_operation_in_flight {
            self.fail_file_operation(
                "another solution operation is still running; wait for it to finish".to_string(),
                cx,
            );
            return false;
        }
        self.file_operation_in_flight = true;
        self.last_error = None;
        let backend = self.backend.clone();
        self.operation_task = Some(cx.spawn(async move |this, cx| {
            let outcome = backend.restore_with_sources(path, sources).await;
            this.update(cx, |this, cx| {
                this.operation_task = None;
                this.file_operation_in_flight = false;
                match outcome {
                    Ok(outcome) if outcome.success => {
                        cx.emit(SolutionStoreEvent::OperationApplied(vec![
                            "dependencies restored".to_string(),
                        ]));
                    }
                    Ok(outcome) => {
                        let message = if outcome.timed_out {
                            "dotnet restore timed out".to_string()
                        } else {
                            format!(
                                "restore failed with exit code {:?}: {}",
                                outcome.exit_code,
                                outcome.output.lines().next().unwrap_or_default()
                            )
                        };
                        this.fail_file_operation(message, cx);
                    }
                    Err(error) => {
                        this.fail_file_operation(format!("restore failed: {error}"), cx);
                    }
                }
                this.reload_after_mutation(cx);
            })
            .ok();
        }));
        cx.notify();
        true
    }

    /// Reloads the model from disk after a write and asks Roslyn to reopen the
    /// solution. A failed write never reports success: the caller gets the error
    /// and the model is only reused if the reload itself succeeds.
    pub fn reload_after_mutation(&mut self, cx: &mut Context<Self>) {
        self.coordinator.resend_solution();
        self.reload(cx);
    }

    fn fail_file_operation(&mut self, message: String, cx: &mut Context<Self>) {
        self.last_error = Some(message.clone());
        cx.emit(SolutionStoreEvent::OperationFailed(message));
        cx.notify();
    }

    /// Backend handle used by the panel for templates and package lookups.
    pub fn backend(&self) -> Arc<dyn SolutionBackend> {
        self.backend.clone()
    }

    /// Applies a typed operation. The plan is validated locally first, then the
    /// backend revalidates it against the current files before writing. Any
    /// result, including a failure, reloads the model from disk.
    pub fn apply_operation(&mut self, operation: Operation, cx: &mut Context<Self>) -> bool {
        if self.file_operation_in_flight {
            self.fail_file_operation(
                "another solution operation is still running; wait for it to finish".to_string(),
                cx,
            );
            return false;
        }

        let Some(snapshot) = self.snapshot.clone() else {
            self.fail_file_operation("no solution is loaded".to_string(), cx);
            return false;
        };

        let mut fingerprints = Vec::new();
        for path in operation.project_paths() {
            let path = PathBuf::from(path);
            if !is_within(&snapshot.root_directory, &path) {
                self.fail_file_operation(format!("{} is outside the solution", path.display()), cx);
                return false;
            }
            if path.is_file() {
                fingerprints.push((path.clone(), fingerprint_files([path.as_path()])));
            }
        }

        let plan = OperationPlan {
            generation: snapshot.generation(),
            fingerprints,
            operation,
        };
        if let Err(error) = snapshot.preflight(&snapshot.root_directory, &plan) {
            self.fail_file_operation(format!("operation rejected: {error}"), cx);
            return false;
        }

        let params = plan.to_json();
        let backend = self.backend.clone();
        self.file_operation_in_flight = true;
        self.last_error = None;
        self.operation_task = Some(cx.spawn(async move |this, cx| {
            let outcome = backend.apply_operation(params).await;
            let _ = this.update(cx, |this, cx| {
                this.operation_task = None;
                this.file_operation_in_flight = false;
                match outcome {
                    Ok(outcome) => {
                        this.last_operation_details = Some(outcome.details.clone());
                        let steps = outcome.steps;
                        if steps.is_empty() {
                            cx.emit(SolutionStoreEvent::OperationApplied(vec![
                                "operation applied".to_string(),
                            ]));
                        } else {
                            cx.emit(SolutionStoreEvent::OperationApplied(steps));
                        }
                        this.reload_after_mutation(cx);
                    }
                    Err(error) => {
                        this.fail_file_operation(format!("solution operation failed: {error}"), cx);
                        // A backend failure may still have written part of the
                        // plan, so the model must come from disk, not memory.
                        this.reload_after_mutation(cx);
                    }
                }
            });
        }));
        cx.notify();
        true
    }

    /// Applies several operations with the same writer and reports the result
    /// for each target separately. A failure in one target never turns the
    /// whole batch into a success, and every target is still attempted so the
    /// caller can list applied and rejected changes.
    pub fn apply_operation_batch(
        &mut self,
        operations: Vec<(String, Operation)>,
        cx: &mut Context<Self>,
    ) -> bool {
        if operations.is_empty() {
            return false;
        }
        if self.file_operation_in_flight {
            self.fail_file_operation(
                "another solution operation is still running; wait for it to finish".to_string(),
                cx,
            );
            return false;
        }
        let Some(snapshot) = self.snapshot.clone() else {
            self.fail_file_operation("no solution is loaded".to_string(), cx);
            return false;
        };

        let mut plans = Vec::with_capacity(operations.len());
        for (label, operation) in operations {
            let mut fingerprints = Vec::new();
            for path in operation.project_paths() {
                let path = PathBuf::from(path);
                if !is_within(&snapshot.root_directory, &path) {
                    self.fail_file_operation(
                        format!("{label}: {} is outside the solution", path.display()),
                        cx,
                    );
                    return false;
                }
                if path.is_file() {
                    fingerprints.push((path.clone(), fingerprint_files([path.as_path()])));
                }
            }

            let plan = OperationPlan {
                generation: snapshot.generation(),
                fingerprints,
                operation,
            };
            if let Err(error) = snapshot.preflight(&snapshot.root_directory, &plan) {
                self.fail_file_operation(format!("{label}: operation rejected: {error}"), cx);
                return false;
            }
            plans.push((label, plan.to_json()));
        }

        let backend = self.backend.clone();
        self.file_operation_in_flight = true;
        self.last_error = None;
        self.operation_task = Some(cx.spawn(async move |this, cx| {
            let mut results = Vec::new();
            for (label, plan) in plans {
                let outcome = backend.apply_operation(plan).await;
                results.push((label, outcome));
            }

            let _ = this.update(cx, |this, cx| {
                this.operation_task = None;
                this.file_operation_in_flight = false;
                let mut steps = Vec::new();
                let mut failures = Vec::new();
                let mut details = Vec::new();
                for (label, outcome) in results {
                    match outcome {
                        Ok(outcome) => {
                            steps.push(format!("{label}: applied"));
                            details.push(serde_json::json!({
                                "target": label,
                                "success": true,
                                "steps": outcome.steps,
                            }));
                        }
                        Err(error) => {
                            let message = format!("{label}: {error}");
                            steps.push(message.clone());
                            failures.push(message);
                            details.push(serde_json::json!({
                                "target": label,
                                "success": false,
                                "error": error.to_string(),
                            }));
                        }
                    }
                }
                this.last_operation_details = Some(serde_json::json!({ "results": details }));
                if failures.is_empty() {
                    cx.emit(SolutionStoreEvent::OperationApplied(steps));
                } else {
                    cx.emit(SolutionStoreEvent::OperationApplied(steps));
                    this.fail_file_operation(
                        format!("some operations failed: {}", failures.join("; ")),
                        cx,
                    );
                }
                this.reload_after_mutation(cx);
            });
        }));
        cx.notify();
        true
    }

    /// Cancels an operation that has not completed. The backend request is
    /// dropped, which sends a cancellation notification; the model is reloaded
    /// because a partially applied plan may already be on disk.
    pub fn cancel_operation(&mut self, cx: &mut Context<Self>) {
        let Some(task) = self.operation_task.take() else {
            return;
        };
        drop(task);
        self.file_operation_in_flight = false;
        cx.emit(SolutionStoreEvent::OperationApplied(vec![
            "operation cancelled before completion; reloading the model".to_string(),
        ]));
        self.reload(cx);
        cx.notify();
    }

    pub fn operation_in_flight(&self) -> bool {
        self.operation_task.is_some() || self.file_operation_in_flight
    }

    pub fn last_operation_details(&self) -> Option<&serde_json::Value> {
        self.last_operation_details.as_ref()
    }

    /// Returns the device nodes for a node id, if the current snapshot has it.
    pub fn node(&self, id: &NodeId) -> Option<&crate::model::SolutionNode> {
        self.snapshot.as_ref()?.node(id)
    }
}

enum PhysicalRequest {
    Operation(Operation),
    Restore(TrashedNode),
}

enum PhysicalChange {
    Created { path: PathBuf, is_directory: bool },
    Renamed { from: PathBuf, to: PathBuf },
    Trashed(TrashedNode),
    Restored(TrashedNode),
}

impl PhysicalChange {
    fn description(&self) -> String {
        match self {
            Self::Created { path, .. } => format!("created {}", path.display()),
            Self::Renamed { from, to } => {
                format!("renamed {} to {}", from.display(), to.display())
            }
            Self::Trashed(trashed) => format!("moved {} to trash", trashed.path.display()),
            Self::Restored(trashed) => format!("restored {}", trashed.path.display()),
        }
    }
}

async fn perform_physical_request(
    project: &Entity<Project>,
    request: &PhysicalRequest,
    cx: &mut AsyncApp,
) -> Result<PhysicalChange> {
    match request {
        PhysicalRequest::Restore(trashed) => {
            restore_trashed(project, trashed, cx).await?;
            Ok(PhysicalChange::Restored(trashed.clone()))
        }
        PhysicalRequest::Operation(Operation::CreateFile { path, .. }) => {
            create_physical(project, path, false, cx).await?;
            Ok(PhysicalChange::Created {
                path: path.clone(),
                is_directory: false,
            })
        }
        PhysicalRequest::Operation(Operation::CreateFolder { path, .. }) => {
            create_physical(project, path, true, cx).await?;
            Ok(PhysicalChange::Created {
                path: path.clone(),
                is_directory: true,
            })
        }
        PhysicalRequest::Operation(Operation::RenameNode { from, to, .. })
        | PhysicalRequest::Operation(Operation::MoveNode { from, to, .. }) => {
            rename_physical(project, from, to, cx).await?;
            Ok(PhysicalChange::Renamed {
                from: from.clone(),
                to: to.clone(),
            })
        }
        PhysicalRequest::Operation(Operation::DeleteNode {
            path, project_path, ..
        }) => {
            let trashed = trash_physical(project, path, project_path.clone(), None, cx).await?;
            Ok(PhysicalChange::Trashed(trashed))
        }
        PhysicalRequest::Operation(operation) => Err(anyhow::anyhow!(
            "unsupported physical operation {}",
            operation.wire_name()
        )),
    }
}

async fn create_physical(
    project: &Entity<Project>,
    path: &Path,
    is_directory: bool,
    cx: &mut AsyncApp,
) -> Result<()> {
    let (project_path, fs) = project.read_with(cx, |project, cx| {
        (
            project.project_path_for_absolute_path(path, cx),
            project.fs().clone(),
        )
    });
    if fs.metadata(path).await?.is_some() {
        anyhow::bail!(
            "{} already exists; refusing to overwrite it",
            path.display()
        );
    }
    if let Some(project_path) = project_path {
        project
            .update(cx, |project, cx| {
                project.create_entry(project_path, is_directory, cx)
            })
            .await?;
    } else if is_directory {
        fs.create_dir(path).await?;
    } else {
        fs.create_file(path, CreateOptions::default()).await?;
    }
    Ok(())
}

async fn rename_physical(
    project: &Entity<Project>,
    from: &Path,
    to: &Path,
    cx: &mut AsyncApp,
) -> Result<()> {
    let (from_project_path, to_project_path, fs) = project.read_with(cx, |project, cx| {
        (
            project.project_path_for_absolute_path(from, cx),
            project.project_path_for_absolute_path(to, cx),
            project.fs().clone(),
        )
    });
    if fs.metadata(to).await?.is_some() {
        anyhow::bail!("{} already exists; refusing to overwrite it", to.display());
    }
    if let (Some(from_project_path), Some(to_project_path)) = (from_project_path, to_project_path) {
        let entry_id = project.read_with(cx, |project, cx| {
            project
                .entry_for_path(&from_project_path, cx)
                .map(|entry| entry.id)
        });
        let entry_id = entry_id
            .ok_or_else(|| anyhow::anyhow!("{} is not a tracked project entry", from.display()))?;
        project
            .update(cx, |project, cx| {
                project.rename_entry(entry_id, to_project_path, cx)
            })
            .await?;
    } else {
        fs.rename(
            from,
            to,
            RenameOptions {
                overwrite: false,
                create_parents: true,
                ..Default::default()
            },
        )
        .await?;
    }
    Ok(())
}

async fn trash_physical(
    project: &Entity<Project>,
    path: &Path,
    project_path: String,
    logical_path: Option<String>,
    cx: &mut AsyncApp,
) -> Result<TrashedNode> {
    let (entry_path, fs) = project.read_with(cx, |project, cx| {
        (
            project.project_path_for_absolute_path(path, cx),
            project.fs().clone(),
        )
    });
    let (worktree_id, trash_id) = if let Some(entry_path) = entry_path {
        let worktree_id = entry_path.worktree_id;
        let task = project.update(cx, |project, cx| project.trash_file(entry_path, cx));
        let task =
            task.ok_or_else(|| anyhow::anyhow!("{} is not a project entry", path.display()))?;
        (Some(worktree_id), task.await?)
    } else {
        let trash_id = fs
            .trash(
                path,
                RemoveOptions {
                    recursive: true,
                    ignore_if_not_exists: false,
                },
            )
            .await?;
        (None, trash_id)
    };
    Ok(TrashedNode {
        path: path.to_path_buf(),
        project_path,
        logical_path,
        worktree_id,
        trash_id,
    })
}

async fn restore_trashed(
    project: &Entity<Project>,
    trashed: &TrashedNode,
    cx: &mut AsyncApp,
) -> Result<()> {
    if let Some(worktree_id) = trashed.worktree_id {
        let restored = project
            .update(cx, |project, cx| {
                project.restore_entry(worktree_id, trashed.trash_id, cx)
            })
            .await?;
        let restored = project.read_with(cx, |project, cx| {
            project
                .absolute_path(&restored, cx)
                .ok_or_else(|| anyhow::anyhow!("restored path is no longer in the worktree"))
        })?;
        anyhow::ensure!(
            restored == trashed.path,
            "restored path changed; reload the solution"
        );
    } else {
        let fs = project.read_with(cx, |project, _| project.fs().clone());
        let restored = fs.restore(trashed.trash_id).await?;
        anyhow::ensure!(
            restored == trashed.path,
            "restored path changed; reload the solution"
        );
    }
    Ok(())
}

async fn compensate_physical_change(
    project: &Entity<Project>,
    change: &PhysicalChange,
    cx: &mut AsyncApp,
) -> Result<Option<TrashedNode>> {
    match change {
        PhysicalChange::Created { path, is_directory } => {
            let (project_path, fs) = project.read_with(cx, |project, cx| {
                (
                    project.project_path_for_absolute_path(path, cx),
                    project.fs().clone(),
                )
            });
            if let Some(project_path) = project_path {
                let task = project.update(cx, |project, cx| project.delete_file(project_path, cx));
                let task = task.ok_or_else(|| {
                    anyhow::anyhow!("{} is not a project entry during rollback", path.display())
                })?;
                task.await?;
            } else if *is_directory {
                fs.remove_dir(
                    path,
                    RemoveOptions {
                        recursive: true,
                        ignore_if_not_exists: true,
                    },
                )
                .await?;
            } else {
                fs.remove_file(
                    path,
                    RemoveOptions {
                        recursive: false,
                        ignore_if_not_exists: true,
                    },
                )
                .await?;
            }
            Ok(None)
        }
        PhysicalChange::Renamed { from, to } => {
            rename_physical(project, to, from, cx).await?;
            Ok(None)
        }
        PhysicalChange::Trashed(trashed) => {
            restore_trashed(project, trashed, cx).await?;
            Ok(None)
        }
        PhysicalChange::Restored(trashed) => trash_physical(
            project,
            &trashed.path,
            trashed.project_path.clone(),
            trashed.logical_path.clone(),
            cx,
        )
        .await
        .map(Some),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Mutex;

    use gpui::{AppContext as _, TestAppContext};
    use serde_json::json;

    use super::*;
    use crate::model::PROTOCOL_VERSION;
    use crate::session::{RestoreOutcome, SessionError};
    use project::Fs as _;

    #[gpui::test]
    async fn solution_file_creation_goes_through_the_worktree_and_syncs_includes(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            let settings_store = settings::SettingsStore::test(cx);
            cx.set_global(settings_store);
        });

        let fs = project::FakeFs::new(cx.executor());
        fs.insert_tree(
            "/root",
            json!({
                "App.sln": "",
                "App": { "App.csproj": "<Project Sdk=\"Microsoft.NET.Sdk\" />" }
            }),
        )
        .await;
        let project = project::Project::test(fs.clone(), ["/root".as_ref()], cx).await;
        let worktree_id = project.read_with(cx, |project, cx| {
            project
                .worktrees(cx)
                .next()
                .expect("project has one worktree")
                .read(cx)
                .id()
        });

        let backend = Arc::new(FakeBackend::with_file_snapshot("/root"));
        let store = cx.new(|cx| {
            SolutionStore::new(
                project.clone(),
                worktree_id,
                backend.clone() as Arc<dyn SolutionBackend>,
                cx,
            )
        });
        store.update(cx, |store, cx| {
            store.select_solution(PathBuf::from("/root/App.sln"), cx);
            store.load(cx);
        });
        cx.run_until_parked();

        store.update(cx, |store, cx| {
            store.apply_file_operation(
                Operation::CreateFile {
                    parent: NodeId::new("proj:app"),
                    path: PathBuf::from("/root/App/New.cs"),
                    name: "New.cs".to_string(),
                    project_path: "/root/App/App.csproj".to_string(),
                },
                cx,
            );
        });
        cx.run_until_parked();

        assert!(
            project.read_with(cx, |project, cx| project
                .find_project_path("/root/App/New.cs", cx)
                .is_some()),
            "the worktree must own the created file"
        );
        let operations = backend.operations.lock().unwrap();
        assert!(
            operations
                .iter()
                .any(|plan| plan["operation"] == "addInclude"),
            "the project file must be synced after the worktree operation: {operations:?}"
        );
    }

    #[gpui::test]
    async fn invalid_file_paths_are_rejected_before_physical_writes(cx: &mut TestAppContext) {
        let (fs, _, backend, store) = file_operation_fixture(cx).await;
        let applied = store.update(cx, |store, cx| {
            store.apply_file_operation(
                Operation::CreateFile {
                    parent: NodeId::new("proj:app"),
                    path: PathBuf::from("/root/../Outside.cs"),
                    name: "Outside.cs".to_string(),
                    project_path: "/root/App/App.csproj".to_string(),
                },
                cx,
            )
        });
        cx.run_until_parked();

        assert!(!applied);
        assert!(backend.operations.lock().unwrap().is_empty());
        assert!(fs.load(Path::new("/Outside.cs")).await.is_err());
        assert!(store.read_with(cx, |store, _| {
            store
                .last_error()
                .is_some_and(|error| error.contains("outside the solution"))
        }));
    }

    #[gpui::test]
    async fn failed_include_rolls_back_the_physical_create(cx: &mut TestAppContext) {
        let (fs, _, backend, store) = file_operation_fixture(cx).await;
        backend
            .fail_operation_names
            .lock()
            .unwrap()
            .push("addInclude".to_string());
        let applied = store.update(cx, |store, cx| {
            store.apply_file_operation(
                Operation::CreateFile {
                    parent: NodeId::new("proj:app"),
                    path: PathBuf::from("/root/App/New.cs"),
                    name: "New.cs".to_string(),
                    project_path: "/root/App/App.csproj".to_string(),
                },
                cx,
            )
        });
        cx.run_until_parked();

        assert!(applied);
        assert!(fs.load(Path::new("/root/App/New.cs")).await.is_err());
        assert_eq!(backend.operations.lock().unwrap().len(), 1);
        assert!(store.read_with(cx, |store, _| {
            store.last_error().is_some_and(|error| {
                error.contains("injected operation failure")
                    && error.contains("physical change was rolled back")
            }) && !store.operation_in_flight()
        }));
    }

    #[gpui::test]
    async fn roslyn_restarts_when_the_first_csharp_file_appears(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let settings_store = settings::SettingsStore::test(cx);
            cx.set_global(settings_store);
        });

        let fs = project::FakeFs::new(cx.executor());
        fs.insert_tree(
            "/root",
            json!({
                "App.sln": "",
                "App": { "App.csproj": "<Project Sdk=\"Microsoft.NET.Sdk\" />" }
            }),
        )
        .await;
        let project = project::Project::test(fs.clone(), ["/root".as_ref()], cx).await;
        let worktree_id = project.read_with(cx, |project, cx| {
            project
                .worktrees(cx)
                .next()
                .expect("project has one worktree")
                .read(cx)
                .id()
        });

        let backend = Arc::new(
            FakeBackend::with_file_snapshot("/root")
                .with_reload(snapshot_with_projects(&[("app", "hash-a")])),
        );
        let roslyn = Arc::new(FakeRoslyn::default());
        let store = cx.new(|cx| {
            SolutionStore::with_roslyn(project.clone(), worktree_id, backend, roslyn, cx)
        });
        store.update(cx, |store, cx| {
            store.select_solution(PathBuf::from("/root/App.sln"), cx);
            store.load(cx);
        });
        cx.run_until_parked();

        store.read_with(cx, |store, _| {
            assert_eq!(store.state(), &SolutionState::RoslynUnavailable);
            assert!(
                store.roslyn_start_task.is_none(),
                "nothing to open without a C# document"
            );
        });

        fs.insert_tree("/root/App", json!({ "New.cs": "class New {}" }))
            .await;
        cx.run_until_parked();
        store.update(cx, |store, cx| store.reload(cx));
        cx.run_until_parked();

        store.read_with(cx, |store, _| {
            assert!(
                store.roslyn_start_task.is_some(),
                "the first C# document must retry Roslyn startup"
            );
        });
    }

    #[gpui::test]
    async fn delete_uses_real_trash_and_undo_restores_the_file(cx: &mut TestAppContext) {
        let (fs, _, backend, store) = file_operation_fixture(cx).await;
        let applied = store.update(cx, |store, cx| {
            store.apply_file_operation(
                Operation::DeleteNode {
                    target: NodeId::new("doc:program"),
                    path: PathBuf::from("/root/App/Program.cs"),
                    project_path: "/root/App/App.csproj".to_string(),
                },
                cx,
            )
        });
        cx.run_until_parked();

        assert!(applied);
        assert!(fs.load(Path::new("/root/App/Program.cs")).await.is_err());
        assert!(store.read_with(cx, |store, _| store.can_restore_trashed()));

        let restored = store.update(cx, |store, cx| store.restore_last_trashed(cx));
        cx.run_until_parked();
        assert!(restored);
        assert_eq!(
            fs.load(Path::new("/root/App/Program.cs"))
                .await
                .expect("restored file"),
            "class Program {}"
        );
        assert!(!store.read_with(cx, |store, _| store.can_restore_trashed()));
        let operations = backend.operations.lock().unwrap();
        assert_eq!(operations[0]["operation"], "removeInclude");
        assert_eq!(operations[1]["operation"], "addInclude");
    }

    #[gpui::test]
    async fn file_operations_use_the_worktree_inside_it_and_fs_outside(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let settings_store = settings::SettingsStore::test(cx);
            cx.set_global(settings_store);
        });

        let fs = project::FakeFs::new(cx.executor());
        fs.insert_tree("/root", json!({ "App.sln": "", "App": {} }))
            .await;
        fs.insert_tree("/outside", json!({})).await;
        let project = project::Project::test(fs.clone(), ["/root".as_ref()], cx).await;
        let worktree_id = project.read_with(cx, |project, cx| {
            project
                .worktrees(cx)
                .next()
                .expect("project has one worktree")
                .read(cx)
                .id()
        });

        let backend = Arc::new(FakeBackend::with_snapshot("App"));
        let store = cx.new(|cx| {
            SolutionStore::new(
                project.clone(),
                worktree_id,
                backend as Arc<dyn SolutionBackend>,
                cx,
            )
        });

        store.update(cx, |store, cx| {
            store.create_file(PathBuf::from("/root/App"), true, cx);
        });
        store.read_with(cx, |store, _| {
            assert!(
                store
                    .last_error()
                    .is_some_and(|error| error.contains("already exists"))
            );
        });
        store.update(cx, |store, _| {
            // The collision did not consume the writer slot.
            assert!(!store.file_operation_in_flight());
        });

        store.update(cx, |store, cx| {
            store.create_file(PathBuf::from("/root/App/New.cs"), false, cx);
            // A second writer is rejected instead of racing the first one.
            store.rename_file(
                PathBuf::from("/root/App/New.cs"),
                PathBuf::from("/root/App/Raced.cs"),
                cx,
            );
        });
        store.read_with(cx, |store, _| {
            assert!(
                store
                    .last_error()
                    .is_some_and(|error| error.contains("still running")),
                "unexpected error: {:?}",
                store.last_error()
            );
        });
        cx.run_until_parked();
        assert!(
            project.read_with(cx, |project, cx| project
                .find_project_path("/root/App/New.cs", cx)
                .is_some()),
            "a file inside the worktree goes through Project and becomes a tracked entry"
        );

        store.update(cx, |store, cx| {
            store.rename_file(
                PathBuf::from("/root/App/New.cs"),
                PathBuf::from("/root/App/Moved.cs"),
                cx,
            );
        });
        cx.run_until_parked();
        assert!(
            project.read_with(cx, |project, cx| project
                .find_project_path("/root/App/Moved.cs", cx)
                .is_some()),
            "renames go through Project so LSP willRename and watchers run"
        );
        assert!(fs.load(Path::new("/root/App/New.cs")).await.is_err());

        store.update(cx, |store, cx| {
            store.delete_file(PathBuf::from("/root/App/Moved.cs"), false, cx);
        });
        cx.run_until_parked();
        assert!(fs.load(Path::new("/root/App/Moved.cs")).await.is_err());

        store.update(cx, |store, cx| {
            store.create_file(PathBuf::from("/outside/Other.cs"), false, cx);
        });
        cx.run_until_parked();
        let contents = fs
            .load(Path::new("/outside/Other.cs"))
            .await
            .expect("external paths are created through Fs");
        assert!(contents.is_empty());
    }

    #[derive(Default)]
    struct FakeRoslyn {
        available: std::sync::atomic::AtomicBool,
        fail_restore: std::sync::atomic::AtomicBool,
        opened: Mutex<Vec<PathBuf>>,
        restored: Mutex<usize>,
    }

    impl RoslynClient for FakeRoslyn {
        fn is_available(&self, _cx: &App) -> bool {
            self.available.load(std::sync::atomic::Ordering::SeqCst)
        }

        fn open_solution(&self, solution_path: &Path, _cx: &AsyncApp) -> Task<Result<()>> {
            self.opened
                .lock()
                .unwrap()
                .push(solution_path.to_path_buf());
            Task::ready(Ok(()))
        }

        fn restore(&self, _project_paths: Vec<PathBuf>, _cx: &AsyncApp) -> Task<Result<()>> {
            *self.restored.lock().unwrap() += 1;
            if self.fail_restore.load(std::sync::atomic::Ordering::SeqCst) {
                return Task::ready(Err(anyhow::anyhow!("injected restore failure")));
            }
            Task::ready(Ok(()))
        }
    }

    #[derive(Default)]
    struct FakeBackend {
        snapshots: Mutex<VecDeque<LoadOutcome>>,
        reload_outcomes: Mutex<VecDeque<LoadOutcome>>,
        loads: Mutex<usize>,
        reloads: Mutex<usize>,
        operations: Mutex<Vec<serde_json::Value>>,
        fail_operations: std::sync::atomic::AtomicBool,
        fail_operation_names: Mutex<Vec<String>>,
    }

    impl FakeBackend {
        fn with_file_snapshot(root: &str) -> Self {
            let snapshot = SolutionSnapshot::parse(
                &serde_json::to_vec(&json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    "generation": 1,
                    "solutionPath": format!("{root}/App.sln"),
                    "name": "App",
                    "format": "sln",
                    "rootDirectory": root,
                    "fingerprint": "abc",
                    "projects": [{
                        "id": "proj:app",
                        "kind": "project",
                        "name": "App",
                        "physicalPath": format!("{root}/App/App.csproj"),
                        "capabilities": ["addFile", "rename", "delete", "move", "update"],
                        "children": [{
                            "id": "doc:program",
                            "kind": "document",
                            "name": "Program.cs",
                            "physicalPath": format!("{root}/App/Program.cs"),
                            "capabilities": ["open", "rename", "delete", "move"],
                            "children": [],
                        }],
                    }],
                }))
                .unwrap(),
            )
            .unwrap();
            Self {
                snapshots: Mutex::new(VecDeque::from([LoadOutcome::Applied(Arc::new(snapshot))])),
                ..Self::default()
            }
        }

        fn with_snapshot(name: &str) -> Self {
            Self::with_snapshot_root(name, "/repo")
        }

        fn with_snapshot_root(name: &str, root: &str) -> Self {
            let snapshot = SolutionSnapshot::parse(
                &serde_json::to_vec(&json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    "generation": 1,
                    "solutionPath": format!("{root}/App.sln"),
                    "name": name,
                    "format": "sln",
                    "rootDirectory": root,
                    "fingerprint": "abc",
                    "projects": [],
                }))
                .unwrap(),
            )
            .unwrap();
            Self {
                snapshots: Mutex::new(VecDeque::from([LoadOutcome::Applied(Arc::new(snapshot))])),
                reload_outcomes: Mutex::new(VecDeque::new()),
                loads: Mutex::new(0),
                reloads: Mutex::new(0),
                operations: Mutex::new(Vec::new()),
                fail_operations: std::sync::atomic::AtomicBool::new(false),
                fail_operation_names: Mutex::new(Vec::new()),
            }
        }

        fn with_reload(self, snapshot: Arc<SolutionSnapshot>) -> Self {
            self.reload_outcomes
                .lock()
                .unwrap()
                .push_back(LoadOutcome::Applied(snapshot));
            self
        }
    }

    impl SolutionBackend for FakeBackend {
        fn load<'a>(
            &'a self,
            _solution_path: &'a Path,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<Output = std::result::Result<LoadOutcome, SessionError>>
                    + Send
                    + 'a,
            >,
        > {
            *self.loads.lock().unwrap() += 1;
            let outcome = self
                .snapshots
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(LoadOutcome::Superseded);
            Box::pin(async move { Ok(outcome) })
        }

        fn reload(
            &self,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<Output = std::result::Result<LoadOutcome, SessionError>>
                    + Send
                    + '_,
            >,
        > {
            *self.reloads.lock().unwrap() += 1;
            let outcome = self
                .reload_outcomes
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(LoadOutcome::Superseded);
            Box::pin(async move { Ok(outcome) })
        }

        fn restore(
            &self,
            _path: Option<PathBuf>,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<Output = std::result::Result<RestoreOutcome, SessionError>>
                    + Send
                    + '_,
            >,
        > {
            Box::pin(async {
                Ok(RestoreOutcome {
                    success: true,
                    exit_code: Some(0),
                    timed_out: false,
                    output: String::new(),
                })
            })
        }

        fn close(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
            Box::pin(async {})
        }

        fn apply_operation(
            &self,
            plan: serde_json::Value,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = std::result::Result<
                            crate::session::OperationOutcome,
                            SessionError,
                        >,
                    > + Send
                    + '_,
            >,
        > {
            self.operations.lock().unwrap().push(plan.clone());
            let fail = self
                .fail_operations
                .load(std::sync::atomic::Ordering::SeqCst)
                || self
                    .fail_operation_names
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|name| {
                        Some(name.as_str())
                            == plan.get("operation").and_then(|value| value.as_str())
                    });
            Box::pin(async move {
                if fail {
                    return Err(SessionError::BackendUnavailable(
                        "injected operation failure".to_string(),
                    ));
                }
                Ok(crate::session::OperationOutcome {
                    applied: true,
                    reload_required: true,
                    details: serde_json::json!({
                        "steps": ["created test item"],
                    }),
                    steps: vec!["created test item".to_string()],
                })
            })
        }
    }

    async fn file_operation_fixture(
        cx: &mut TestAppContext,
    ) -> (
        Arc<project::FakeFs>,
        Entity<Project>,
        Arc<FakeBackend>,
        Entity<SolutionStore>,
    ) {
        cx.update(|cx| {
            let settings_store = settings::SettingsStore::test(cx);
            cx.set_global(settings_store);
        });
        let fs = project::FakeFs::new(cx.executor());
        fs.insert_tree(
            "/root",
            json!({
                "App.sln": "",
                "App": {
                    "App.csproj": "<Project Sdk=\"Microsoft.NET.Sdk\" />",
                    "Program.cs": "class Program {}",
                }
            }),
        )
        .await;
        let project = project::Project::test(fs.clone(), ["/root".as_ref()], cx).await;
        let worktree_id = project.read_with(cx, |project, cx| {
            project
                .worktrees(cx)
                .next()
                .expect("project has one worktree")
                .read(cx)
                .id()
        });
        let backend = Arc::new(FakeBackend::with_file_snapshot("/root"));
        let store = cx.new(|cx| {
            SolutionStore::new(
                project.clone(),
                worktree_id,
                backend.clone() as Arc<dyn SolutionBackend>,
                cx,
            )
        });
        store.update(cx, |store, cx| {
            store.select_solution(PathBuf::from("/root/App.sln"), cx);
            store.load(cx);
        });
        cx.run_until_parked();
        (fs, project, backend, store)
    }

    fn solution() -> PathBuf {
        PathBuf::from("/repo/App.sln")
    }

    fn snapshot_with_projects(projects: &[(&str, &str)]) -> Arc<SolutionSnapshot> {
        let projects = projects
            .iter()
            .map(|(name, fingerprint)| {
                json!({
                    "id": format!("proj:{name}"),
                    "kind": "project",
                    "name": name,
                    "fingerprint": fingerprint,
                    "children": [],
                })
            })
            .collect::<Vec<_>>();
        Arc::new(
            SolutionSnapshot::parse(
                &serde_json::to_vec(&json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    "generation": 1,
                    "solutionPath": "/repo/App.sln",
                    "name": "App",
                    "format": "sln",
                    "rootDirectory": "/repo",
                    "fingerprint": "solution-hash",
                    "projects": projects,
                }))
                .unwrap(),
            )
            .unwrap(),
        )
    }

    fn selection_snapshot(
        configurations: &[&str],
        platforms: &[&str],
        projects: &[(&str, &str)],
    ) -> Arc<SolutionSnapshot> {
        let projects = projects
            .iter()
            .map(|(name, target_framework)| {
                json!({
                    "id": format!("proj:{name}"),
                    "kind": "project",
                    "name": name,
                    "targetFramework": target_framework,
                    "children": [],
                })
            })
            .collect::<Vec<_>>();
        Arc::new(
            SolutionSnapshot::parse(
                &serde_json::to_vec(&json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    "generation": 1,
                    "solutionPath": "/repo/App.sln",
                    "name": "App",
                    "format": "sln",
                    "rootDirectory": "/repo",
                    "fingerprint": "solution-hash",
                    "configurations": configurations,
                    "platforms": platforms,
                    "projects": projects,
                }))
                .unwrap(),
            )
            .unwrap(),
        )
    }

    #[gpui::test]
    fn selection_rejects_unknown_values_and_reconciles_after_reload(cx: &mut TestAppContext) {
        let roslyn = Arc::new(FakeRoslyn::default());
        let backend = Arc::new(FakeBackend::with_snapshot("App"));
        let store = cx.new(|cx| SolutionStore::new_detached(backend, roslyn, cx));

        store.update(cx, |store, cx| {
            store.snapshot = Some(selection_snapshot(
                &["Debug", "Release"],
                &["Any CPU"],
                &[("App", "net8.0"), ("Lib", "net10.0")],
            ));
            assert!(store.set_startup_project(Some(NodeId::new("proj:App"))));
            assert!(!store.set_startup_project(Some(NodeId::new("proj:Missing"))));
            assert!(store.set_configuration(Some("Release".into()), cx));
            assert!(!store.set_configuration(Some("Staging".into()), cx));
            assert!(store.set_platform(Some("Any CPU".into()), cx));
            assert!(!store.set_platform(Some("x64".into()), cx));
            assert!(store.set_target_framework(Some("net8.0".into())));
            assert!(!store.set_target_framework(Some("net6.0".into())));
        });

        // A reload that no longer contains a project or configuration clears the
        // stale choice instead of applying it to a different target.
        store.update(cx, |store, _| {
            store.selection.reconcile(&selection_snapshot(
                &["Debug"],
                &["Any CPU"],
                &[("App", "net8.0")],
            ));
            assert_eq!(
                store.selection.startup_project,
                Some(NodeId::new("proj:App"))
            );
            assert_eq!(store.selection.configuration, None);
            assert_eq!(store.selection.platform, Some("Any CPU".to_string()));
        });

        store.update(cx, |_store, _| {
            let mut restored = SolutionSelection {
                startup_project: Some(NodeId::new("proj:Lib")),
                configuration: Some("Release".into()),
                platform: None,
                target_framework: Some("net10.0".into()),
            };
            restored.reconcile(&selection_snapshot(
                &["Release"],
                &["Any CPU"],
                &[("App", "net8.0")],
            ));
            assert_eq!(restored.startup_project, None);
            assert_eq!(restored.target_framework, None);
        });
    }

    #[gpui::test]
    fn failed_restore_is_reported_and_can_be_retried(cx: &mut TestAppContext) {
        let roslyn = Arc::new(FakeRoslyn::default());
        let backend = Arc::new(FakeBackend::with_snapshot("App"));
        let store = cx.new(|cx| SolutionStore::new_detached(backend.clone(), roslyn.clone(), cx));

        store.update(cx, |store, cx| store.select_solution(solution(), cx));
        cx.run_until_parked();
        let reloads_before = *backend.reloads.lock().unwrap();

        roslyn
            .fail_restore
            .store(true, std::sync::atomic::Ordering::SeqCst);
        store.update(cx, |store, cx| store.notify_restore_requested(cx));
        cx.run_until_parked();
        store.read_with(cx, |store, _| {
            assert!(
                store
                    .last_error()
                    .is_some_and(|error| error.contains("restore failed"))
            );
        });
        assert_eq!(*backend.reloads.lock().unwrap(), reloads_before);

        roslyn
            .fail_restore
            .store(false, std::sync::atomic::Ordering::SeqCst);
        store.update(cx, |store, cx| store.notify_restore_requested(cx));
        cx.run_until_parked();
        assert_eq!(*backend.reloads.lock().unwrap(), reloads_before + 1);
    }

    #[gpui::test]
    fn operations_are_preflighted_sent_to_the_backend_and_reloaded(cx: &mut TestAppContext) {
        let backend = Arc::new(FakeBackend::with_snapshot("App"));
        let roslyn = Arc::new(FakeRoslyn::default());
        let store = cx.new(|cx| SolutionStore::new_detached(backend.clone(), roslyn, cx));
        store.update(cx, |store, cx| {
            store.select_solution(solution(), cx);
            store.load(cx);
        });
        cx.run_until_parked();

        let applied = store.update(cx, |store, cx| {
            store.apply_operation(
                Operation::CreateConfiguration {
                    name: "Staging".to_string(),
                    copy_from: Some("Debug".to_string()),
                },
                cx,
            )
        });
        if !applied {
            panic!(
                "operation was rejected: {:?}",
                store.read_with(cx, |store, _| store.last_error().map(str::to_string))
            );
        }
        cx.run_until_parked();

        let plans = backend.operations.lock().unwrap();
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0]["operation"], "createConfiguration");
        assert_eq!(plans[0]["name"], "Staging");
        assert_eq!(plans[0]["copyFrom"], "Debug");
        assert_eq!(*backend.reloads.lock().unwrap(), 1);
    }

    #[gpui::test]
    fn failed_operations_report_an_error_and_still_reload(cx: &mut TestAppContext) {
        let backend = Arc::new(FakeBackend::with_snapshot("App"));
        backend
            .fail_operations
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let store = cx.new(|cx| {
            SolutionStore::new_detached(backend.clone(), Arc::new(FakeRoslyn::default()), cx)
        });
        store.update(cx, |store, cx| {
            store.select_solution(solution(), cx);
            store.load(cx);
        });
        cx.run_until_parked();

        store.update(cx, |store, cx| {
            store.apply_operation(
                Operation::DeleteConfiguration {
                    name: "Debug".to_string(),
                },
                cx,
            );
        });
        cx.run_until_parked();
        assert!(
            store
                .read_with(cx, |store, _| store.last_error().map(str::to_string))
                .is_some_and(|error| error.contains("injected operation failure"))
        );
        assert_eq!(*backend.reloads.lock().unwrap(), 1);
    }

    #[gpui::test]
    fn a_batch_reports_each_target_and_does_not_hide_a_failure(cx: &mut TestAppContext) {
        let backend = Arc::new(FakeBackend::with_snapshot("App"));
        backend
            .fail_operation_names
            .lock()
            .unwrap()
            .push("deleteConfiguration".to_string());
        let store = cx.new(|cx| {
            SolutionStore::new_detached(backend.clone(), Arc::new(FakeRoslyn::default()), cx)
        });
        store.update(cx, |store, cx| {
            store.select_solution(solution(), cx);
            store.load(cx);
        });
        cx.run_until_parked();

        store.update(cx, |store, cx| {
            store.apply_operation_batch(
                vec![
                    (
                        "App".to_string(),
                        Operation::CreateConfiguration {
                            name: "Staging".to_string(),
                            copy_from: Some("Debug".to_string()),
                        },
                    ),
                    (
                        "Lib".to_string(),
                        Operation::DeleteConfiguration {
                            name: "Debug".to_string(),
                        },
                    ),
                ],
                cx,
            );
        });
        cx.run_until_parked();

        let details = store
            .read_with(cx, |store, _| store.last_operation_details().cloned())
            .expect("batch details");
        let results = details["results"].as_array().expect("results array");
        assert_eq!(results.len(), 2);
        assert_eq!(results[0]["success"], true);
        assert_eq!(results[1]["success"], false);
        assert!(
            store
                .read_with(cx, |store, _| store.last_error().map(str::to_string))
                .is_some_and(|error| error.contains("some operations failed"))
        );
    }

    #[gpui::test]
    fn mutation_forces_roslyn_to_reopen_the_solution(cx: &mut TestAppContext) {
        let roslyn = Arc::new(FakeRoslyn::default());
        roslyn
            .available
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let backend = Arc::new(
            FakeBackend::with_snapshot("App")
                .with_reload(snapshot_with_projects(&[("a", "hash-a")])),
        );
        let store = cx.new(|cx| SolutionStore::new_detached(backend, roslyn.clone(), cx));

        store.update(cx, |store, cx| store.select_solution(solution(), cx));
        cx.run_until_parked();
        assert_eq!(roslyn.opened.lock().unwrap().len(), 1);

        store.update(cx, |store, cx| store.reload_after_mutation(cx));
        cx.run_until_parked();
        assert_eq!(
            roslyn.opened.lock().unwrap().len(),
            2,
            "the mutation reload must resend solution/open to Roslyn"
        );
    }

    #[gpui::test]
    fn reload_reports_only_changed_projects(cx: &mut TestAppContext) {
        let roslyn = Arc::new(FakeRoslyn::default());
        roslyn
            .available
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let backend = Arc::new(FakeBackend::with_snapshot("App").with_reload(
            snapshot_with_projects(&[("a", "hash-a"), ("b", "hash-b-changed")]),
        ));
        let store = cx.new(|cx| SolutionStore::new_detached(backend.clone(), roslyn.clone(), cx));

        store.update(cx, |store, cx| {
            store.select_solution(solution(), cx);
        });
        cx.run_until_parked();
        store.update(cx, |store, cx| {
            store.set_debounce(Duration::from_millis(10));
            store.snapshot = Some(snapshot_with_projects(&[("a", "hash-a"), ("b", "hash-b")]));
            store.notify_updated_entries(&updated_entries(&["App/App.csproj"]), cx);
        });
        cx.executor().advance_clock(Duration::from_millis(50));
        cx.run_until_parked();

        store.read_with(cx, |store, _| {
            assert_eq!(store.changed_projects(), &[NodeId::new("proj:b")]);
        });
    }

    #[gpui::test]
    fn reload_without_changes_does_not_report_projects(cx: &mut TestAppContext) {
        let roslyn = Arc::new(FakeRoslyn::default());
        roslyn
            .available
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let snapshot = snapshot_with_projects(&[("a", "hash-a")]);
        let backend = Arc::new(FakeBackend::with_snapshot("App").with_reload(snapshot));
        let store = cx.new(|cx| SolutionStore::new_detached(backend.clone(), roslyn.clone(), cx));

        store.update(cx, |store, cx| store.select_solution(solution(), cx));
        cx.run_until_parked();

        store.update(cx, |store, cx| {
            store.snapshot = Some(snapshot_with_projects(&[("a", "hash-a")]));
            store.set_debounce(Duration::from_millis(10));
            store.notify_updated_entries(&updated_entries(&["App/App.csproj"]), cx);
        });
        cx.executor().advance_clock(Duration::from_millis(50));
        cx.run_until_parked();

        store.read_with(cx, |store, _| {
            assert!(store.changed_projects().is_empty());
        });

        // A reload never writes project files, so it must not schedule another
        // reload through the watcher.
        cx.executor().advance_clock(Duration::from_millis(200));
        cx.run_until_parked();
        assert_eq!(*backend.reloads.lock().unwrap(), 1);
    }

    fn updated_entries(paths: &[&str]) -> UpdatedEntriesSet {
        use project::{PathChange, ProjectEntryId};
        use util::paths::PathStyle;
        use util::rel_path::RelPath;

        let entries: Vec<(Arc<RelPath>, ProjectEntryId, PathChange)> = paths
            .iter()
            .enumerate()
            .map(|(index, path)| {
                let path = RelPath::new(Path::new(path), PathStyle::Unix)
                    .unwrap()
                    .into_owned();
                (
                    Arc::<RelPath>::from(path),
                    ProjectEntryId::from_proto(index as u64 + 1),
                    PathChange::Updated,
                )
            })
            .collect();
        entries.into()
    }

    #[gpui::test]
    fn file_events_are_debounced_into_one_reload(cx: &mut TestAppContext) {
        let roslyn = Arc::new(FakeRoslyn::default());
        roslyn
            .available
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let backend = Arc::new(FakeBackend::with_snapshot("App"));
        let store = cx.new(|cx| {
            let mut store = SolutionStore::new_detached(backend.clone(), roslyn.clone(), cx);
            store.set_debounce(Duration::from_millis(50));
            store
        });

        store.update(cx, |store, cx| store.select_solution(solution(), cx));
        cx.run_until_parked();
        assert_eq!(*backend.reloads.lock().unwrap(), 0);

        for _ in 0..3 {
            store.update(cx, |store, cx| {
                store.notify_updated_entries(&updated_entries(&["src/App/App.csproj"]), cx);
            });
        }
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
        assert_eq!(*backend.reloads.lock().unwrap(), 1);
    }

    #[gpui::test]
    fn unrelated_file_events_do_not_reload(cx: &mut TestAppContext) {
        let roslyn = Arc::new(FakeRoslyn::default());
        roslyn
            .available
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let backend = Arc::new(FakeBackend::with_snapshot("App"));
        let store = cx.new(|cx| {
            let mut store = SolutionStore::new_detached(backend.clone(), roslyn.clone(), cx);
            store.set_debounce(Duration::from_millis(10));
            store
        });

        store.update(cx, |store, cx| store.select_solution(solution(), cx));
        cx.run_until_parked();
        store.update(cx, |store, cx| {
            store.notify_updated_entries(&updated_entries(&["README.md"]), cx);
        });
        cx.executor().advance_clock(Duration::from_millis(50));
        cx.run_until_parked();
        assert_eq!(*backend.reloads.lock().unwrap(), 0);
    }

    #[gpui::test]
    fn backend_loaded_before_roslyn_opens_it_when_roslyn_starts(cx: &mut TestAppContext) {
        let roslyn = Arc::new(FakeRoslyn::default());
        let backend = Arc::new(FakeBackend::with_snapshot("App"));
        let store = cx.new(|cx| SolutionStore::new_detached(backend.clone(), roslyn.clone(), cx));

        store.update(cx, |store, cx| store.select_solution(solution(), cx));
        cx.run_until_parked();

        store.read_with(cx, |store, _| {
            assert_eq!(store.state(), &SolutionState::RoslynUnavailable);
            assert!(store.snapshot().is_some());
        });
        assert!(roslyn.opened.lock().unwrap().is_empty());

        roslyn
            .available
            .store(true, std::sync::atomic::Ordering::SeqCst);
        store.update(cx, |store, cx| store.notify_roslyn_available(cx));
        cx.run_until_parked();

        assert_eq!(*roslyn.opened.lock().unwrap(), vec![solution()]);
        store.read_with(cx, |store, _| {
            assert_eq!(store.state(), &SolutionState::Ready)
        });
    }

    #[gpui::test]
    fn roslyn_started_before_the_backend_receives_the_loaded_solution(cx: &mut TestAppContext) {
        let roslyn = Arc::new(FakeRoslyn::default());
        roslyn
            .available
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let backend = Arc::new(FakeBackend::with_snapshot("App"));
        let store = cx.new(|cx| SolutionStore::new_detached(backend.clone(), roslyn.clone(), cx));

        store.update(cx, |store, cx| store.select_solution(solution(), cx));
        cx.run_until_parked();

        assert_eq!(*roslyn.opened.lock().unwrap(), vec![solution()]);
        store.read_with(cx, |store, _| {
            assert_eq!(store.state(), &SolutionState::Ready);
            assert!(store.snapshot().is_some());
        });
    }

    #[gpui::test]
    fn roslyn_restart_resends_the_active_solution(cx: &mut TestAppContext) {
        let roslyn = Arc::new(FakeRoslyn::default());
        roslyn
            .available
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let backend = Arc::new(FakeBackend::with_snapshot("App"));
        let store = cx.new(|cx| SolutionStore::new_detached(backend.clone(), roslyn.clone(), cx));

        store.update(cx, |store, cx| store.select_solution(solution(), cx));
        cx.run_until_parked();
        assert_eq!(roslyn.opened.lock().unwrap().len(), 1);

        store.update(cx, |store, cx| store.notify_roslyn_stopped(cx));
        store.update(cx, |store, cx| store.notify_roslyn_available(cx));
        cx.run_until_parked();
        assert_eq!(roslyn.opened.lock().unwrap().len(), 2);
    }

    #[gpui::test]
    fn restore_request_restores_and_reloads(cx: &mut TestAppContext) {
        let roslyn = Arc::new(FakeRoslyn::default());
        let backend = Arc::new(FakeBackend::with_snapshot("App"));
        let store = cx.new(|cx| SolutionStore::new_detached(backend.clone(), roslyn.clone(), cx));

        store.update(cx, |store, cx| store.select_solution(solution(), cx));
        cx.run_until_parked();
        store.update(cx, |store, cx| store.notify_restore_requested(cx));
        cx.run_until_parked();

        assert_eq!(*roslyn.restored.lock().unwrap(), 1);
        assert_eq!(*backend.reloads.lock().unwrap(), 1);
    }
}
