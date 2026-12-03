use crate::{
    branch_diff::BranchDiff,
    changed_files::{ChangedFileEntry, ChangedFiles, render_changed_files},
};
use git::repository::RepoPath;
use gpui::{
    Action, App, Context, Entity, EventEmitter, FocusHandle, Focusable, Pixels, Render,
    SharedString, Subscription, WeakEntity, Window, actions, px,
};
use project::{
    Project,
    git_store::{
        Repository,
        diff_buffer_list::{self, DiffBase},
    },
};
use ui::{IconName, prelude::*};
use workspace::{
    Workspace,
    dock::{DockPosition, Panel, PanelEvent},
};

const PANEL_KEY: &str = "CompareWithLocalPanel";

actions!(
    changed_files_panel,
    [
        /// Focuses the Compare with Local panel.
        ToggleFocus,
        /// Toggles the Compare with Local panel.
        Toggle,
    ]
);

pub struct ChangedFilesPanel {
    project: Entity<Project>,
    workspace: WeakEntity<Workspace>,
    focus_handle: FocusHandle,
    position: DockPosition,
    active: Option<ActiveComparison>,
}

struct ActiveComparison {
    repository: Entity<Repository>,
    commit_sha: SharedString,
    diff_list: Entity<diff_buffer_list::DiffBufferList>,
    changed_files: Entity<ChangedFiles>,
    _subscription: Subscription,
}

impl ChangedFilesPanel {
    fn new(
        project: Entity<Project>,
        workspace: WeakEntity<Workspace>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            project,
            workspace,
            focus_handle: cx.focus_handle(),
            position: DockPosition::Left,
            active: None,
        }
    }

    pub(crate) fn show(
        workspace: &mut Workspace,
        project: Entity<Project>,
        repository: Entity<Repository>,
        commit_sha: SharedString,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        let panel = match workspace.panel::<Self>(cx) {
            Some(panel) => panel,
            None => {
                let workspace_handle = cx.entity().downgrade();
                let panel: Entity<Self> =
                    cx.new::<Self>(move |cx| Self::new(project.clone(), workspace_handle, cx));
                workspace.add_panel(panel.clone(), window, cx);
                panel
            }
        };
        panel.update(cx, |panel, cx| {
            panel.set_comparison(repository, commit_sha, cx);
        });
        workspace.reveal_panel::<Self>(window, cx);
    }

    fn set_comparison(
        &mut self,
        repository: Entity<Repository>,
        commit_sha: SharedString,
        cx: &mut Context<Self>,
    ) {
        if self.active.as_ref().is_some_and(|active| {
            active.commit_sha == commit_sha
                && active.repository.read(cx).id == repository.read(cx).id
        }) {
            return;
        }

        let git_store = self.project.read(cx).git_store().clone();
        let diff_list = cx.new(|cx| {
            diff_buffer_list::DiffBufferList::new(
                DiffBase::Commit {
                    commit_sha: commit_sha.clone(),
                },
                git_store,
                Some(repository.clone()),
                cx,
            )
        });
        let changed_files = {
            let panel = cx.weak_entity();
            cx.new(|_| {
                ChangedFiles::new(move |path, window, cx| {
                    panel
                        .update(cx, |panel, cx| panel.open_file(path.clone(), window, cx))
                        .ok();
                })
            })
        };
        let subscription = cx.subscribe(&diff_list, |this, _, event, cx| {
            if matches!(event, diff_buffer_list::BranchDiffEvent::FileListChanged) {
                this.sync_entries(cx);
            }
        });

        self.active = Some(ActiveComparison {
            repository,
            commit_sha,
            diff_list,
            changed_files,
            _subscription: subscription,
        });
        self.sync_entries(cx);
        cx.notify();
    }

    pub(crate) fn open_file(
        &mut self,
        path: RepoPath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(active) = &self.active else {
            return;
        };
        let repository = active.repository.clone();
        let commit_sha = active.commit_sha.clone();
        let changed_files = active.changed_files.clone();
        let project = self.project.clone();
        let selected_path = path.clone();
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };

        workspace.update(cx, move |workspace, cx| {
            BranchDiff::deploy_commit_local_file(
                workspace, project, repository, commit_sha, path, window, cx,
            );
        });
        changed_files.update(cx, |changed_files, cx| {
            changed_files.set_selected_path(Some(selected_path), cx);
        });
    }

    fn sync_entries(&mut self, cx: &mut Context<Self>) {
        let Some(active) = &self.active else {
            return;
        };
        let Some(statuses) = active.diff_list.read(cx).statuses_by_path() else {
            return;
        };
        let entries = statuses
            .iter()
            .map(|entry| {
                ChangedFileEntry::from_path_and_status(entry.repo_path.clone(), entry.status)
            })
            .collect::<Vec<_>>();
        active.changed_files.update(cx, |changed_files, cx| {
            if changed_files.set_entries(entries) {
                cx.notify();
            }
        });
        cx.notify();
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn active_commit_sha(&self) -> Option<&SharedString> {
        self.active.as_ref().map(|active| &active.commit_sha)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn changed_files(&self) -> Option<Entity<ChangedFiles>> {
        self.active
            .as_ref()
            .map(|active| active.changed_files.clone())
    }
}

impl EventEmitter<PanelEvent> for ChangedFilesPanel {}

impl Focusable for ChangedFilesPanel {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ChangedFilesPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let active = self
            .active
            .as_ref()
            .map(|active| active.changed_files.clone());
        let mut panel = v_flex()
            .size_full()
            .track_focus(&self.focus_handle)
            .bg(cx.theme().colors().panel_background);

        if let Some(changed_files) = active {
            panel = panel.child(render_changed_files(&changed_files, window, cx));
        } else {
            panel = panel.child(
                v_flex().size_full().items_center().justify_center().child(
                    Label::new("Compare a commit with local changes")
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                ),
            );
        }
        panel
    }
}

impl Panel for ChangedFilesPanel {
    fn position(&self, _: &Window, _cx: &App) -> DockPosition {
        self.position
    }

    fn position_is_valid(&self, position: DockPosition) -> bool {
        matches!(position, DockPosition::Left | DockPosition::Right)
    }

    fn set_position(&mut self, position: DockPosition, _: &mut Window, _: &mut Context<Self>) {
        if self.position_is_valid(position) {
            self.position = position;
        }
    }

    fn default_size(&self, _: &Window, _: &App) -> Pixels {
        px(280.)
    }

    fn icon(&self, _: &Window, _cx: &App) -> Option<IconName> {
        Some(IconName::ListTree)
    }

    fn icon_tooltip(&self, _: &Window, _: &App) -> Option<&'static str> {
        Some("Compare with Local")
    }

    fn toggle_action(&self) -> Box<dyn Action> {
        Box::new(ToggleFocus)
    }

    fn activation_priority(&self) -> u32 {
        2
    }

    fn persistent_name() -> &'static str {
        "Compare with Local"
    }

    fn panel_key() -> &'static str {
        PANEL_KEY
    }
}
