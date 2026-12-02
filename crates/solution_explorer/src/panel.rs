use std::cmp::Ordering;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;
use db::kvp::KeyValueStore;
use file_icons::FileIcons;
use gpui::{
    Action, App, AppContext as _, ClickEvent, Context, DismissEvent, Entity, EventEmitter,
    FocusHandle, Focusable, FontWeight, IntoElement, MouseButton, Pixels, Point, Render,
    ScrollStrategy, SharedString, Subscription, Task, UniformListScrollHandle, WeakEntity, Window,
    actions, anchored, deferred, div, px, uniform_list,
};
use project::{
    Project,
    debugger::session::{Session, SessionStateEvent},
    trusted_worktrees::{PathTrust, TrustedWorktrees},
};
use project_panel::project_panel_settings::ProjectPanelSettings;
use settings::{DockSide, FolderIndicator, ProjectPanelEntrySpacing, Settings as _};
use solution::{
    BackendLauncher, BackendSession, NodeId, NodeKind, Operation, SolutionBackend,
    SolutionCandidate, SolutionNode, SolutionSelection, SolutionSnapshot, SolutionState,
    SolutionStore, SolutionStoreEvent, auto_select, default_backend_dll, discover_solutions,
};
use task::{
    BuildTaskDefinition, DebugScenario, SharedTaskContext, TaskContext, TaskId, TaskTemplate,
};
use terminal_view::terminal_panel::TerminalPanel;
use ui::{
    Button, ContextMenu, Icon, IconName, Label, ListItem, ListItemSpacing, Tooltip, prelude::*,
};
use ui_input::InputField;
use util::ResultExt as _;
use workspace::{
    OpenOptions, Workspace,
    dock::{DockPosition, Panel, PanelEvent},
};

use crate::settings::SolutionExplorerSettings;

const SOLUTION_EXPLORER_KEY: &str = "SolutionExplorer";

#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
struct PersistedSelection {
    solution: PathBuf,
    #[serde(default)]
    selection: SolutionSelection,
}

impl PersistedSelection {
    /// Older versions stored the bare solution path; accept both forms.
    fn decode(stored: &str) -> Option<Self> {
        if stored.trim_start().starts_with('{') {
            return serde_json::from_str(stored).ok();
        }
        Some(Self {
            solution: PathBuf::from(stored),
            selection: SolutionSelection::default(),
        })
    }
}

actions!(
    solution_explorer,
    [
        /// Toggles focus on the Solution Explorer panel.
        ToggleFocus,
        /// Toggles the visibility of the Solution Explorer panel.
        Toggle,
        /// Selects the next visible solution node.
        SelectNext,
        /// Selects the previous visible solution node.
        SelectPrevious,
        /// Expands the selected node or selects its parent.
        ExpandSelectedEntry,
        /// Collapses the selected node or selects its parent.
        CollapseSelectedEntry,
        /// Opens the selected document.
        OpenSelectedEntry,
        /// Reveals the active editor document in the solution tree.
        RevealActiveFile,
    ]
);

pub fn init(cx: &mut App) {
    cx.observe_new(|workspace: &mut Workspace, _, _| {
        workspace.register_action(|workspace, _: &ToggleFocus, window, cx| {
            workspace.toggle_panel_focus::<SolutionExplorer>(window, cx);
        });
        workspace.register_action(|workspace, _: &Toggle, window, cx| {
            if !workspace.toggle_panel_focus::<SolutionExplorer>(window, cx) {
                workspace.close_panel::<SolutionExplorer>(window, cx);
            }
        });
    })
    .detach();
}

#[derive(Debug, PartialEq, Eq)]
enum Activation {
    Toggle,
    Open(PathBuf),
    None,
}

/// What activating a row does. Only documents with a physical path open an
/// editor; folders and solution folders just change expansion.
fn new_input(
    window: &mut Window,
    cx: &mut App,
    placeholder: &str,
    value: &str,
) -> Entity<InputField> {
    let input = cx.new(|cx| InputField::new(window, cx, placeholder));
    input.update(cx, |input, cx| input.set_text(value, window, cx));
    input
}

fn activation_effect(row: &Row) -> Activation {
    if row.has_children {
        Activation::Toggle
    } else if row.kind == NodeKind::Document {
        row.physical_path
            .clone()
            .map(Activation::Open)
            .unwrap_or(Activation::None)
    } else {
        Activation::None
    }
}

#[derive(Clone)]
struct Row {
    id: NodeId,
    kind: NodeKind,
    name: SharedString,
    depth: usize,
    has_children: bool,
    is_expanded: bool,
    has_error: bool,
    diagnostics: Vec<SharedString>,
    is_virtual: bool,
    is_linked: bool,
    physical_path: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Confirmation {
    title: SharedString,
    paths: Vec<PathBuf>,
    hint: Option<SharedString>,
    operation: Operation,
}

struct FormField {
    label: SharedString,
    input: Entity<InputField>,
}

struct Form {
    title: SharedString,
    fields: Vec<FormField>,
    choices: Vec<SharedString>,
    selected_choice: usize,
    action: FormAction,
}

#[derive(Clone, PartialEq, Eq)]
enum FormAction {
    CreateProject {
        template: String,
    },
    AddProject,
    RenameProject {
        project_path: String,
        project_id: NodeId,
    },
    CreateSolutionFolder {
        parent: Option<String>,
    },
    RenameConfiguration,
    RenamePlatform,
    AddSolutionItem {
        logical_path: String,
    },
    RemoveSolutionItem {
        logical_path: String,
    },
    RenameSolutionFolder {
        logical_path: String,
    },
    CreateFile {
        parent_path: PathBuf,
        project_path: String,
        is_directory: bool,
    },
    RenameFile {
        from: PathBuf,
        project_path: String,
        is_directory: bool,
    },
    MoveFile {
        from: PathBuf,
        source_project: String,
        project_id: NodeId,
    },
    AddProjectReference {
        project_id: NodeId,
        project_path: String,
    },
    AddPackage {
        project_id: NodeId,
        project_path: String,
    },
    UpdatePackage {
        project_id: NodeId,
        project_path: String,
        package: String,
    },
    CreateConfiguration,
    CreatePlatform,
    DeleteConfiguration,
    DeletePlatform,
    MoveProject {
        project_id: NodeId,
        project_path: String,
    },
    DeleteSelected,
    NewFile,
    NewFolder,
    SetStartup(NodeId),
    BatchPackage,
    SearchPackages {
        project_id: NodeId,
        project_path: String,
    },
    ChoosePackage {
        project_id: NodeId,
        project_path: String,
    },
    AddPackageVersion {
        project_id: NodeId,
        project_path: String,
        package: String,
    },
    SelectConfiguration,
    SelectPlatform,
    SelectTargetFramework,
}

struct DeployedContextMenu {
    menu: Entity<ContextMenu>,
    position: Point<Pixels>,
    _subscription: Subscription,
}

pub struct SolutionExplorer {
    workspace: WeakEntity<Workspace>,
    project: Entity<Project>,
    worktree_id: Option<project::WorktreeId>,
    worktree_root: Option<PathBuf>,
    focus_handle: FocusHandle,
    store: Option<Entity<SolutionStore>>,
    candidates: Vec<SolutionCandidate>,
    rows: Vec<Row>,
    expanded: HashSet<NodeId>,
    selected: Option<NodeId>,
    status_message: Option<String>,
    operation_log: Vec<SharedString>,
    show_log: bool,
    confirmation: Option<Confirmation>,
    form: Option<Form>,
    context_menu: Option<DeployedContextMenu>,
    active_operation: Option<SharedString>,
    pending_restore: Option<(PathBuf, Vec<String>)>,
    last_trashed: bool,
    debug_session: Option<Entity<Session>>,
    debug_subscription: Option<Subscription>,
    active_terminal_task: Option<TaskId>,
    discovering: bool,
    stale_selection: bool,
    scroll_handle: UniformListScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl SolutionExplorer {
    pub async fn load(
        workspace: WeakEntity<Workspace>,
        mut cx: gpui::AsyncWindowContext,
    ) -> Result<Entity<Self>> {
        workspace.update_in(&mut cx, |workspace, window, cx| {
            let panel = cx.new(|cx| Self::new(workspace, window, cx));
            panel.update(cx, |_, cx| cx.notify());
            panel
        })
    }

    fn new(workspace: &Workspace, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let project = workspace.project().clone();
        let worktree = project.read(cx).worktrees(cx).next();

        let mut store = None;
        let mut subscriptions = Vec::new();
        let mut status_message = None;
        let mut worktree_id = None;
        let mut worktree_root = None;

        if let Some(worktree) = worktree {
            let (id, root) = {
                let worktree = worktree.read(cx);
                (worktree.id(), worktree.abs_path().to_path_buf())
            };
            worktree_id = Some(id);
            worktree_root = Some(root.clone());

            match default_backend_dll() {
                Some(backend_dll) => {
                    let backend: Arc<dyn SolutionBackend> = Arc::new(BackendSession::new(
                        Arc::new(BackendLauncher::for_dotnet("dotnet", backend_dll)),
                    ));
                    let store_entity =
                        cx.new(|cx| SolutionStore::new(project.clone(), id, backend, cx));
                    subscriptions.push(cx.subscribe(
                        &store_entity,
                        |this, store, event: &SolutionStoreEvent, cx| {
                            match event {
                                SolutionStoreEvent::OperationFailed(message) => {
                                    this.operation_log.push(SharedString::from(message.clone()));
                                    this.show_log = true;
                                    this.active_operation = None;
                                    this.last_trashed = store.read(cx).can_restore_trashed();
                                }
                                SolutionStoreEvent::OperationApplied(steps) => {
                                    for step in steps {
                                        this.operation_log.push(SharedString::from(step.clone()));
                                    }
                                    this.active_operation = None;
                                    this.last_trashed = store.read(cx).can_restore_trashed();
                                    if let Some((path, sources)) = this.pending_restore.take() {
                                        this.restore_in_background(path, sources, cx);
                                    }
                                }
                                SolutionStoreEvent::SolutionLoaded
                                | SolutionStoreEvent::StateChanged => {
                                    this.rebuild_rows(cx);
                                    if matches!(event, SolutionStoreEvent::SolutionLoaded) {
                                        this.persist_selection(cx);
                                    }
                                }
                                SolutionStoreEvent::RoslynUnavailable => {}
                            }
                            cx.notify();
                        },
                    ));

                    let selection_key = selection_key(&root);
                    let this = cx.weak_entity();
                    cx.spawn_in(window, async move |_, cx| {
                        let kvp = cx.update(|_, cx| KeyValueStore::global(cx)).log_err();
                        let stored = match kvp {
                            Some(kvp) => {
                                cx.background_spawn(async move {
                                    kvp.read_kvp(&selection_key).log_err().flatten()
                                })
                                .await
                            }
                            None => None,
                        };
                        let candidates = cx
                            .background_spawn(async move { discover_solutions(&root) })
                            .await;
                        this.update_in(cx, |this, window, cx| {
                            this.set_candidates(candidates, stored, window, cx)
                        })
                        .ok();
                    })
                    .detach();

                    store_entity.update(cx, |store, cx| store.start_roslyn(cx));
                    store = Some(store_entity);
                }
                None => {
                    status_message = Some(
                        "The .NET solution backend has not been built for this editor.".into(),
                    );
                }
            }
        } else {
            status_message = Some("Open a local project to use Solution Explorer.".into());
        }

        let discovering = store.is_some();
        Self {
            workspace: workspace.weak_handle(),
            project,
            worktree_id,
            worktree_root,
            focus_handle: cx.focus_handle(),
            store,
            candidates: Vec::new(),
            rows: Vec::new(),
            expanded: HashSet::new(),
            selected: None,
            status_message,
            operation_log: Vec::new(),
            show_log: false,
            confirmation: None,
            form: None,
            context_menu: None,
            active_operation: None,
            pending_restore: None,
            last_trashed: false,
            debug_session: None,
            debug_subscription: None,
            active_terminal_task: None,
            discovering,
            stale_selection: false,
            scroll_handle: UniformListScrollHandle::new(),
            _subscriptions: subscriptions,
        }
    }

    fn set_candidates(
        &mut self,
        candidates: Vec<SolutionCandidate>,
        stored_selection: Option<String>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.candidates = candidates;
        self.discovering = false;

        let stored = stored_selection
            .as_deref()
            .and_then(PersistedSelection::decode);

        let remembered = stored.as_ref().and_then(|stored| {
            self.candidates
                .iter()
                .find(|candidate| candidate.path == stored.solution)
                .cloned()
                .map(|candidate| (candidate, stored.selection.clone()))
        });

        if let Some((candidate, selection)) = remembered {
            if let Some(store) = self.store.clone() {
                store.update(cx, |store, _| store.restore_selection(selection));
            }
            self.select_solution(candidate, cx);
        } else if let Some(candidate) = auto_select(&self.candidates).cloned() {
            self.select_solution(candidate, cx);
        } else if self.candidates.is_empty() && self.status_message.is_none() {
            self.status_message = Some("No .sln or .slnx file was found in this worktree.".into());
        }
        cx.notify();
    }

    fn select_solution(&mut self, candidate: SolutionCandidate, cx: &mut Context<Self>) {
        let Some(store) = self.store.clone() else {
            return;
        };
        self.status_message = None;
        self.expanded.clear();
        self.selected = None;
        self.stale_selection = false;
        self.persist_selection(cx);
        store.update(cx, |store, cx| {
            store.select_solution(candidate.path.clone(), cx)
        });
        cx.notify();
    }

    fn rebuild_rows(&mut self, cx: &App) {
        let Some(store) = self.store.as_ref() else {
            self.rows.clear();
            return;
        };
        let Some(snapshot) = store.read(cx).snapshot() else {
            self.rows.clear();
            return;
        };

        self.stale_selection = prune_panel_state(snapshot, &mut self.expanded, &mut self.selected);
        let settings = SolutionExplorerSettings::get_global(cx);
        let filter = RowFilter {
            show_project_references: settings.show_project_references,
            show_package_references: settings.show_package_references,
        };
        self.rows = visible_rows(snapshot, &self.expanded, filter);
    }

    fn activate_node(&mut self, id: NodeId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.rows.iter().find(|row| row.id == id).cloned() else {
            return;
        };

        self.selected = Some(id.clone());

        match activation_effect(&row) {
            Activation::Toggle => {
                if !self.expanded.remove(&id) {
                    self.expanded.insert(id.clone());
                }
                self.rebuild_rows(cx);
                cx.notify();
            }
            Activation::Open(path) => {
                if let Some(workspace) = self.workspace.upgrade() {
                    workspace.update(cx, |workspace, cx| {
                        workspace
                            .open_abs_path(path, OpenOptions::default(), window, cx)
                            .detach();
                    });
                }
            }
            Activation::None => {}
        }
    }

    fn selected_row_index(&self) -> Option<usize> {
        self.selected
            .as_ref()
            .and_then(|id| self.rows.iter().position(|row| &row.id == id))
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.rows.is_empty() {
            return;
        }
        let next = match self.selected_row_index() {
            Some(index) => {
                (index as isize + delta).clamp(0, (self.rows.len() - 1) as isize) as usize
            }
            None => {
                if delta >= 0 {
                    0
                } else {
                    self.rows.len() - 1
                }
            }
        };

        self.selected = Some(self.rows[next].id.clone());
        self.stale_selection = false;
        self.scroll_handle
            .scroll_to_item(next, ScrollStrategy::Center);
        cx.notify();
    }

    fn select_next(&mut self, _: &SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(1, cx);
    }

    fn select_previous(&mut self, _: &SelectPrevious, _: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(-1, cx);
    }

    fn expand_selected_entry(
        &mut self,
        _: &ExpandSelectedEntry,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.selected_row_index() else {
            return;
        };
        let row = self.rows[index].clone();
        if row.has_children && !row.is_expanded {
            self.expanded.insert(row.id);
            self.rebuild_rows(cx);
            cx.notify();
        }
    }

    fn collapse_selected_entry(
        &mut self,
        _: &CollapseSelectedEntry,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.selected_row_index() else {
            return;
        };
        let row = self.rows[index].clone();

        if row.is_expanded {
            self.expanded.remove(&row.id);
            self.rebuild_rows(cx);
            cx.notify();
            return;
        }

        if row.depth > 0 {
            if let Some(parent) = (0..index)
                .rev()
                .find(|parent| self.rows[*parent].depth + 1 == row.depth)
            {
                self.selected = Some(self.rows[parent].id.clone());
                self.scroll_handle
                    .scroll_to_item(parent, ScrollStrategy::Center);
                cx.notify();
            }
        }
    }

    fn open_selected_entry(
        &mut self,
        _: &OpenSelectedEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = self.selected.clone() {
            self.activate_node(id, window, cx);
        }
    }

    fn reveal_active_file(
        &mut self,
        _: &RevealActiveFile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        let Some(item) = workspace.read(cx).active_item(cx) else {
            return;
        };
        let Some(project_path) = item.project_path(cx) else {
            self.status_message = Some("The active item is not a file in this project.".into());
            cx.notify();
            return;
        };
        let Some(absolute_path) = self.project.read(cx).absolute_path(&project_path, cx) else {
            self.status_message = Some("The active file has no path on disk.".into());
            cx.notify();
            return;
        };

        let Some(store) = self.store.as_ref() else {
            return;
        };
        let Some(snapshot) = store.read(cx).snapshot() else {
            return;
        };
        let Some(node) = snapshot.document_at_path(&absolute_path) else {
            self.status_message =
                Some("The active file is not part of the selected solution.".into());
            cx.notify();
            return;
        };

        let id = node.id.clone();
        if let Some(ancestors) = snapshot.ancestors_of(&id) {
            for ancestor in ancestors {
                self.expanded.insert(ancestor);
            }
        }
        self.selected = Some(id.clone());
        self.stale_selection = false;
        self.rebuild_rows(cx);
        if let Some(index) = self.rows.iter().position(|row| row.id == id) {
            self.scroll_handle
                .scroll_to_item(index, ScrollStrategy::Center);
        }
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn persist_selection(&self, cx: &mut Context<Self>) {
        let Some(root) = self.worktree_root.as_ref() else {
            return;
        };
        let Some(store) = self.store.as_ref() else {
            return;
        };
        let store = store.read(cx);
        let Some(solution) = store.selected_solution() else {
            return;
        };
        let persisted = PersistedSelection {
            solution: solution.to_path_buf(),
            selection: store.selection().clone(),
        };
        let Ok(value) = serde_json::to_string(&persisted) else {
            return;
        };

        let kvp = KeyValueStore::global(cx);
        let key = selection_key(root);
        cx.background_spawn(async move {
            kvp.write_kvp(key, value).await.log_err();
        })
        .detach();
    }

    fn snapshot(&self, cx: &App) -> Option<Arc<SolutionSnapshot>> {
        self.store.as_ref()?.read(cx).snapshot().cloned()
    }

    fn selected_node(&self, cx: &App) -> Option<SolutionNode> {
        let snapshot = self.snapshot(cx)?;
        let id = self.selected.as_ref()?;
        snapshot.node(id).cloned()
    }

    fn project_for_node<'a>(
        snapshot: &'a SolutionSnapshot,
        id: &NodeId,
    ) -> Option<&'a SolutionNode> {
        if let Some(node) = snapshot.node(id) {
            if node.kind == NodeKind::Project {
                return Some(node);
            }
        }
        snapshot
            .ancestors_of(id)?
            .into_iter()
            .chain(std::iter::once(id.clone()))
            .filter_map(|id| snapshot.node(&id))
            .find(|node| node.kind == NodeKind::Project)
    }

    fn parent_path(node: &SolutionNode) -> Option<PathBuf> {
        match node.kind {
            NodeKind::Project => node
                .physical_path
                .as_deref()
                .and_then(Path::parent)
                .map(Path::to_path_buf),
            NodeKind::Folder | NodeKind::SolutionFolder | NodeKind::Document => {
                node.physical_path.clone().map(|path| {
                    if node.kind == NodeKind::Document {
                        path.parent().map(Path::to_path_buf).unwrap_or(path)
                    } else {
                        path
                    }
                })
            }
            _ => node.physical_path.clone(),
        }
    }

    fn mark_active(&mut self, label: impl Into<SharedString>) {
        self.active_operation = Some(label.into());
    }

    fn dispatch_operation(&mut self, operation: Operation, cx: &mut Context<Self>) {
        let Some(store) = self.store.clone() else {
            return;
        };
        self.mark_active(format!("Applying {}", operation.wire_name()));
        let result = store.update(cx, |store, cx| store.apply_file_operation(operation, cx));
        if !result {
            self.active_operation = None;
        }
        cx.notify();
    }

    fn restore_in_background(
        &mut self,
        path: PathBuf,
        sources: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(store) = self.store.clone() else {
            return;
        };
        self.mark_active("Restoring dependencies");
        if !store.update(cx, |store, cx| {
            store.restore_with_sources(Some(path), sources, cx)
        }) {
            self.active_operation = None;
        }
        cx.notify();
    }

    fn open_form(&mut self, form: Form, cx: &mut Context<Self>) {
        self.form = Some(form);
        self.context_menu = None;
        self.confirmation = None;
        cx.notify();
    }

    fn close_form(&mut self, cx: &mut Context<Self>) {
        self.form = None;
        cx.notify();
    }

    fn request_confirmation(
        &mut self,
        title: impl Into<SharedString>,
        paths: Vec<PathBuf>,
        hint: Option<SharedString>,
        operation: Operation,
        cx: &mut Context<Self>,
    ) {
        self.confirmation = Some(Confirmation {
            title: title.into(),
            paths,
            hint,
            operation,
        });
        self.form = None;
        self.context_menu = None;
        cx.notify();
    }

    pub fn cancel_confirmation(&mut self, cx: &mut Context<Self>) {
        self.confirmation = None;
        cx.notify();
    }

    pub fn confirm(&mut self, cx: &mut Context<Self>) {
        let Some(confirmation) = self.confirmation.take() else {
            return;
        };
        self.dispatch_operation(confirmation.operation, cx);
    }

    fn is_dirty(&self, path: &Path, cx: &App) -> bool {
        let Some(project_path) = self
            .project
            .read(cx)
            .project_path_for_absolute_path(path, cx)
        else {
            return false;
        };
        self.project
            .read(cx)
            .dirty_buffers(cx)
            .any(|dirty| dirty == project_path)
    }

    fn form_text(form: &Form, index: usize, cx: &App) -> String {
        form.fields
            .get(index)
            .map(|field| field.input.read(cx).text(cx))
            .unwrap_or_default()
    }

    fn submit_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.form.take() else {
            return;
        };
        let _ = window;
        let root = self.worktree_root.clone().unwrap_or_default();
        let snapshot = self.snapshot(cx);
        let choice = form
            .choices
            .get(form.selected_choice)
            .map(ToString::to_string)
            .unwrap_or_default();

        let operation = match &form.action {
            FormAction::CreateProject { template } => {
                let template = if choice.is_empty() {
                    template.clone()
                } else {
                    choice
                };
                let name = Self::form_text(&form, 0, cx);
                let location = Self::form_text(&form, 1, cx);
                let folder = Self::form_text(&form, 2, cx);
                if name.trim().is_empty() {
                    self.status_message = Some("A project name is required.".into());
                    cx.notify();
                    return;
                }
                let location = if location.trim().is_empty() {
                    name.clone()
                } else {
                    location
                };
                Some(Operation::CreateProject {
                    template,
                    name,
                    location: if Path::new(&location).is_absolute() {
                        PathBuf::from(location)
                    } else {
                        root.join(location)
                    },
                    logical_path: (!folder.trim().is_empty()).then_some(folder),
                })
            }
            FormAction::AddProject => {
                let path = PathBuf::from(Self::form_text(&form, 0, cx));
                let folder = Self::form_text(&form, 1, cx);
                Some(Operation::AddProject {
                    project_path: path.to_string_lossy().into_owned(),
                    logical_path: (!folder.trim().is_empty()).then_some(folder),
                })
            }
            FormAction::RenameProject {
                project_path,
                project_id: _,
            } => {
                let name = Self::form_text(&form, 0, cx);
                Some(Operation::RenameProject {
                    project_path: project_path.clone(),
                    new_name: name,
                })
            }
            FormAction::CreateSolutionFolder { parent } => Some(Operation::CreateSolutionFolder {
                name: Self::form_text(&form, 0, cx),
                parent: parent.clone(),
            }),
            FormAction::RenameConfiguration => Some(Operation::RenameConfiguration {
                from: choice,
                name: Self::form_text(&form, 0, cx),
            }),
            FormAction::RenamePlatform => Some(Operation::RenamePlatform {
                from: choice,
                name: Self::form_text(&form, 0, cx),
            }),
            FormAction::AddSolutionItem { logical_path } => Some(Operation::AddSolutionItem {
                logical_path: logical_path.clone(),
                item_path: Self::form_text(&form, 0, cx),
            }),
            FormAction::RemoveSolutionItem { logical_path } => {
                Some(Operation::RemoveSolutionItem {
                    logical_path: logical_path.clone(),
                    item_path: Self::form_text(&form, 0, cx),
                })
            }
            FormAction::RenameSolutionFolder { logical_path } => {
                Some(Operation::RenameSolutionFolder {
                    logical_path: logical_path.clone(),
                    new_name: Self::form_text(&form, 0, cx),
                })
            }
            FormAction::CreateFile {
                parent_path,
                project_path,
                is_directory,
            } => {
                let name = Self::form_text(&form, 0, cx);
                let path = parent_path.join(&name);
                let parent = self.selected.clone().unwrap_or_else(|| NodeId::new(""));
                Some(if *is_directory {
                    Operation::CreateFolder {
                        parent,
                        path,
                        name,
                        project_path: project_path.clone(),
                    }
                } else {
                    Operation::CreateFile {
                        parent,
                        path,
                        name,
                        project_path: project_path.clone(),
                    }
                })
            }
            FormAction::RenameFile {
                from,
                project_path,
                is_directory: _,
            } => {
                let name = Self::form_text(&form, 0, cx);
                let to = from
                    .parent()
                    .map(|parent| parent.join(&name))
                    .unwrap_or_else(|| PathBuf::from(&name));
                Some(Operation::RenameNode {
                    target: self.selected.clone().unwrap_or_else(|| NodeId::new("")),
                    from: from.clone(),
                    to,
                    project_path: project_path.clone(),
                })
            }
            FormAction::MoveFile {
                from,
                source_project,
                project_id,
            } => {
                let destination = Self::form_text(&form, 0, cx);
                let to = PathBuf::from(destination);
                let (destination_id, target_project) = snapshot
                    .as_ref()
                    .and_then(|snapshot| {
                        snapshot
                            .solution_folders
                            .iter()
                            .flat_map(SolutionNode::descendants)
                            .filter(|candidate| candidate.kind == NodeKind::Project)
                            .chain(snapshot.projects.iter())
                            .nth(form.selected_choice)
                            .map(|project| {
                                (
                                    project.id.clone(),
                                    project
                                        .physical_path
                                        .as_deref()
                                        .map(|path| path.to_string_lossy().into_owned())
                                        .unwrap_or_default(),
                                )
                            })
                    })
                    .unwrap_or_else(|| (project_id.clone(), source_project.clone()));
                let logical_path = to
                    .file_name()
                    .and_then(|name| name.to_str())
                    .map(str::to_string);
                Some(Operation::MoveNode {
                    target: self.selected.clone().unwrap_or_else(|| NodeId::new("")),
                    destination: destination_id,
                    from: from.clone(),
                    to,
                    source_project: source_project.clone(),
                    target_project,
                    logical_path,
                })
            }
            FormAction::AddProjectReference {
                project_id,
                project_path,
            } => {
                let target = snapshot.as_ref().and_then(|snapshot| {
                    snapshot
                        .solution_folders
                        .iter()
                        .flat_map(SolutionNode::descendants)
                        .filter(|candidate| candidate.kind == NodeKind::Project)
                        .chain(snapshot.projects.iter())
                        .filter(|project| &project.id != project_id)
                        .nth(form.selected_choice)
                        .cloned()
                });
                target.map(|target| Operation::AddProjectReference {
                    project: project_id.clone(),
                    referenced: target.id.clone(),
                    project_path: project_path.clone(),
                    target_path: target
                        .physical_path
                        .as_deref()
                        .unwrap_or(Path::new(""))
                        .to_string_lossy()
                        .into_owned(),
                })
            }
            FormAction::AddPackage {
                project_id,
                project_path,
            } => {
                let package = Self::form_text(&form, 0, cx);
                let typed_version = Self::form_text(&form, 1, cx);
                let version = if typed_version.trim().is_empty() {
                    choice
                } else {
                    typed_version
                };
                let source = Self::form_text(&form, 2, cx);
                let sources = if source.trim().is_empty() {
                    Vec::new()
                } else {
                    vec![source.clone()]
                };
                self.pending_restore = Some((PathBuf::from(project_path), sources));
                Some(Operation::AddPackage {
                    project: project_id.clone(),
                    project_path: project_path.clone(),
                    package,
                    version: (!version.trim().is_empty()).then_some(version),
                    source: (!source.trim().is_empty()).then_some(source),
                })
            }
            FormAction::UpdatePackage {
                project_id,
                project_path,
                package,
            } => {
                let version = Self::form_text(&form, 0, cx);
                self.pending_restore = Some((PathBuf::from(project_path), Vec::new()));
                Some(Operation::AddPackage {
                    project: project_id.clone(),
                    project_path: project_path.clone(),
                    package: package.clone(),
                    version: (!version.trim().is_empty()).then_some(version),
                    source: None,
                })
            }
            FormAction::CreateConfiguration => Some(Operation::CreateConfiguration {
                name: Self::form_text(&form, 0, cx),
                copy_from: (!choice.is_empty()).then_some(choice),
            }),
            FormAction::CreatePlatform => Some(Operation::CreatePlatform {
                name: Self::form_text(&form, 0, cx),
                copy_from: (!choice.is_empty()).then_some(choice),
            }),
            FormAction::DeleteConfiguration => {
                Some(Operation::DeleteConfiguration { name: choice })
            }
            FormAction::DeletePlatform => Some(Operation::DeletePlatform { name: choice }),
            FormAction::MoveProject {
                project_id: _,
                project_path,
            } => Some(Operation::MoveProjectToFolder {
                project_path: project_path.clone(),
                logical_path: (choice != "(solution root)").then_some(choice),
            }),
            FormAction::DeleteSelected => {
                self.delete_selected(cx);
                None
            }
            FormAction::NewFile | FormAction::NewFolder => None,
            FormAction::BatchPackage => {
                let package = Self::form_text(&form, 0, cx);
                let version = Self::form_text(&form, 1, cx);
                let Some(snapshot) = snapshot.as_ref() else {
                    return;
                };
                let mut operations = Vec::new();
                for project in snapshot
                    .solution_folders
                    .iter()
                    .flat_map(SolutionNode::descendants)
                    .filter(|node| node.kind == NodeKind::Project)
                    .chain(snapshot.projects.iter())
                {
                    let Some(path) = project.physical_path.as_deref() else {
                        continue;
                    };
                    operations.push((
                        project.name.clone(),
                        Operation::AddPackage {
                            project: project.id.clone(),
                            project_path: path.to_string_lossy().into_owned(),
                            package: package.clone(),
                            version: (!version.trim().is_empty()).then(|| version.clone()),
                            source: None,
                        },
                    ));
                }
                drop(form);
                if let Some(store) = self.store.clone() {
                    self.mark_active(format!("Updating {package} in all projects"));
                    if !store.update(cx, |store, cx| store.apply_operation_batch(operations, cx)) {
                        self.active_operation = None;
                    }
                    self.pending_restore = self.store.as_ref().and_then(|store| {
                        store
                            .read(cx)
                            .selected_solution()
                            .map(|path| (path.to_path_buf(), Vec::new()))
                    });
                }
                None
            }
            FormAction::SetStartup(id) => {
                self.set_startup_project(Some(id.clone()), cx);
                None
            }
            FormAction::SearchPackages {
                project_id,
                project_path,
            } => {
                let query = Self::form_text(&form, 0, cx);
                self.search_packages(query, project_id.clone(), project_path.clone(), cx);
                None
            }
            FormAction::ChoosePackage {
                project_id,
                project_path,
            } => {
                if !choice.is_empty() {
                    self.load_package_versions(
                        choice,
                        project_id.clone(),
                        project_path.clone(),
                        cx,
                    );
                }
                None
            }
            FormAction::AddPackageVersion {
                project_id,
                project_path,
                package,
            } => {
                self.pending_restore = Some((PathBuf::from(project_path), Vec::new()));
                Some(Operation::AddPackage {
                    project: project_id.clone(),
                    project_path: project_path.clone(),
                    package: package.clone(),
                    version: (!choice.is_empty()).then_some(choice),
                    source: None,
                })
            }
            FormAction::SelectConfiguration => {
                let value = (!choice.is_empty()).then_some(choice);
                self.set_configuration(value, cx);
                None
            }
            FormAction::SelectPlatform => {
                let value = (!choice.is_empty()).then_some(choice);
                self.set_platform(value, cx);
                None
            }
            FormAction::SelectTargetFramework => {
                let value = (!choice.is_empty()).then_some(choice);
                self.set_target_framework(value, cx);
                None
            }
        };

        if let Some(operation) = operation {
            self.dispatch_operation(operation, cx);
        }
        cx.notify();
    }

    fn open_create_project_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let default_name = "NewProject".to_string();
        let mut fields = Vec::new();
        fields.push(FormField {
            label: "Name".into(),
            input: new_input(window, cx, "Project name", &default_name),
        });
        fields.push(FormField {
            label: "Location".into(),
            input: new_input(window, cx, "Relative to the solution", &default_name),
        });
        let selected_folder = self
            .selected_node(cx)
            .filter(|node| node.kind == NodeKind::SolutionFolder)
            .and_then(|node| node.logical_path)
            .unwrap_or_default();
        fields.push(FormField {
            label: "Solution folder".into(),
            input: new_input(window, cx, "Optional solution folder", &selected_folder),
        });
        self.open_form(
            Form {
                title: "Create project".into(),
                fields,
                choices: vec![
                    "classlib".into(),
                    "console".into(),
                    "webapi".into(),
                    "xunit".into(),
                ],
                selected_choice: 1,
                action: FormAction::CreateProject {
                    template: "console".into(),
                },
            },
            cx,
        );
    }

    fn open_add_project_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.worktree_root.clone().unwrap_or_default();
        let fields = vec![
            FormField {
                label: "Project file".into(),
                input: new_input(
                    window,
                    cx,
                    "Path to a .csproj",
                    &root.join("App/App.csproj").display().to_string(),
                ),
            },
            FormField {
                label: "Solution folder".into(),
                input: new_input(window, cx, "Optional solution folder", ""),
            },
        ];
        self.open_form(
            Form {
                title: "Add existing project".into(),
                fields,
                choices: Vec::new(),
                selected_choice: 0,
                action: FormAction::AddProject,
            },
            cx,
        );
    }

    fn open_new_folder_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let parent = self
            .selected_node(cx)
            .filter(|node| node.kind == NodeKind::SolutionFolder)
            .and_then(|node| node.logical_path);
        self.open_form(
            Form {
                title: "New solution folder".into(),
                fields: vec![FormField {
                    label: "Name".into(),
                    input: new_input(window, cx, "Solution folder name", "NewFolder"),
                }],
                choices: Vec::new(),
                selected_choice: 0,
                action: FormAction::CreateSolutionFolder { parent },
            },
            cx,
        );
    }

    fn open_file_form(&mut self, is_directory: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(snapshot) = self.snapshot(cx) else {
            return;
        };
        let Some(selected) = self.selected_node(cx) else {
            self.status_message = Some("Select a project or folder first.".into());
            cx.notify();
            return;
        };
        let Some(project) = Self::project_for_node(&snapshot, &selected.id).cloned() else {
            self.status_message = Some("The selected node is not inside a project.".into());
            cx.notify();
            return;
        };
        let Some(project_path) = project
            .physical_path
            .as_deref()
            .map(|path| path.to_string_lossy().into_owned())
        else {
            return;
        };
        let Some(parent_path) = Self::parent_path(&selected) else {
            return;
        };
        let action = FormAction::CreateFile {
            parent_path,
            project_path,
            is_directory,
        };
        self.open_form(
            Form {
                title: if is_directory {
                    "New folder".into()
                } else {
                    "New file".into()
                },
                fields: vec![FormField {
                    label: "Name".into(),
                    input: new_input(
                        window,
                        cx,
                        if is_directory {
                            "Folder name"
                        } else {
                            "File name"
                        },
                        if is_directory {
                            "NewFolder"
                        } else {
                            "NewFile.cs"
                        },
                    ),
                }],
                choices: Vec::new(),
                selected_choice: 0,
                action,
            },
            cx,
        );
    }

    fn open_rename_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(snapshot) = self.snapshot(cx) else {
            return;
        };
        let Some(selected) = self.selected_node(cx) else {
            return;
        };
        match selected.kind {
            NodeKind::SolutionFolder => {
                let Some(logical) = selected.logical_path else {
                    return;
                };
                self.open_form(
                    Form {
                        title: "Rename solution folder".into(),
                        fields: vec![FormField {
                            label: "Name".into(),
                            input: new_input(window, cx, "New name", &selected.name),
                        }],
                        choices: Vec::new(),
                        selected_choice: 0,
                        action: FormAction::RenameSolutionFolder {
                            logical_path: logical,
                        },
                    },
                    cx,
                );
            }
            NodeKind::Project => {
                let Some(path) = selected.physical_path.as_deref() else {
                    return;
                };
                self.open_form(
                    Form {
                        title: "Rename project".into(),
                        fields: vec![FormField {
                            label: "New name".into(),
                            input: new_input(window, cx, "Project name", &selected.name),
                        }],
                        choices: Vec::new(),
                        selected_choice: 0,
                        action: FormAction::RenameProject {
                            project_path: path.to_string_lossy().into_owned(),
                            project_id: selected.id.clone(),
                        },
                    },
                    cx,
                );
            }
            NodeKind::Document | NodeKind::Folder => {
                let Some(path) = selected.physical_path.clone() else {
                    return;
                };
                let Some(project) = Self::project_for_node(&snapshot, &selected.id).cloned() else {
                    return;
                };
                let Some(project_path) = project
                    .physical_path
                    .as_deref()
                    .map(|path| path.to_string_lossy().into_owned())
                else {
                    return;
                };
                self.open_form(
                    Form {
                        title: "Rename".into(),
                        fields: vec![FormField {
                            label: "New name".into(),
                            input: new_input(window, cx, "New name", &selected.name),
                        }],
                        choices: Vec::new(),
                        selected_choice: 0,
                        action: FormAction::RenameFile {
                            from: path,
                            project_path,
                            is_directory: selected.kind == NodeKind::Folder,
                        },
                    },
                    cx,
                );
            }
            _ => {}
        }
    }

    fn open_reference_form(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(snapshot) = self.snapshot(cx) else {
            return;
        };
        let Some(selected) = self.selected_node(cx) else {
            return;
        };
        let Some(project) = Self::project_for_node(&snapshot, &selected.id).cloned() else {
            return;
        };
        let Some(project_path) = project
            .physical_path
            .as_deref()
            .map(|path| path.to_string_lossy().into_owned())
        else {
            return;
        };
        let choices = snapshot
            .solution_folders
            .iter()
            .flat_map(SolutionNode::descendants)
            .filter(|candidate| candidate.kind == NodeKind::Project)
            .chain(snapshot.projects.iter())
            .filter(|candidate| candidate.id != project.id)
            .map(|candidate| SharedString::from(candidate.name.clone()))
            .collect::<Vec<_>>();
        if choices.is_empty() {
            self.status_message = Some("The solution has no other projects to reference.".into());
            cx.notify();
            return;
        }
        self.open_form(
            Form {
                title: "Add project reference".into(),
                fields: Vec::new(),
                choices,
                selected_choice: 0,
                action: FormAction::AddProjectReference {
                    project_id: project.id,
                    project_path,
                },
            },
            cx,
        );
    }

    fn search_packages(
        &mut self,
        query: String,
        project_id: NodeId,
        project_path: String,
        cx: &mut Context<Self>,
    ) {
        let Some(store) = self.store.clone() else {
            return;
        };
        let backend = store.read(cx).backend();
        self.active_operation = Some("Searching NuGet".into());
        cx.spawn(async move |this, cx| {
            let result = backend.search_packages(&query, false).await;
            let _ = this.update(cx, |this, cx| {
                this.active_operation = None;
                match result {
                    Ok(value) => {
                        let choices = value
                            .as_array()
                            .map(|results| {
                                results
                                    .iter()
                                    .filter_map(|result| {
                                        let id = result.get("id")?.as_str()?;
                                        let version = result
                                            .get("latestVersion")
                                            .and_then(|value| value.as_str())
                                            .unwrap_or("");
                                        Some(SharedString::from(format!("{id} {version}")))
                                    })
                                    .collect::<Vec<_>>()
                            })
                            .unwrap_or_default();
                        if choices.is_empty() {
                            this.status_message = Some("No packages matched the query.".into());
                        } else {
                            this.form = Some(Form {
                                title: "Choose a package".into(),
                                fields: Vec::new(),
                                choices,
                                selected_choice: 0,
                                action: FormAction::ChoosePackage {
                                    project_id,
                                    project_path,
                                },
                            });
                        }
                    }
                    Err(error) => {
                        this.operation_log
                            .push(SharedString::from(format!("NuGet search failed: {error}")));
                        this.show_log = true;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn load_package_versions(
        &mut self,
        choice: String,
        project_id: NodeId,
        project_path: String,
        cx: &mut Context<Self>,
    ) {
        let package = choice
            .split_whitespace()
            .next()
            .unwrap_or(&choice)
            .to_string();
        let Some(store) = self.store.clone() else {
            return;
        };
        let backend = store.read(cx).backend();
        self.active_operation = Some("Loading package versions".into());
        cx.spawn(async move |this, cx| {
            let result = backend.package_versions(&package, false).await;
            let _ = this.update(cx, |this, cx| {
                this.active_operation = None;
                let versions = result
                    .ok()
                    .and_then(|value| value.get("versions").cloned())
                    .and_then(|value| value.as_array().cloned())
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|value| value.as_str().map(SharedString::from))
                    .collect::<Vec<_>>();
                let version = versions
                    .first()
                    .map(ToString::to_string)
                    .unwrap_or_default();
                this.form = Some(Form {
                    title: format!("Add {package} ({version})").into(),
                    fields: Vec::new(),
                    choices: versions,
                    selected_choice: 0,
                    action: FormAction::AddPackageVersion {
                        project_id,
                        project_path,
                        package,
                    },
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn open_package_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(snapshot) = self.snapshot(cx) else {
            return;
        };
        let Some(selected) = self.selected_node(cx) else {
            return;
        };
        let Some(project) = Self::project_for_node(&snapshot, &selected.id).cloned() else {
            return;
        };
        let Some(project_path) = project
            .physical_path
            .as_deref()
            .map(|path| path.to_string_lossy().into_owned())
        else {
            return;
        };
        self.open_form(
            Form {
                title: "Add or update a NuGet package".into(),
                fields: vec![
                    FormField {
                        label: "Package".into(),
                        input: new_input(window, cx, "Package id", "Newtonsoft.Json"),
                    },
                    FormField {
                        label: "Version".into(),
                        input: new_input(window, cx, "Optional version", ""),
                    },
                    FormField {
                        label: "Source".into(),
                        input: new_input(window, cx, "Optional NuGet source", ""),
                    },
                ],
                choices: Vec::new(),
                selected_choice: 0,
                action: FormAction::AddPackage {
                    project_id: project.id,
                    project_path,
                },
            },
            cx,
        );
    }

    fn open_configuration_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(snapshot) = self.snapshot(cx) else {
            return;
        };
        self.open_form(
            Form {
                title: "Create configuration".into(),
                fields: vec![FormField {
                    label: "Name".into(),
                    input: new_input(window, cx, "Configuration name", "Staging"),
                }],
                choices: snapshot
                    .configurations
                    .iter()
                    .map(|value| SharedString::from(value.clone()))
                    .collect(),
                selected_choice: 0,
                action: FormAction::CreateConfiguration,
            },
            cx,
        );
    }

    fn open_platform_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(snapshot) = self.snapshot(cx) else {
            return;
        };
        self.open_form(
            Form {
                title: "Create platform".into(),
                fields: vec![FormField {
                    label: "Name".into(),
                    input: new_input(window, cx, "Platform name", "ARM64"),
                }],
                choices: snapshot
                    .platforms
                    .iter()
                    .map(|value| SharedString::from(value.clone()))
                    .collect(),
                selected_choice: 0,
                action: FormAction::CreatePlatform,
            },
            cx,
        );
    }

    fn open_rename_configuration_form(
        &mut self,
        is_platform: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(snapshot) = self.snapshot(cx) else {
            return;
        };
        let values = if is_platform {
            snapshot.platforms.clone()
        } else {
            snapshot.configurations.clone()
        };
        self.open_form(
            Form {
                title: if is_platform {
                    "Rename platform".into()
                } else {
                    "Rename configuration".into()
                },
                fields: vec![FormField {
                    label: "New name".into(),
                    input: new_input(window, cx, "New name", ""),
                }],
                choices: values
                    .iter()
                    .map(|value| SharedString::from(value.clone()))
                    .collect(),
                selected_choice: 0,
                action: if is_platform {
                    FormAction::RenamePlatform
                } else {
                    FormAction::RenameConfiguration
                },
            },
            cx,
        );
    }

    fn open_solution_item_form(
        &mut self,
        logical_path: String,
        remove: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_form(
            Form {
                title: if remove {
                    "Remove solution item".into()
                } else {
                    "Add solution item".into()
                },
                fields: vec![FormField {
                    label: "Item path".into(),
                    input: new_input(
                        window,
                        cx,
                        "Path relative to the solution",
                        "docs/README.md",
                    ),
                }],
                choices: Vec::new(),
                selected_choice: 0,
                action: if remove {
                    FormAction::RemoveSolutionItem { logical_path }
                } else {
                    FormAction::AddSolutionItem { logical_path }
                },
            },
            cx,
        );
    }

    fn open_delete_configuration_form(&mut self, is_platform: bool, cx: &mut Context<Self>) {
        let Some(snapshot) = self.snapshot(cx) else {
            return;
        };
        let values = if is_platform {
            snapshot.platforms.clone()
        } else {
            snapshot.configurations.clone()
        };
        self.form = Some(Form {
            title: if is_platform {
                "Delete platform".into()
            } else {
                "Delete configuration".into()
            },
            fields: Vec::new(),
            choices: values
                .iter()
                .map(|value| SharedString::from(value.clone()))
                .collect(),
            selected_choice: 0,
            action: if is_platform {
                FormAction::DeletePlatform
            } else {
                FormAction::DeleteConfiguration
            },
        });
        self.context_menu = None;
        cx.notify();
    }

    fn open_move_project_form(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(snapshot) = self.snapshot(cx) else {
            return;
        };
        let Some(selected) = self.selected_node(cx) else {
            return;
        };
        let Some(project) = Self::project_for_node(&snapshot, &selected.id).cloned() else {
            return;
        };
        let Some(project_path) = project
            .physical_path
            .as_deref()
            .map(|path| path.to_string_lossy().into_owned())
        else {
            return;
        };
        let mut choices = vec![SharedString::from("(solution root)")];
        choices.extend(
            snapshot
                .solution_folders
                .iter()
                .flat_map(SolutionNode::descendants)
                .filter_map(|folder| folder.logical_path.clone())
                .map(SharedString::from),
        );
        self.open_form(
            Form {
                title: "Move project to solution folder".into(),
                fields: Vec::new(),
                choices,
                selected_choice: 0,
                action: FormAction::MoveProject {
                    project_id: project.id,
                    project_path,
                },
            },
            cx,
        );
    }

    fn delete_selected(&mut self, cx: &mut Context<Self>) {
        let Some(snapshot) = self.snapshot(cx) else {
            return;
        };
        let Some(selected) = self.selected_node(cx) else {
            return;
        };
        match selected.kind {
            NodeKind::Project => {
                let Some(path) = selected.physical_path.as_deref() else {
                    return;
                };
                self.request_confirmation(
                    "Remove project from the solution",
                    vec![path.to_path_buf()],
                    Some("Project files stay on disk; only the solution entry is removed.".into()),
                    Operation::RemoveProject {
                        project_path: path.to_string_lossy().into_owned(),
                    },
                    cx,
                );
            }
            NodeKind::SolutionFolder => {
                let Some(logical) = selected.logical_path else {
                    return;
                };
                self.request_confirmation(
                    "Delete solution folder",
                    vec![PathBuf::from(logical.clone())],
                    Some(
                        "Projects and nested folders are removed from the solution, not from disk."
                            .into(),
                    ),
                    Operation::DeleteSolutionFolder {
                        logical_path: logical,
                        force: true,
                    },
                    cx,
                );
            }
            NodeKind::Document | NodeKind::Folder => {
                let Some(path) = selected.physical_path.clone() else {
                    return;
                };
                let Some(project) = Self::project_for_node(&snapshot, &selected.id).cloned() else {
                    return;
                };
                let Some(project_path) = project
                    .physical_path
                    .as_deref()
                    .map(|path| path.to_string_lossy().into_owned())
                else {
                    return;
                };
                let dirty = self.is_dirty(&path, cx);
                self.request_confirmation(
                    "Move to the system trash",
                    vec![path.clone()],
                    dirty.then_some("The file has unsaved changes in an open buffer.".into()),
                    Operation::DeleteNode {
                        target: selected.id,
                        path,
                        project_path,
                    },
                    cx,
                );
            }
            NodeKind::ProjectReference => {
                let Some(project) = Self::project_for_node(&snapshot, &selected.id).cloned() else {
                    return;
                };
                let Some(target) = selected.physical_path else {
                    return;
                };
                let Some(project_path) = project
                    .physical_path
                    .as_deref()
                    .map(|path| path.to_string_lossy().into_owned())
                else {
                    return;
                };
                let referenced = snapshot
                    .all_projects()
                    .find(|candidate| candidate.physical_path.as_ref() == Some(&target))
                    .map(|candidate| candidate.id.clone())
                    .unwrap_or_else(|| NodeId::new(""));
                self.request_confirmation(
                    "Remove project reference",
                    vec![target.clone()],
                    None,
                    Operation::RemoveProjectReference {
                        project: project.id,
                        referenced,
                        project_path,
                        target_path: target.to_string_lossy().into_owned(),
                    },
                    cx,
                );
            }
            NodeKind::PackageReference => {
                let Some(project) = Self::project_for_node(&snapshot, &selected.id).cloned() else {
                    return;
                };
                let Some(project_path) = project
                    .physical_path
                    .as_deref()
                    .map(|path| path.to_string_lossy().into_owned())
                else {
                    return;
                };
                self.request_confirmation(
                    format!("Remove package {}", selected.name),
                    vec![PathBuf::from(project_path.clone())],
                    None,
                    Operation::RemovePackage {
                        project: project.id,
                        project_path,
                        package: selected.name,
                    },
                    cx,
                );
            }
            _ => {}
        }
    }

    fn open_context_menu(
        &mut self,
        id: NodeId,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected = Some(id.clone());
        let Some(snapshot) = self.snapshot(cx) else {
            return;
        };
        let Some(node) = snapshot.node(&id) else {
            return;
        };
        let mut items: Vec<(SharedString, FormAction)> = Vec::new();
        match node.kind {
            NodeKind::SolutionFolder => {
                items.push((
                    "New project".into(),
                    FormAction::CreateProject {
                        template: "console".into(),
                    },
                ));
                items.push((
                    "New folder".into(),
                    FormAction::CreateSolutionFolder {
                        parent: node.logical_path.clone(),
                    },
                ));
                if let Some(logical) = node.logical_path.clone() {
                    items.push((
                        "Rename".into(),
                        FormAction::RenameSolutionFolder {
                            logical_path: logical.clone(),
                        },
                    ));
                    items.push((
                        "Add solution item".into(),
                        FormAction::AddSolutionItem {
                            logical_path: logical.clone(),
                        },
                    ));
                    items.push((
                        "Remove solution item".into(),
                        FormAction::RemoveSolutionItem {
                            logical_path: logical,
                        },
                    ));
                }
            }
            NodeKind::Project => {
                items.push(("New file".into(), FormAction::NewFile));
                items.push(("New folder".into(), FormAction::NewFolder));
                if let Some(project_path) = node
                    .physical_path
                    .as_deref()
                    .map(|path| path.to_string_lossy().into_owned())
                {
                    items.push((
                        "Rename project".into(),
                        FormAction::RenameProject {
                            project_path,
                            project_id: node.id.clone(),
                        },
                    ));
                }
                items.push((
                    "Add reference".into(),
                    FormAction::AddProjectReference {
                        project_id: node.id.clone(),
                        project_path: node
                            .physical_path
                            .as_deref()
                            .map(|path| path.to_string_lossy().into_owned())
                            .unwrap_or_default(),
                    },
                ));
                items.push((
                    "Add package".into(),
                    FormAction::AddPackage {
                        project_id: node.id.clone(),
                        project_path: node
                            .physical_path
                            .as_deref()
                            .map(|path| path.to_string_lossy().into_owned())
                            .unwrap_or_default(),
                    },
                ));
                items.push((
                    "Update package in all projects".into(),
                    FormAction::BatchPackage,
                ));
                items.push((
                    "Search NuGet".into(),
                    FormAction::SearchPackages {
                        project_id: node.id.clone(),
                        project_path: node
                            .physical_path
                            .as_deref()
                            .map(|path| path.to_string_lossy().into_owned())
                            .unwrap_or_default(),
                    },
                ));
                if let Some(project_path) = node
                    .physical_path
                    .as_deref()
                    .map(|path| path.to_string_lossy().into_owned())
                {
                    items.push((
                        "Move to solution folder".into(),
                        FormAction::MoveProject {
                            project_id: node.id.clone(),
                            project_path,
                        },
                    ));
                }
                items.push((
                    "Set as startup project".into(),
                    FormAction::SetStartup(node.id.clone()),
                ));
                if let Some(snapshot) = self.snapshot(cx) {
                    items.push((
                        "Select configuration".into(),
                        FormAction::SelectConfiguration,
                    ));
                    items.push(("Select platform".into(), FormAction::SelectPlatform));
                    let frameworks = snapshot
                        .launch_targets
                        .iter()
                        .filter_map(|target| target.target_framework.clone())
                        .collect::<Vec<_>>();
                    if !frameworks.is_empty() {
                        items.push((
                            "Select target framework".into(),
                            FormAction::SelectTargetFramework,
                        ));
                    }
                }
                items.push(("New configuration".into(), FormAction::CreateConfiguration));
                items.push((
                    "Rename configuration".into(),
                    FormAction::RenameConfiguration,
                ));
                items.push(("New platform".into(), FormAction::CreatePlatform));
                items.push(("Rename platform".into(), FormAction::RenamePlatform));
                items.push((
                    "Delete configuration".into(),
                    FormAction::DeleteConfiguration,
                ));
                items.push(("Delete platform".into(), FormAction::DeletePlatform));
            }
            NodeKind::PackageReference => {
                if let Some(project) = Self::project_for_node(&snapshot, &node.id).cloned() {
                    if let Some(project_path) = project
                        .physical_path
                        .as_deref()
                        .map(|path| path.to_string_lossy().into_owned())
                    {
                        items.push((
                            "Update package".into(),
                            FormAction::UpdatePackage {
                                project_id: project.id,
                                project_path,
                                package: node.name.clone(),
                            },
                        ));
                    }
                }
            }
            NodeKind::Folder | NodeKind::Document => {
                if node.kind == NodeKind::Folder {
                    items.push(("New file".into(), FormAction::NewFile));
                    items.push(("New folder".into(), FormAction::NewFolder));
                }
                if let Some(project) = Self::project_for_node(&snapshot, &node.id).cloned() {
                    if let Some(project_path) = project
                        .physical_path
                        .as_deref()
                        .map(|path| path.to_string_lossy().into_owned())
                    {
                        if let Some(from) = node.physical_path.clone() {
                            items.push((
                                "Move to path…".into(),
                                FormAction::MoveFile {
                                    from,
                                    source_project: project_path,
                                    project_id: project.id,
                                },
                            ));
                        }
                    }
                }
                if let Some(path) = node.physical_path.clone() {
                    let project = Self::project_for_node(&snapshot, &node.id).cloned();
                    if let Some(project) = project {
                        if let Some(project_path) = project
                            .physical_path
                            .as_deref()
                            .map(|path| path.to_string_lossy().into_owned())
                        {
                            items.push((
                                "Rename".into(),
                                FormAction::RenameFile {
                                    from: path,
                                    project_path,
                                    is_directory: node.kind == NodeKind::Folder,
                                },
                            ));
                        }
                    }
                }
            }
            _ => {}
        }
        items.push(("Delete".into(), FormAction::DeleteSelected));

        let title = SharedString::from(node.name.clone());
        let focus_handle = self.focus_handle.clone();
        let this = cx.weak_entity();
        let menu = ContextMenu::build(window, cx, move |menu, _window, _cx| {
            let mut menu = menu.context(focus_handle).header(title);
            for (label, action) in items {
                let this = this.clone();
                menu = menu.entry(label, None, move |window, cx| {
                    this.update(cx, |this, cx| {
                        this.handle_context_action(action.clone(), window, cx);
                    })
                    .log_err();
                });
            }
            menu
        });
        window.focus(&menu.focus_handle(cx), cx);
        let subscription = cx.subscribe(&menu, |this, _, _: &DismissEvent, cx| {
            this.context_menu = None;
            cx.notify();
        });
        self.context_menu = Some(DeployedContextMenu {
            menu,
            position,
            _subscription: subscription,
        });
        cx.notify();
    }

    fn handle_context_action(
        &mut self,
        action: FormAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            FormAction::CreateProject { template } => {
                self.open_create_project_form(window, cx);
                if let Some(form) = self.form.as_mut() {
                    form.action = FormAction::CreateProject { template };
                }
            }
            FormAction::CreateSolutionFolder { .. } => self.open_new_folder_form(window, cx),
            FormAction::NewFile => self.open_file_form(false, window, cx),
            FormAction::NewFolder => self.open_file_form(true, window, cx),
            FormAction::AddProject => self.open_add_project_form(window, cx),
            FormAction::RenameSolutionFolder { .. }
            | FormAction::RenameProject { .. }
            | FormAction::RenameFile { .. } => self.open_rename_form(window, cx),
            FormAction::AddProjectReference { .. } => self.open_reference_form(window, cx),
            FormAction::AddPackage { .. } => self.open_package_form(window, cx),
            FormAction::SearchPackages {
                project_id,
                project_path,
            } => self.open_search_packages_form(project_id, project_path, window, cx),
            FormAction::BatchPackage => self.open_batch_package_form(window, cx),
            FormAction::UpdatePackage {
                project_id,
                project_path,
                package,
            } => self.open_update_package_form(project_id, project_path, package, window, cx),
            FormAction::CreateConfiguration => self.open_configuration_form(window, cx),
            FormAction::CreatePlatform => self.open_platform_form(window, cx),
            FormAction::RenameConfiguration => {
                self.open_rename_configuration_form(false, window, cx)
            }
            FormAction::RenamePlatform => self.open_rename_configuration_form(true, window, cx),
            FormAction::AddSolutionItem { logical_path } => {
                self.open_solution_item_form(logical_path, false, window, cx)
            }
            FormAction::RemoveSolutionItem { logical_path } => {
                self.open_solution_item_form(logical_path, true, window, cx)
            }
            FormAction::DeleteConfiguration => self.open_delete_configuration_form(false, cx),
            FormAction::DeletePlatform => self.open_delete_configuration_form(true, cx),
            FormAction::MoveFile { from, .. } => self.open_move_file_form(from, window, cx),
            FormAction::MoveProject { .. } => self.open_move_project_form(window, cx),
            FormAction::SetStartup(id) => self.set_startup_project(Some(id), cx),
            FormAction::SelectConfiguration => {
                let values = self
                    .snapshot(cx)
                    .map(|snapshot| snapshot.configurations.clone())
                    .unwrap_or_default();
                self.open_select_form(FormAction::SelectConfiguration, values, cx);
            }
            FormAction::SelectPlatform => {
                let values = self
                    .snapshot(cx)
                    .map(|snapshot| snapshot.platforms.clone())
                    .unwrap_or_default();
                self.open_select_form(FormAction::SelectPlatform, values, cx);
            }
            FormAction::SelectTargetFramework => {
                let mut values = self
                    .snapshot(cx)
                    .map(|snapshot| {
                        snapshot
                            .launch_targets
                            .iter()
                            .filter_map(|target| target.target_framework.clone())
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                values.sort();
                values.dedup();
                self.open_select_form(FormAction::SelectTargetFramework, values, cx);
            }
            _ => self.delete_selected(cx),
        }
    }

    fn restore_last_trashed(&mut self, cx: &mut Context<Self>) {
        let Some(store) = self.store.clone() else {
            return;
        };
        self.mark_active("Restoring deleted item");
        if !store.update(cx, |store, cx| store.restore_last_trashed(cx)) {
            self.active_operation = None;
        }
        self.last_trashed = store.read(cx).can_restore_trashed();
        cx.notify();
    }

    fn set_startup_project(&mut self, project: Option<NodeId>, cx: &mut Context<Self>) {
        if let Some(store) = self.store.clone() {
            store.update(cx, |store, _| {
                store.set_startup_project(project);
            });
            self.persist_selection(cx);
            self.rebuild_rows(cx);
            cx.notify();
        }
    }

    fn set_configuration(&mut self, configuration: Option<String>, cx: &mut Context<Self>) {
        let Some(store) = self.store.clone() else {
            return;
        };
        let changed = store.update(cx, |store, cx| store.set_configuration(configuration, cx));
        if changed {
            self.persist_selection(cx);
            cx.notify();
        }
    }

    fn set_platform(&mut self, platform: Option<String>, cx: &mut Context<Self>) {
        let Some(store) = self.store.clone() else {
            return;
        };
        let changed = store.update(cx, |store, cx| store.set_platform(platform, cx));
        if changed {
            self.persist_selection(cx);
            cx.notify();
        }
    }

    fn set_target_framework(&mut self, target_framework: Option<String>, cx: &mut Context<Self>) {
        let Some(store) = self.store.clone() else {
            return;
        };
        let changed = store.update(cx, |store, _| store.set_target_framework(target_framework));
        if changed {
            self.persist_selection(cx);
            cx.notify();
        }
    }

    fn open_select_form(
        &mut self,
        action: FormAction,
        values: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        self.form = Some(Form {
            title: "Select target".into(),
            fields: Vec::new(),
            choices: values.into_iter().map(SharedString::from).collect(),
            selected_choice: 0,
            action,
        });
        self.context_menu = None;
        cx.notify();
    }

    fn open_batch_package_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_form(
            Form {
                title: "Update package in all projects".into(),
                fields: vec![
                    FormField {
                        label: "Package".into(),
                        input: new_input(window, cx, "Package id", ""),
                    },
                    FormField {
                        label: "Version".into(),
                        input: new_input(window, cx, "Optional version", ""),
                    },
                ],
                choices: Vec::new(),
                selected_choice: 0,
                action: FormAction::BatchPackage,
            },
            cx,
        );
    }

    fn open_search_packages_form(
        &mut self,
        project_id: NodeId,
        project_path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_form(
            Form {
                title: "Search NuGet packages".into(),
                fields: vec![FormField {
                    label: "Query".into(),
                    input: new_input(window, cx, "Package id or keywords", ""),
                }],
                choices: Vec::new(),
                selected_choice: 0,
                action: FormAction::SearchPackages {
                    project_id,
                    project_path,
                },
            },
            cx,
        );
    }

    fn open_update_package_form(
        &mut self,
        project_id: NodeId,
        project_path: String,
        package: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_form(
            Form {
                title: format!("Update {package}").into(),
                fields: vec![
                    FormField {
                        label: "Version".into(),
                        input: new_input(window, cx, "Version", ""),
                    },
                    FormField {
                        label: "Source".into(),
                        input: new_input(window, cx, "Optional NuGet source", ""),
                    },
                ],
                choices: Vec::new(),
                selected_choice: 0,
                action: FormAction::UpdatePackage {
                    project_id,
                    project_path,
                    package,
                },
            },
            cx,
        );
    }

    fn open_move_file_form(&mut self, from: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let default = from
            .parent()
            .map(|parent| {
                parent
                    .join("Moved")
                    .join(from.file_name().unwrap_or_default())
            })
            .unwrap_or_else(|| from.clone());
        let destination = default.display().to_string();
        let snapshot = self.snapshot(cx);
        let source_project = snapshot.as_ref().and_then(|snapshot| {
            self.selected
                .as_ref()
                .and_then(|id| Self::project_for_node(snapshot, id))
                .cloned()
        });
        let Some(project) = source_project else {
            return;
        };
        let Some(project_path) = project
            .physical_path
            .as_deref()
            .map(|path| path.to_string_lossy().into_owned())
        else {
            return;
        };
        let mut choices = vec![SharedString::from(project.name.clone())];
        if let Some(snapshot) = snapshot.as_ref() {
            choices.extend(
                snapshot
                    .solution_folders
                    .iter()
                    .flat_map(SolutionNode::descendants)
                    .filter(|candidate| {
                        candidate.kind == NodeKind::Project && candidate.id != project.id
                    })
                    .chain(
                        snapshot
                            .projects
                            .iter()
                            .filter(|candidate| candidate.id != project.id),
                    )
                    .map(|candidate| SharedString::from(candidate.name.clone())),
            );
        }
        self.open_form(
            Form {
                title: "Move file".into(),
                fields: vec![FormField {
                    label: "Target physical path".into(),
                    input: new_input(window, cx, "Absolute target path", &destination),
                }],
                choices,
                selected_choice: 0,
                action: FormAction::MoveFile {
                    from,
                    source_project: project_path,
                    project_id: project.id,
                },
            },
            cx,
        );
    }

    fn render_confirmation(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(confirmation) = self.confirmation.clone() else {
            return div().into_any_element();
        };

        let mut container = v_flex()
            .size_full()
            .p_3()
            .gap_2()
            .child(Label::new(confirmation.title).weight(FontWeight::SEMIBOLD))
            .child(Label::new("The following paths will be affected:").color(Color::Muted));
        for path in &confirmation.paths {
            container = container.child(
                Label::new(SharedString::from(path.display().to_string())).size(LabelSize::Small),
            );
        }
        if let Some(hint) = confirmation.hint {
            container = container.child(
                Label::new(hint)
                    .size(LabelSize::Small)
                    .color(Color::Warning),
            );
        }
        container
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("solution-confirm", "Apply")
                            .on_click(cx.listener(|this, _, _, cx| this.confirm(cx))),
                    )
                    .child(
                        Button::new("solution-cancel", "Cancel")
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_confirmation(cx))),
                    ),
            )
            .into_any_element()
    }

    fn render_form(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(form) = self.form.as_ref() else {
            return div().into_any_element();
        };

        let mut container = v_flex()
            .size_full()
            .p_3()
            .gap_2()
            .child(Label::new(form.title.clone()).weight(FontWeight::SEMIBOLD));

        for field in &form.fields {
            container = container
                .child(
                    Label::new(field.label.clone())
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                )
                .child(field.input.clone());
        }

        if !form.choices.is_empty() {
            container = container.child(
                Label::new("Choose one:")
                    .size(LabelSize::Small)
                    .color(Color::Muted),
            );
            let mut choices = h_flex().flex_wrap().gap_1();
            for (index, choice) in form.choices.iter().enumerate() {
                let selected = index == form.selected_choice;
                let label = if selected {
                    SharedString::from(format!("• {choice}"))
                } else {
                    choice.clone()
                };
                choices = choices.child(
                    Button::new(
                        SharedString::from(format!("solution-choice-{index}")),
                        label,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(form) = this.form.as_mut() {
                            form.selected_choice = index;
                        }
                        cx.notify();
                    })),
                );
            }
            container = container.child(choices);
        }

        container
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("solution-form-apply", "Apply").on_click(
                            cx.listener(|this, _, window, cx| this.submit_form(window, cx)),
                        ),
                    )
                    .child(
                        Button::new("solution-form-cancel", "Cancel")
                            .on_click(cx.listener(|this, _, _, cx| this.close_form(cx))),
                    ),
            )
            .into_any_element()
    }

    fn build_settings(&self, cx: &App) -> (String, String, Option<String>) {
        let store = self.store.as_ref().map(|store| store.read(cx));
        let selection = store.as_ref().map(|store| store.selection().clone());
        let snapshot = store.as_ref().and_then(|store| store.snapshot());
        let configuration = selection
            .as_ref()
            .and_then(|selection| selection.configuration.clone())
            .or_else(|| snapshot.and_then(|snapshot| snapshot.configurations.first().cloned()))
            .unwrap_or_else(|| "Debug".to_string());
        let platform = selection
            .as_ref()
            .and_then(|selection| selection.platform.clone())
            .or_else(|| snapshot.and_then(|snapshot| snapshot.platforms.first().cloned()))
            .unwrap_or_else(|| "Any CPU".to_string());
        let target_framework = selection.and_then(|selection| selection.target_framework);
        (configuration, platform, target_framework)
    }

    fn project_build_settings(
        &self,
        project_id: &NodeId,
        cx: &App,
    ) -> (String, String, Option<String>) {
        let (mut configuration, mut platform, target_framework) = self.build_settings(cx);
        if let Some(target) = self.snapshot(cx).and_then(|snapshot| {
            snapshot
                .launch_targets
                .iter()
                .find(|target| {
                    &target.project_id == project_id
                        && target_framework
                            .as_deref()
                            .map(|framework| target.target_framework.as_deref() == Some(framework))
                            .unwrap_or(true)
                })
                .cloned()
        }) {
            configuration = target.configuration.unwrap_or(configuration);
            platform = target.platform.unwrap_or(platform);
        }
        (configuration, platform, target_framework)
    }

    fn startup_project(&self, cx: &App) -> Option<SolutionNode> {
        let snapshot = self.snapshot(cx)?;
        let store = self.store.as_ref()?.read(cx);
        let selected_project = self
            .selected
            .as_ref()
            .and_then(|id| Self::project_for_node(&snapshot, id))
            .cloned();
        store
            .selection()
            .startup_project
            .clone()
            .and_then(|id| Self::project_for_node(&snapshot, &id).cloned())
            .or(selected_project)
            .or_else(|| snapshot.all_projects().next().cloned())
    }

    fn spawn_dotnet(
        &mut self,
        label: impl Into<String>,
        args: Vec<String>,
        cwd: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(
        TaskId,
        Task<Option<anyhow::Result<std::process::ExitStatus>>>,
    )> {
        let template = TaskTemplate {
            label: label.into(),
            command: "dotnet".to_string(),
            args,
            cwd: Some(cwd.to_string_lossy().into_owned()),
            ..TaskTemplate::default()
        };
        let resolved = template.resolve_task("solution-explorer", &TaskContext::default())?;
        let spawn = resolved.resolved;
        let task_id = spawn.id.clone();
        let workspace = self.workspace.upgrade()?;
        self.active_terminal_task = Some(task_id.clone());
        let task = workspace.update(cx, |workspace, cx| {
            workspace.spawn_in_terminal(spawn, window, cx)
        });
        Some((task_id, task))
    }

    fn finish_task(
        &mut self,
        label: impl Into<SharedString>,
        task_id: TaskId,
        task: Task<Option<anyhow::Result<std::process::ExitStatus>>>,
        cx: &mut Context<Self>,
    ) {
        let label = label.into();
        cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let status = match outcome {
                Some(Ok(status)) if status.success() => "finished successfully".to_string(),
                Some(Ok(status)) => format!("exited with code {:?}", status.code()),
                Some(Err(error)) => format!("failed to start: {error}"),
                None => "was cancelled".to_string(),
            };
            let _ = this.update(cx, |this, cx| {
                this.operation_log
                    .push(SharedString::from(format!("{label} {status}")));
                if this.active_terminal_task.as_ref() == Some(&task_id) {
                    this.active_terminal_task = None;
                    this.active_operation = None;
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn build_startup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.startup_project(cx) else {
            self.status_message = Some("Select a project to build.".into());
            cx.notify();
            return;
        };
        let Some(project_path) = project.physical_path.clone() else {
            return;
        };
        let (configuration, platform, target_framework) =
            self.project_build_settings(&project.id, cx);
        let root = self.worktree_root.clone().unwrap_or_default();
        let args = build_arguments(
            &project_path,
            &configuration,
            &platform,
            target_framework.as_deref(),
        );
        let label = format!("Build {}", project.name);
        self.mark_active(label.clone());
        if let Some((task_id, task)) = self.spawn_dotnet(label.clone(), args, root, window, cx) {
            self.finish_task(label, task_id, task, cx);
        } else {
            self.active_operation = None;
        }
        cx.notify();
    }

    fn run_startup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.startup_project(cx) else {
            self.status_message = Some("Select a project to run.".into());
            cx.notify();
            return;
        };
        let Some(snapshot) = self.snapshot(cx) else {
            return;
        };
        let (configuration, platform, target_framework) = self.build_settings(cx);
        let target = snapshot
            .launch_targets
            .iter()
            .find(|target| {
                target.project_id == project.id
                    && target_framework
                        .as_deref()
                        .map(|tfm| target.target_framework.as_deref() == Some(tfm))
                        .unwrap_or(true)
            })
            .cloned();
        let Some(target) = target else {
            self.status_message = Some(format!(
                "{} is not a runnable project; select a console or executable project.",
                project.name
            ));
            cx.notify();
            return;
        };
        if !target.is_runnable {
            self.status_message = Some(format!(
                "{} has no entry point; choose a runnable project.",
                project.name
            ));
            cx.notify();
            return;
        }
        let configuration = target.configuration.clone().unwrap_or(configuration);
        let platform = target.platform.clone().unwrap_or(platform);
        let Some(project_path) = project.physical_path.clone() else {
            return;
        };
        let root = self.worktree_root.clone().unwrap_or_default();
        let build_args = build_arguments(
            &project_path,
            &configuration,
            &platform,
            target.target_framework.as_deref(),
        );
        let label = format!("Run {}", project.name);
        self.mark_active(label.clone());
        let Some((build_task_id, build_task)) = self.spawn_dotnet(
            format!("Build {}", project.name),
            build_args,
            root.clone(),
            window,
            cx,
        ) else {
            self.active_operation = None;
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let succeeded = matches!(build_task.await, Some(Ok(status)) if status.success());
            this.update_in(cx, |this, window, cx| {
                if !succeeded {
                    if this.active_terminal_task.as_ref() == Some(&build_task_id) {
                        this.active_terminal_task = None;
                    }
                    this.active_operation = None;
                    this.operation_log.push(SharedString::from(
                        "Run cancelled: the required build did not succeed.",
                    ));
                    this.show_log = true;
                    cx.notify();
                    return;
                }
                let args = run_arguments(
                    &project_path,
                    &configuration,
                    &platform,
                    target.target_framework.as_deref(),
                    &target.arguments,
                );
                if let Some((task_id, task)) =
                    this.spawn_dotnet(label.clone(), args, root, window, cx)
                {
                    this.finish_task(label.clone(), task_id, task, cx);
                } else {
                    this.active_operation = None;
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn debug_startup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.startup_project(cx) else {
            self.status_message = Some("Select a project to debug.".into());
            cx.notify();
            return;
        };
        let Some(snapshot) = self.snapshot(cx) else {
            return;
        };
        let (configuration, platform, target_framework) = self.build_settings(cx);
        let target = snapshot
            .launch_targets
            .iter()
            .find(|target| {
                target.project_id == project.id
                    && target_framework
                        .as_deref()
                        .map(|tfm| target.target_framework.as_deref() == Some(tfm))
                        .unwrap_or(true)
            })
            .cloned();
        let Some(target) = target.filter(|target| target.is_runnable) else {
            self.status_message = Some(format!(
                "{} is not a runnable project; choose a console or executable project.",
                project.name
            ));
            cx.notify();
            return;
        };
        let configuration = target.configuration.clone().unwrap_or(configuration);
        let platform = target.platform.clone().unwrap_or(platform);
        let Some(project_path) = project.physical_path.clone() else {
            return;
        };
        let root = self.worktree_root.clone().unwrap_or_default();
        let build_args = build_arguments(
            &project_path,
            &configuration,
            &platform,
            target.target_framework.as_deref(),
        );
        let build_template = TaskTemplate {
            label: format!("Build {}", project.name),
            command: "dotnet".to_string(),
            args: build_args,
            cwd: Some(root.to_string_lossy().into_owned()),
            ..TaskTemplate::default()
        };
        let scenario = DebugScenario {
            adapter: "netcoredbg".into(),
            label: format!("Debug {}", project.name).into(),
            build: Some(BuildTaskDefinition::Template {
                task_template: build_template,
                locator_name: None,
            }),
            config: launch_request_config(&target, &root),
            tcp_connection: None,
        };
        self.mark_active(format!("Debug {}", project.name));
        let worktree_id = self.worktree_id;
        let session = self.workspace.upgrade().and_then(|workspace| {
            workspace.update(cx, |workspace, cx| {
                let panel = workspace.panel::<debugger_ui::debugger_panel::DebugPanel>(cx)?;
                panel.update(cx, |panel, cx| {
                    panel.start_session(
                        scenario,
                        SharedTaskContext::from(TaskContext::default()),
                        None,
                        worktree_id,
                        window,
                        cx,
                    )
                })
            })
        });
        if let Some(session) = session {
            self.debug_subscription = Some(cx.subscribe(&session, {
                let session = session.clone();
                move |this, _, event: &SessionStateEvent, cx| {
                    if matches!(event, SessionStateEvent::Shutdown(_))
                        && this.debug_session.as_ref() == Some(&session)
                    {
                        this.debug_session = None;
                        this.operation_log
                            .push(SharedString::from("Debug session finished."));
                        cx.notify();
                    }
                }
            }));
            self.debug_session = Some(session);
        } else {
            self.status_message = Some("The debug session could not be started.".into());
            self.debug_subscription = None;
        }
        self.active_operation = None;
        cx.notify();
    }

    fn stop_active_operation(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(session) = self.debug_session.take() {
            self.debug_subscription = None;
            self.active_operation = None;
            self.operation_log
                .push(SharedString::from("Stopping the debug session."));
            let session_id = session.read(cx).session_id();
            self.project.read(cx).dap_store().update(cx, |store, cx| {
                store.shutdown_session(session_id, cx).detach();
            });
            cx.notify();
            return;
        }
        if let Some(task_id) = self.active_terminal_task.take() {
            if let Some(panel) = self
                .workspace
                .upgrade()
                .and_then(|workspace| workspace.read(cx).panel::<TerminalPanel>(cx))
            {
                panel.update(cx, |panel, cx| {
                    panel.kill_task(&task_id, cx);
                });
            }
            self.operation_log
                .push(SharedString::from("Stopping the active task."));
            self.active_operation = None;
            cx.notify();
            return;
        }
        if let Some(store) = self
            .store
            .as_ref()
            .filter(|store| store.read(cx).operation_in_flight())
        {
            store.update(cx, |store, cx| store.cancel_operation(cx));
            self.active_operation = None;
            cx.notify();
            return;
        }
        self.status_message = Some("No solution operation is running.".into());
        cx.notify();
    }

    fn trust_workspace(&mut self, cx: &mut Context<Self>) {
        let (Some(trusted), Some(worktree_id)) =
            (TrustedWorktrees::try_get_global(cx), self.worktree_id)
        else {
            return;
        };
        let worktree_store = self.project.read(cx).worktree_store();
        trusted.update(cx, |trusted, cx| {
            trusted.trust(
                &worktree_store,
                [PathTrust::Worktree(worktree_id)]
                    .into_iter()
                    .collect::<collections::HashSet<_>>(),
                cx,
            )
        });

        if let Some(store) = self.store.clone() {
            store.update(cx, |store, cx| {
                store.start_roslyn(cx);
                store.load(cx);
            });
        }
        cx.notify();
    }

    fn retry(&mut self, cx: &mut Context<Self>) {
        let Some(store) = self.store.clone() else {
            return;
        };
        self.status_message = None;
        store.update(cx, |store, cx| store.reload(cx));
        cx.notify();
    }

    fn render_chooser(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = v_flex()
            .size_full()
            .p_2()
            .gap_1()
            .child(Label::new("Select a solution").color(Color::Muted));

        for (index, candidate) in self.candidates.iter().enumerate() {
            let candidate = candidate.clone();
            list = list.child(
                Button::new(
                    SharedString::from(format!("solution-candidate-{index}")),
                    SharedString::from(candidate.name.clone()),
                )
                .full_width()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.select_solution(candidate.clone(), cx);
                })),
            );
        }

        list
    }

    fn render_row(&self, row: Row, cx: &mut Context<Self>) -> impl IntoElement {
        let metrics = TreeMetrics::new(cx);
        let (chevron, icon) = row_indicators(&row, &metrics, cx);
        let is_container = matches!(
            row.kind,
            NodeKind::SolutionFolder | NodeKind::Folder | NodeKind::Project
        );

        let id = row.id.clone();
        let context_id = row.id.clone();
        let is_selected = self.selected.as_ref() == Some(&row.id);
        let has_error = row.has_error;
        let is_startup = row.kind == NodeKind::Project
            && self
                .store
                .as_ref()
                .and_then(|store| store.read(cx).selection().startup_project.clone())
                .as_ref()
                == Some(&row.id);

        let details = h_flex()
            .h_6()
            .gap_1()
            .child(
                Label::new(row.name.clone())
                    .single_line()
                    .color(Color::Default)
                    .when(is_container && metrics.bold_folder_labels, |label| {
                        label.weight(FontWeight::SEMIBOLD)
                    }),
            )
            .when(is_startup, |this| {
                this.child(
                    Label::new("startup")
                        .size(LabelSize::Small)
                        .color(Color::Accent),
                )
            })
            .when(row.is_virtual, |this| {
                this.child(
                    Label::new("virtual")
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                )
            })
            .when(row.is_linked, |this| {
                this.child(
                    Label::new("linked")
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                )
            })
            .when(has_error, |this| {
                this.child(
                    Icon::new(IconName::Warning)
                        .size(IconSize::XSmall)
                        .color(Color::Warning),
                )
            });

        // Same widget, spacing and indentation settings as the file tree in the
        // Project Panel, so both trees line up exactly.
        let list_item = ListItem::new(SharedString::from(format!("solution-row-{}", row.id)))
            .indent_level(row.depth)
            .indent_step_size(px(metrics.indent_size))
            .spacing(metrics.spacing)
            .selectable(false)
            .child(
                h_flex()
                    .gap_0p5()
                    .when_some(chevron, |this, chevron| this.child(chevron))
                    .when_some(icon, |this, icon| this.child(icon)),
            )
            .child(details);

        let diagnostics = (!row.diagnostics.is_empty()).then(|| {
            SharedString::from(
                row.diagnostics
                    .iter()
                    .map(|diagnostic| diagnostic.to_string())
                    .collect::<Vec<_>>()
                    .join("\n"),
            )
        });

        div()
            .id(SharedString::from(format!(
                "solution-row-wrapper-{}",
                row.id
            )))
            .w_full()
            .when(is_selected, |this| {
                this.bg(cx.theme().colors().element_selected)
            })
            .hover(|this| this.bg(cx.theme().colors().element_hover))
            .cursor_pointer()
            .when_some(diagnostics, |this, diagnostics| {
                this.tooltip(Tooltip::text(diagnostics))
            })
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                    this.open_context_menu(context_id.clone(), event.position, window, cx);
                }),
            )
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.activate_node(id.clone(), window, cx);
            }))
            .child(list_item)
            .into_any_element()
    }

    fn render_empty_state(&self, message: SharedString) -> impl IntoElement {
        v_flex()
            .size_full()
            .p_4()
            .items_center()
            .justify_center()
            .child(Label::new(message).color(Color::Muted))
    }
}

/// Which non-file nodes the tree shows. Package and project references are
/// hidden by default so the tree mirrors the file tree: solution folders,
/// projects, folders and files only.
#[derive(Clone, Copy)]
struct RowFilter {
    show_project_references: bool,
    show_package_references: bool,
}

impl RowFilter {
    fn includes(&self, kind: NodeKind) -> bool {
        match kind {
            NodeKind::ProjectReference => self.show_project_references,
            NodeKind::PackageReference => self.show_package_references,
            _ => true,
        }
    }
}

/// Flattens only the nodes whose ancestors are expanded, so the panel renders a
/// bounded number of rows even for a large solution.
fn visible_rows(
    snapshot: &solution::SolutionSnapshot,
    expanded: &HashSet<NodeId>,
    filter: RowFilter,
) -> Vec<Row> {
    fn push(
        rows: &mut Vec<Row>,
        node: &solution::SolutionNode,
        depth: usize,
        expanded: &HashSet<NodeId>,
        filter: RowFilter,
    ) {
        let is_expanded = expanded.contains(&node.id);
        rows.push(Row {
            id: node.id.clone(),
            kind: node.kind,
            name: node.name.clone().into(),
            depth,
            has_children: node
                .children
                .iter()
                .any(|child| filter.includes(child.kind)),
            is_expanded,
            has_error: node.has_error(),
            diagnostics: node
                .diagnostics
                .iter()
                .map(|diagnostic| SharedString::from(diagnostic.message.clone()))
                .collect(),
            is_virtual: node.is_virtual,
            is_linked: node.is_linked,
            physical_path: node.physical_path.clone(),
        });

        if is_expanded {
            let mut children: Vec<&SolutionNode> = node
                .children
                .iter()
                .filter(|child| filter.includes(child.kind))
                .collect();
            children.sort_by(|left, right| sibling_order(left, right));
            for child in children {
                push(rows, child, depth + 1, expanded, filter);
            }
        }
    }

    let mut rows = Vec::new();
    let mut roots: Vec<&SolutionNode> = snapshot
        .solution_folders
        .iter()
        .chain(snapshot.projects.iter())
        .collect();
    roots.sort_by(|left, right| sibling_order(left, right));
    for node in roots {
        push(&mut rows, node, 0, expanded, filter);
    }
    rows
}

/// Containers sort before their contents, so folders never interleave with
/// files. Ties break case-insensitively, then by id, keeping the order stable
/// across reloads while leaving node identity untouched.
fn sibling_rank(kind: NodeKind) -> u8 {
    match kind {
        NodeKind::SolutionFolder | NodeKind::Folder => 0,
        NodeKind::Project => 1,
        NodeKind::Document => 2,
        NodeKind::ProjectReference => 3,
        NodeKind::PackageReference => 4,
        NodeKind::Solution | NodeKind::Unknown => 5,
    }
}

fn sibling_order(left: &SolutionNode, right: &SolutionNode) -> Ordering {
    sibling_rank(left.kind)
        .cmp(&sibling_rank(right.kind))
        .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
        .then_with(|| left.name.cmp(&right.name))
        .then_with(|| left.id.as_str().cmp(right.id.as_str()))
}

/// Layout values taken from the Project Panel settings so the solution tree
/// uses exactly the same indentation, row spacing and icon preferences as the
/// file tree. Falls back to the Project Panel defaults when that settings type
/// is not registered (for example in isolated tests).
struct TreeMetrics {
    indent_size: f32,
    spacing: ListItemSpacing,
    file_icons: bool,
    folder_indicator: FolderIndicator,
    bold_folder_labels: bool,
}

impl TreeMetrics {
    fn new(cx: &App) -> Self {
        match ProjectPanelSettings::try_get(cx) {
            Some(settings) => Self {
                indent_size: settings.indent_size,
                spacing: match settings.entry_spacing {
                    ProjectPanelEntrySpacing::Comfortable => ListItemSpacing::Dense,
                    ProjectPanelEntrySpacing::Standard => ListItemSpacing::ExtraDense,
                },
                file_icons: settings.file_icons,
                folder_indicator: settings.folder_indicator,
                bold_folder_labels: settings.bold_folder_labels,
            },
            None => Self {
                indent_size: 20.,
                spacing: ListItemSpacing::Dense,
                file_icons: true,
                folder_indicator: FolderIndicator::Icon,
                bold_folder_labels: false,
            },
        }
    }
}

/// Resolves chevron and icon exactly like the file tree: folder indicators come
/// from the shared `file_icons` theme, documents from the themed file icon for
/// their physical path.
fn row_indicators(
    row: &Row,
    metrics: &TreeMetrics,
    cx: &App,
) -> (Option<AnyElement>, Option<AnyElement>) {
    let is_container = matches!(
        row.kind,
        NodeKind::SolutionFolder | NodeKind::Folder | NodeKind::Project
    );

    let folder_path = row.physical_path.as_deref().map(|path| {
        if row.kind == NodeKind::Project {
            path.parent().unwrap_or(Path::new(""))
        } else {
            path
        }
    });

    let (chevron_path, folder_icon) = match (is_container, folder_path) {
        (true, Some(path)) => {
            let indicators = FileIcons::get_folder_indicators(
                metrics.folder_indicator,
                row.is_expanded,
                path,
                cx,
            );
            (indicators.chevron, indicators.icon)
        }
        _ => (None, None),
    };

    let chevron = match chevron_path {
        Some(path) => Some(Icon::from_path(path).color(Color::Muted).into_any_element()),
        // Under the `both` indicator files reserve the chevron slot so their
        // icons line up under folder chevrons, exactly like the Project Panel.
        None if !is_container
            && metrics.folder_indicator.shows_chevron()
            && metrics.folder_indicator.shows_icon() =>
        {
            Some(
                Icon::new(IconName::ChevronRight)
                    .color(Color::Hidden)
                    .into_any_element(),
            )
        }
        None => None,
    };

    let file_icon = match row.kind {
        NodeKind::Document if metrics.file_icons => row
            .physical_path
            .as_deref()
            .and_then(|path| FileIcons::get_icon(path, cx)),
        _ => None,
    };

    let icon = if is_container {
        if !metrics.folder_indicator.shows_icon() {
            None
        } else {
            let icon = match folder_icon {
                Some(path) => Icon::from_path(path),
                None => Icon::new(if row.is_expanded {
                    IconName::FolderOpen
                } else {
                    IconName::Folder
                }),
            };
            Some(icon.color(Color::Muted).into_any_element())
        }
    } else {
        let icon = match file_icon {
            Some(path) => Icon::from_path(path),
            None => Icon::new(match row.kind {
                NodeKind::ProjectReference => IconName::Link,
                NodeKind::PackageReference => IconName::Box,
                NodeKind::Solution => IconName::FileGeneric,
                NodeKind::Document | NodeKind::Unknown => document_fallback_icon(row),
                NodeKind::SolutionFolder | NodeKind::Folder | NodeKind::Project => IconName::Folder,
            }),
        };
        Some(icon.color(Color::Muted).into_any_element())
    };

    (chevron, icon)
}

fn document_fallback_icon(row: &Row) -> IconName {
    let extension = row
        .physical_path
        .as_deref()
        .and_then(Path::extension)
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match extension.as_str() {
        "cs" | "csproj" | "sln" | "slnx" | "fs" | "fsproj" | "vb" | "vbproj" => IconName::FileCode,
        "md" | "markdown" => IconName::FileMarkdown,
        "json" | "jsonc" => IconName::Json,
        "xml" | "config" | "props" | "targets" | "resx" => IconName::FileDoc,
        "txt" => IconName::FileTextOutlined,
        "lock" => IconName::FileLock,
        _ => IconName::FileGeneric,
    }
}

fn selection_key(worktree_root: &std::path::Path) -> String {
    format!(
        "solution_explorer:selected:v1:{}",
        worktree_root.to_string_lossy()
    )
}

fn build_arguments(
    project_path: &Path,
    configuration: &str,
    platform: &str,
    target_framework: Option<&str>,
) -> Vec<String> {
    let mut args = vec![
        "build".to_string(),
        project_path.to_string_lossy().into_owned(),
        "-c".to_string(),
        configuration.to_string(),
        format!("-p:Platform={platform}"),
        "--nologo".to_string(),
    ];
    if let Some(target_framework) = target_framework {
        args.push("-f".to_string());
        args.push(target_framework.to_string());
    }
    args
}

fn run_arguments(
    project_path: &Path,
    configuration: &str,
    platform: &str,
    target_framework: Option<&str>,
    program_arguments: &[String],
) -> Vec<String> {
    let mut args = vec![
        "run".to_string(),
        "--project".to_string(),
        project_path.to_string_lossy().into_owned(),
        "--no-build".to_string(),
        "-c".to_string(),
        configuration.to_string(),
        format!("-p:Platform={platform}"),
    ];
    if let Some(target_framework) = target_framework {
        args.push("-f".to_string());
        args.push(target_framework.to_string());
    }
    if !program_arguments.is_empty() {
        args.push("--".to_string());
        args.extend(program_arguments.iter().cloned());
    }
    args
}

fn launch_request_config(target: &solution::LaunchTarget, area: &Path) -> serde_json::Value {
    serde_json::json!({
        "request": "launch",
        "program": target.output_path,
        "args": target.arguments,
        "cwd": target.working_directory.clone().unwrap_or_else(|| area.to_path_buf()),
        "stopAtEntry": false,
        "justMyCode": true,
    })
}

fn state_label(state: &SolutionState) -> &'static str {
    match state {
        SolutionState::NoSolution => "No solution",
        SolutionState::Discovering => "Discovering",
        SolutionState::Untrusted => "Workspace not trusted",
        SolutionState::Remote => "Remote workspace",
        SolutionState::RoslynUnavailable => "Roslyn required",
        SolutionState::Loading => "Loading",
        SolutionState::Restoring => "Restoring dependencies",
        SolutionState::Ready => "Ready",
        SolutionState::Error(_) => "Failed",
    }
}

/// Drops expansion and selection that no longer exist in the new model.
///
/// Returns whether a stale selection had to be cleared; the caller reports that
/// instead of silently moving the selection to a similarly named node.
fn prune_panel_state(
    snapshot: &solution::SolutionSnapshot,
    expanded: &mut HashSet<NodeId>,
    selected: &mut Option<NodeId>,
) -> bool {
    expanded.retain(|id| snapshot.node(id).is_some());

    if let Some(id) = selected.as_ref() {
        if snapshot.node(id).is_none() {
            *selected = None;
            return true;
        }
    }

    false
}

impl EventEmitter<PanelEvent> for SolutionExplorer {}

impl Focusable for SolutionExplorer {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Panel for SolutionExplorer {
    fn persistent_name() -> &'static str {
        "SolutionExplorer"
    }

    fn panel_key() -> &'static str {
        SOLUTION_EXPLORER_KEY
    }

    fn position(&self, _window: &Window, cx: &App) -> DockPosition {
        match SolutionExplorerSettings::get_global(cx).dock {
            DockSide::Left => DockPosition::Left,
            DockSide::Right => DockPosition::Right,
        }
    }

    fn position_is_valid(&self, _position: DockPosition) -> bool {
        true
    }

    fn set_position(
        &mut self,
        position: DockPosition,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let fs = self.project.read(cx).fs().clone();
        settings::update_settings_file(fs, cx, move |settings, _| {
            let dock = match position {
                DockPosition::Left | DockPosition::Bottom => DockSide::Left,
                DockPosition::Right => DockSide::Right,
            };
            settings.solution_explorer.get_or_insert_default().dock = Some(dock);
        });
    }

    fn default_size(&self, _window: &Window, cx: &App) -> Pixels {
        SolutionExplorerSettings::get_global(cx).default_width
    }

    fn icon(&self, _window: &Window, cx: &App) -> Option<IconName> {
        SolutionExplorerSettings::get_global(cx)
            .button
            .then_some(IconName::FileCode)
    }

    fn icon_tooltip(&self, _window: &Window, _cx: &App) -> Option<&'static str> {
        Some("Solution Explorer")
    }

    fn toggle_action(&self) -> Box<dyn Action> {
        Box::new(ToggleFocus)
    }

    fn activation_priority(&self) -> u32 {
        8
    }

    fn starts_open(&self, _window: &Window, cx: &App) -> bool {
        SolutionExplorerSettings::get_global(cx).starts_open
    }
}

impl Render for SolutionExplorer {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.rebuild_rows(cx);

        let store_state = self.store.as_ref().map(|store| {
            let store = store.read(cx);
            (
                store.state().clone(),
                store.last_error().map(str::to_string),
            )
        });

        let header = v_flex()
            .w_full()
            .px_2()
            .py_1()
            .gap_1()
            .border_b_1()
            .border_color(cx.theme().colors().border)
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .child(Icon::new(IconName::FileCode).size(IconSize::Small))
                    .child(
                        Label::new(
                            self.candidates
                                .first()
                                .map(|candidate| SharedString::from(candidate.name.clone()))
                                .unwrap_or_else(|| "Solution Explorer".into()),
                        )
                        .weight(FontWeight::SEMIBOLD),
                    )
                    .when(self.stale_selection, |this| {
                        this.child(
                            Icon::new(IconName::Warning)
                                .size(IconSize::XSmall)
                                .color(Color::Warning),
                        )
                    })
                    .when_some(store_state.clone(), |this, (state, _)| {
                        let label = if self
                            .store
                            .as_ref()
                            .is_some_and(|store| store.read(cx).file_operation_in_flight())
                        {
                            "Applying"
                        } else {
                            state_label(&state)
                        };
                        this.child(
                            Label::new(SharedString::from(label))
                                .size(LabelSize::Small)
                                .color(Color::Muted),
                        )
                    }),
            )
            .when(self.store.is_some(), |this| {
                this.child(
                    h_flex()
                        .w_full()
                        .flex_wrap()
                        .gap_1()
                        .child(
                            Button::new("solution-new-project", "New").on_click(cx.listener(
                                |this, _, window, cx| this.open_create_project_form(window, cx),
                            )),
                        )
                        .child(
                            Button::new("solution-add-project", "Add").on_click(cx.listener(
                                |this, _, window, cx| this.open_add_project_form(window, cx),
                            )),
                        )
                        .child(Button::new("solution-new-folder", "Folder").on_click(
                            cx.listener(|this, _, window, cx| {
                                this.open_new_folder_form(window, cx)
                            }),
                        ))
                        .child(Button::new("solution-build", "Build").on_click(
                            cx.listener(|this, _, window, cx| this.build_startup(window, cx)),
                        ))
                        .child(Button::new("solution-run", "Run").on_click(
                            cx.listener(|this, _, window, cx| this.run_startup(window, cx)),
                        ))
                        .child(Button::new("solution-debug", "Debug").on_click(
                            cx.listener(|this, _, window, cx| this.debug_startup(window, cx)),
                        ))
                        .child(Button::new("solution-stop", "Stop").on_click(cx.listener(
                            |this, _, window, cx| this.stop_active_operation(window, cx),
                        )))
                        .when(
                            self.store
                                .as_ref()
                                .is_some_and(|store| store.read(cx).operation_in_flight()),
                            |this| {
                                this.child(
                                    Button::new("solution-cancel-operation", "Cancel").on_click(
                                        cx.listener(|this, _, _, cx| {
                                            if let Some(store) = this.store.clone() {
                                                store.update(cx, |store, cx| {
                                                    store.cancel_operation(cx)
                                                });
                                            }
                                            this.active_operation = None;
                                            cx.notify();
                                        }),
                                    ),
                                )
                            },
                        )
                        .when(self.last_trashed, |this| {
                            this.child(Button::new("solution-undo-delete", "Undo delete").on_click(
                                cx.listener(|this, _, _, cx| this.restore_last_trashed(cx)),
                            ))
                        })
                        .when_some(self.active_operation.clone(), |this, operation| {
                            this.child(
                                Label::new(operation)
                                    .size(LabelSize::Small)
                                    .color(Color::Muted),
                            )
                        })
                        .child(Button::new("solution-log", "Log").on_click(cx.listener(
                            |this, _, _, cx| {
                                this.show_log = !this.show_log;
                                cx.notify();
                            },
                        ))),
                )
            });

        let state_message = if self.discovering {
            Some("Looking for .sln and .slnx files…")
        } else {
            store_state.as_ref().and_then(|(state, _)| match state {
            SolutionState::Loading | SolutionState::Restoring => None,
            SolutionState::Untrusted => Some(
                "Trust this workspace to load its solution. The backend runs MSBuild and `dotnet` only after trust is granted.",
            ),
            SolutionState::Remote => Some(
                "Remote and SSH workspaces are not supported by this version of Solution Explorer.",
            ),
            SolutionState::RoslynUnavailable if self.rows.is_empty() => Some(
                "Solution Explorer requires the Roslyn language server. Select Roslyn for C# to load the solution model; the current language server is kept as configured.",
            ),
            SolutionState::Discovering => Some("Looking for .sln and .slnx files…"),
            _ => None,
        })
        };

        let body = if self.confirmation.is_some() {
            self.render_confirmation(cx).into_any_element()
        } else if self.form.is_some() {
            self.render_form(cx).into_any_element()
        } else if self.show_log {
            let mut log = v_flex()
                .size_full()
                .p_2()
                .gap_1()
                .child(Label::new("Solution Explorer log").color(Color::Muted));
            if self.operation_log.is_empty() {
                log = log.child(
                    Label::new("No operations have failed yet.")
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                );
            }
            for (index, message) in self.operation_log.iter().enumerate().rev().take(50) {
                log = log.child(
                    Label::new(SharedString::from(format!("{index}: {message}")))
                        .size(LabelSize::Small),
                );
            }
            log.into_any_element()
        } else if let Some(message) = state_message {
            let mut container = v_flex()
                .size_full()
                .p_4()
                .gap_2()
                .items_center()
                .justify_center()
                .child(Label::new(SharedString::from(message)).color(Color::Muted));
            if matches!(store_state.clone(), Some((SolutionState::Untrusted, _))) {
                container = container.child(
                    Button::new("solution-trust", "Trust")
                        .on_click(cx.listener(|this, _, _, cx| this.trust_workspace(cx))),
                );
            }
            container.into_any_element()
        } else if self.candidates.len() > 1 && self.rows.is_empty() {
            self.render_chooser(cx).into_any_element()
        } else if let Some(message) = self.status_message.clone() {
            self.render_empty_state(message.into()).into_any_element()
        } else if let Some((_, Some(error))) = store_state {
            v_flex()
                .size_full()
                .p_4()
                .gap_2()
                .items_center()
                .justify_center()
                .child(Label::new(SharedString::from(error)).color(Color::Muted))
                .child(
                    Button::new("solution-retry", "Retry")
                        .on_click(cx.listener(|this, _, _, cx| this.retry(cx))),
                )
                .into_any_element()
        } else if self.rows.is_empty() {
            self.render_empty_state("No solution is loaded.".into())
                .into_any_element()
        } else {
            let row_count = self.rows.len();
            uniform_list(
                "solution-explorer-rows",
                row_count,
                cx.processor(|this, range: std::ops::Range<usize>, _window, cx| {
                    let rows = this.rows.clone();
                    range
                        .filter_map(|index| rows.get(index).cloned())
                        .map(|row| this.render_row(row, cx).into_any_element())
                        .collect()
                }),
            )
            .size_full()
            .track_scroll(&self.scroll_handle)
            .into_any_element()
        };

        v_flex()
            .key_context("SolutionExplorer")
            .size_full()
            .bg(cx.theme().colors().panel_background)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::select_next))
            .on_action(cx.listener(Self::select_previous))
            .on_action(cx.listener(Self::expand_selected_entry))
            .on_action(cx.listener(Self::collapse_selected_entry))
            .on_action(cx.listener(Self::open_selected_entry))
            .on_action(cx.listener(Self::reveal_active_file))
            .child(header)
            .child(div().flex_1().min_h_0().w_full().child(body))
            .children(self.context_menu.as_ref().map(|context_menu| {
                deferred(
                    anchored()
                        .position(context_menu.position)
                        .child(context_menu.menu.clone()),
                )
                .with_priority(3)
            }))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use solution::{PROTOCOL_VERSION, SolutionSnapshot};

    use super::*;

    fn snapshot(ids: &[&str]) -> SolutionSnapshot {
        let projects = ids
            .iter()
            .map(|id| {
                json!({
                    "id": id,
                    "kind": "project",
                    "name": id,
                    "children": [{
                        "id": format!("doc:{id}:Program.cs"),
                        "kind": "document",
                        "name": "Program.cs",
                        "logicalPath": "Program.cs",
                        "physicalPath": format!("/repo/{id}/Program.cs")
                    }]
                })
            })
            .collect::<Vec<_>>();
        SolutionSnapshot::parse(
            &serde_json::to_vec(&json!({
                "protocolVersion": PROTOCOL_VERSION,
                "generation": 1,
                "solutionPath": "/repo/App.sln",
                "name": "App",
                "format": "sln",
                "rootDirectory": "/repo",
                "fingerprint": "abc",
                "projects": projects,
            }))
            .unwrap(),
        )
        .unwrap()
    }

    fn project_json(index: usize, documents: usize) -> serde_json::Value {
        let id = format!("proj:{index}");
        let children = (0..documents)
            .map(|document| {
                json!({
                    "id": format!("doc:{index}:File{document}.cs"),
                    "kind": "document",
                    "name": format!("File{document}.cs"),
                    "logicalPath": format!("File{document}.cs"),
                    "physicalPath": format!("/repo/P{index}/File{document}.cs"),
                    "isVirtual": document == 0,
                    "isLinked": document == 1,
                })
            })
            .collect::<Vec<_>>();
        json!({
            "id": id,
            "kind": "project",
            "name": format!("P{index}"),
            "diagnostics": if index == 0 {
                vec![json!({ "severity": "error", "message": "project failed to load" })]
            } else {
                Vec::new()
            },
            "children": children,
        })
    }

    fn large_snapshot(projects: usize, documents: usize) -> SolutionSnapshot {
        let projects = (0..projects)
            .map(|index| project_json(index, documents))
            .collect::<Vec<_>>();
        SolutionSnapshot::parse(
            &serde_json::to_vec(&json!({
                "protocolVersion": PROTOCOL_VERSION,
                "generation": 1,
                "solutionPath": "/repo/App.sln",
                "name": "App",
                "format": "sln",
                "rootDirectory": "/repo",
                "fingerprint": "abc",
                "projects": projects,
            }))
            .unwrap(),
        )
        .unwrap()
    }

    const ALL_ROWS: RowFilter = RowFilter {
        show_project_references: true,
        show_package_references: true,
    };

    #[test]
    fn only_visible_rows_are_flattened_for_a_large_solution() {
        let snapshot = large_snapshot(1000, 5);

        let rows = visible_rows(&snapshot, &HashSet::new(), ALL_ROWS);
        assert_eq!(rows.len(), 1000);

        let expanded = HashSet::from([NodeId::new("proj:7")]);
        let rows = visible_rows(&snapshot, &expanded, ALL_ROWS);
        assert_eq!(rows.len(), 1005);
        assert_eq!(
            rows.iter().filter(|row| row.depth == 1).count(),
            5,
            "only the expanded project contributes child rows"
        );
    }

    #[test]
    fn virtual_linked_and_failed_nodes_keep_their_state() {
        let snapshot = large_snapshot(2, 2);
        let expanded = HashSet::from([NodeId::new("proj:0")]);
        let rows = visible_rows(&snapshot, &expanded, ALL_ROWS);

        let project = rows.first().unwrap();
        assert!(project.has_error);

        let virtual_row = rows
            .iter()
            .find(|row| row.id == NodeId::new("doc:0:File0.cs"))
            .unwrap();
        assert!(virtual_row.is_virtual);

        let linked_row = rows
            .iter()
            .find(|row| row.id == NodeId::new("doc:0:File1.cs"))
            .unwrap();
        assert!(linked_row.is_linked);
    }

    #[test]
    fn folders_sort_before_files_and_siblings_are_alphabetical() {
        let snapshot = SolutionSnapshot::parse(
            &serde_json::to_vec(&json!({
                "protocolVersion": PROTOCOL_VERSION,
                "generation": 1,
                "solutionPath": "/repo/App.sln",
                "name": "App",
                "format": "sln",
                "rootDirectory": "/repo",
                "fingerprint": "abc",
                "projects": [{
                    "id": "proj:app",
                    "kind": "project",
                    "name": "App",
                    "physicalPath": "/repo/App/App.csproj",
                    "children": [
                        {
                            "id": "pkg:app:Newtonsoft.Json",
                            "kind": "packageReference",
                            "name": "Newtonsoft.Json"
                        },
                        {
                            "id": "doc:app:Zeta.cs",
                            "kind": "document",
                            "name": "Zeta.cs",
                            "physicalPath": "/repo/App/Zeta.cs"
                        },
                        {
                            "id": "folder:app:src",
                            "kind": "folder",
                            "name": "src",
                            "physicalPath": "/repo/App/src",
                            "children": [{
                                "id": "doc:app:src/A.cs",
                                "kind": "document",
                                "name": "A.cs",
                                "physicalPath": "/repo/App/src/A.cs"
                            }]
                        },
                        {
                            "id": "doc:app:Alpha.cs",
                            "kind": "document",
                            "name": "Alpha.cs",
                            "physicalPath": "/repo/App/Alpha.cs"
                        },
                        {
                            "id": "ref:app:lib",
                            "kind": "projectReference",
                            "name": "Lib"
                        }
                    ]
                }]
            }))
            .unwrap(),
        )
        .unwrap();

        let expanded = HashSet::from([NodeId::new("proj:app"), NodeId::new("folder:app:src")]);
        let rows = visible_rows(&snapshot, &expanded, ALL_ROWS);
        let names: Vec<&str> = rows.iter().map(|row| row.name.as_ref()).collect();
        assert_eq!(
            names,
            vec![
                "App",
                "src",
                "A.cs",
                "Alpha.cs",
                "Zeta.cs",
                "Lib",
                "Newtonsoft.Json"
            ]
        );

        let default_filter = RowFilter {
            show_project_references: false,
            show_package_references: false,
        };
        let rows = visible_rows(&snapshot, &expanded, default_filter);
        let names: Vec<&str> = rows.iter().map(|row| row.name.as_ref()).collect();
        assert_eq!(
            names,
            vec!["App", "src", "A.cs", "Alpha.cs", "Zeta.cs"],
            "references and packages are hidden by default"
        );
    }

    #[test]
    fn build_and_run_arguments_are_passed_without_a_shell() {
        let project = std::path::Path::new("/repo/My App/My;App.csproj");
        let build = build_arguments(project, "Debug", "Any CPU", Some("net10.0"));
        assert_eq!(
            build,
            vec![
                "build",
                "/repo/My App/My;App.csproj",
                "-c",
                "Debug",
                "-p:Platform=Any CPU",
                "--nologo",
                "-f",
                "net10.0"
            ]
        );

        let run = run_arguments(
            project,
            "Release",
            "x64",
            None,
            &["--flag with space".to_string()],
        );
        assert_eq!(
            run,
            vec![
                "run",
                "--project",
                "/repo/My App/My;App.csproj",
                "--no-build",
                "-c",
                "Release",
                "-p:Platform=x64",
                "--",
                "--flag with space"
            ]
        );
    }

    #[test]
    fn debug_request_uses_the_built_target_and_working_directory() {
        let target = solution::LaunchTarget {
            project_id: NodeId::new("proj:app"),
            project_path: PathBuf::from("/repo/App/App.csproj"),
            target_framework: Some("net10.0".into()),
            configuration: Some("Debug".into()),
            platform: Some("Any CPU".into()),
            fingerprint: None,
            command: "dotnet".into(),
            arguments: vec!["--fixture".into()],
            working_directory: None,
            output_path: Some(PathBuf::from("/repo/App/bin/Debug/net10.0/App.dll")),
            run_command: None,
            is_runnable: true,
        };
        let config = launch_request_config(&target, std::path::Path::new("/repo"));
        assert_eq!(config["request"], "launch");
        assert_eq!(config["program"], "/repo/App/bin/Debug/net10.0/App.dll");
        assert_eq!(config["cwd"], "/repo");
        assert_eq!(config["args"], serde_json::json!(["--fixture"]));
    }

    #[test]
    fn persisted_selection_accepts_legacy_and_structured_values() {
        let legacy = PersistedSelection::decode("/repo/App.sln").unwrap();
        assert_eq!(legacy.solution, PathBuf::from("/repo/App.sln"));
        assert_eq!(legacy.selection, SolutionSelection::default());

        let structured = PersistedSelection {
            solution: PathBuf::from("/repo/App.sln"),
            selection: SolutionSelection {
                startup_project: Some(NodeId::new("proj:App")),
                configuration: Some("Release".into()),
                platform: Some("Any CPU".into()),
                target_framework: Some("net10.0".into()),
            },
        };
        let encoded = serde_json::to_string(&structured).unwrap();
        let decoded = PersistedSelection::decode(&encoded).unwrap();
        assert_eq!(decoded.solution, structured.solution);
        assert_eq!(decoded.selection, structured.selection);

        assert!(PersistedSelection::decode("not a path? {").is_some());
        assert!(PersistedSelection::decode("{").is_none());
    }

    fn row(kind: NodeKind, has_children: bool, physical_path: Option<&str>) -> Row {
        Row {
            id: NodeId::new("node"),
            kind,
            name: "node".into(),
            depth: 0,
            has_children,
            is_expanded: false,
            has_error: false,
            diagnostics: Vec::new(),
            is_virtual: false,
            is_linked: false,
            physical_path: physical_path.map(PathBuf::from),
        }
    }

    #[test]
    fn folders_toggle_and_documents_open_only_when_they_have_a_physical_path() {
        assert_eq!(
            activation_effect(&row(NodeKind::Folder, true, None)),
            Activation::Toggle
        );
        assert_eq!(
            activation_effect(&row(NodeKind::SolutionFolder, true, None)),
            Activation::Toggle
        );
        assert_eq!(
            activation_effect(&row(NodeKind::Document, false, Some("/repo/App.cs"))),
            Activation::Open(PathBuf::from("/repo/App.cs"))
        );
        assert_eq!(
            activation_effect(&row(NodeKind::Document, false, None)),
            Activation::None
        );
        assert_eq!(
            activation_effect(&row(NodeKind::PackageReference, false, None)),
            Activation::None
        );
    }

    #[test]
    fn pruning_keeps_existing_nodes_and_reports_stale_selection() {
        let before = snapshot(&["proj:a", "proj:b"]);
        let after = snapshot(&["proj:b"]);

        let mut expanded = HashSet::from([NodeId::new("proj:a"), NodeId::new("proj:b")]);
        let mut selected = Some(NodeId::new("doc:proj:a:Program.cs"));
        assert!(prune_panel_state(&after, &mut expanded, &mut selected));
        assert_eq!(selected, None);
        assert_eq!(expanded, HashSet::from([NodeId::new("proj:b")]));

        let mut expanded = HashSet::new();
        let mut selected = Some(NodeId::new("proj:b"));
        assert!(!prune_panel_state(&after, &mut expanded, &mut selected));
        assert_eq!(selected, Some(NodeId::new("proj:b")));

        // Reordering projects keeps ids and therefore selection/expansion.
        let reordered = snapshot(&["proj:b", "proj:a"]);
        let mut expanded = HashSet::from([NodeId::new("proj:a")]);
        let mut selected = Some(NodeId::new("doc:proj:a:Program.cs"));
        assert!(!prune_panel_state(&reordered, &mut expanded, &mut selected));
        assert_eq!(selected, Some(NodeId::new("doc:proj:a:Program.cs")));
        assert_eq!(expanded, HashSet::from([NodeId::new("proj:a")]));

        let _ = before;
    }
}

#[cfg(test)]
mod gpui_tests {
    use gpui::{TestAppContext, VisualTestContext};
    use project::{FakeFs, Project};
    use serde_json::json;
    use settings::SettingsStore;
    use workspace::MultiWorkspace;

    use super::*;

    fn init(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let settings_store = SettingsStore::test(cx);
            cx.set_global(settings_store);
            theme_settings::init(theme::LoadThemes::JustBase, cx);
            super::init(cx);
        });
    }

    #[gpui::test]
    async fn panel_starts_closed_and_adding_it_keeps_other_panels(cx: &mut TestAppContext) {
        init(cx);

        let fs = FakeFs::new(cx.executor());
        fs.insert_tree("/root", json!({ "App.sln": "" })).await;
        let project = Project::test(fs, ["/root".as_ref()], cx).await;
        let window = cx.add_window(|window, cx| MultiWorkspace::test_new(project, window, cx));
        let workspace = window
            .read_with(cx, |multi, _| multi.workspace().clone())
            .unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);

        let (panel, starts_open) = workspace.update_in(&mut cx, |workspace, window, cx| {
            assert!(workspace.panel::<SolutionExplorer>(cx).is_none());

            let panel = cx.new(|cx| SolutionExplorer::new(workspace, window, cx));
            let starts_open = panel.read(cx).starts_open(window, cx);
            workspace.add_panel(panel.clone(), window, cx);
            (panel, starts_open)
        });

        assert!(!starts_open, "Solution Explorer must not open on startup");
        assert!(workspace.read_with(&cx, |workspace, cx| {
            workspace.panel::<SolutionExplorer>(cx).is_some()
        }));

        // Focusing the panel must not close or replace it or any other panel.
        workspace.update_in(&mut cx, |workspace, window, cx| {
            workspace.toggle_panel_focus::<SolutionExplorer>(window, cx);
        });
        assert!(workspace.read_with(&cx, |workspace, cx| {
            workspace.panel::<SolutionExplorer>(cx).is_some()
        }));

        // Toggling focus again leaves the panel registered with its own state.
        workspace.update_in(&mut cx, |workspace, window, cx| {
            workspace.toggle_panel_focus::<SolutionExplorer>(window, cx);
        });
        assert!(workspace.read_with(&cx, |workspace, cx| {
            workspace.panel::<SolutionExplorer>(cx).is_some()
        }));
        let _ = panel;
    }

    #[gpui::test]
    async fn cancelling_a_confirmation_changes_nothing(cx: &mut TestAppContext) {
        init(cx);

        let fs = FakeFs::new(cx.executor());
        fs.insert_tree("/root", json!({ "App.sln": "" })).await;
        let project = Project::test(fs, ["/root".as_ref()], cx).await;
        let window = cx.add_window(|window, cx| MultiWorkspace::test_new(project, window, cx));
        let workspace = window
            .read_with(cx, |multi, _| multi.workspace().clone())
            .unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);

        let panel = workspace.update_in(&mut cx, |workspace, window, cx| {
            let panel = cx.new(|cx| SolutionExplorer::new(workspace, window, cx));
            workspace.add_panel(panel.clone(), window, cx);
            panel
        });

        panel.update(&mut cx, |panel, cx| {
            panel.request_confirmation(
                "Delete",
                vec![PathBuf::from("/root/App/File.cs")],
                Some("unsaved changes".into()),
                Operation::DeleteConfiguration {
                    name: "Debug".to_string(),
                },
                cx,
            );
            assert!(panel.confirmation.is_some());
            panel.cancel_confirmation(cx);
            assert!(panel.confirmation.is_none());
            assert!(panel.operation_log.is_empty());
        });
    }
}
