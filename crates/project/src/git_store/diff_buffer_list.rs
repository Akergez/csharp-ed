use anyhow::Result;
use buffer_diff::BufferDiff;
use collections::{HashMap, HashSet};
use futures::{FutureExt, StreamExt, future::LocalBoxFuture};
use git::{
    repository::RepoPath,
    status::{DiffTreeType, FileStatus, StatusCode, TrackedStatus, TreeDiff, TreeDiffStatus},
};
use gpui::{
    App, AsyncApp, Context, Entity, EventEmitter, SharedString, Subscription, Task, WeakEntity,
};

use language::Buffer;
use sum_tree::SumTree;
use text::BufferId;
use util::ResultExt;
use ztracing::instrument;

use crate::{
    ConflictSet,
    git_store::{
        GitStore, GitStoreEvent, Repository, RepositoryEvent, RepositorySnapshot, StatusEntry,
    },
};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum DiffBase {
    Head,
    Index,
    Staged,
    Merge {
        base_ref: SharedString,
    },
    /// Compares a specific commit directly with the current working tree.
    Commit {
        commit_sha: SharedString,
    },
}

impl DiffBase {
    pub fn is_merge_base(&self) -> bool {
        matches!(self, DiffBase::Merge { .. })
    }

    /// Whether this base lists files through a tree diff rather than only
    /// repository status entries.
    pub fn uses_tree_diff(&self) -> bool {
        matches!(self, DiffBase::Merge { .. } | DiffBase::Commit { .. })
    }
}

pub struct DiffBufferList {
    diff_base: DiffBase,
    repo: Option<Entity<Repository>>,
    git_store: WeakEntity<GitStore>,
    committed_tree_diff: Option<TreeDiff>,
    tree_diff: Option<TreeDiff>,
    statuses_by_path: Option<SumTree<StatusEntry>>,
    tree_diff_base_task: Option<Task<()>>,
    tree_diff_error: Option<SharedString>,
    _subscription: Subscription,
    update_needed: postage::watch::Sender<()>,
    _task: Task<()>,
}

pub enum BranchDiffEvent {
    FileListChanged,
    DiffBaseChanged,
}

impl EventEmitter<BranchDiffEvent> for DiffBufferList {}

impl DiffBufferList {
    pub fn new(
        source: DiffBase,
        git_store: Entity<GitStore>,
        repo: Option<Entity<Repository>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let repo = repo.or_else(|| git_store.read(cx).active_repository());
        let git_store_subscription = cx.subscribe(&git_store, move |this, _, event, cx| {
            let should_update = match event {
                GitStoreEvent::ActiveRepositoryChanged(new_repo_id) => {
                    this.repo.is_none() && new_repo_id.is_some()
                }
                GitStoreEvent::RepositoryUpdated(
                    event_repo_id,
                    RepositoryEvent::StatusesChanged
                    | RepositoryEvent::HeadChanged
                    | RepositoryEvent::BranchListChanged,
                    _,
                ) => this
                    .repo
                    .as_ref()
                    .is_some_and(|repo| repo.read(cx).snapshot().id == *event_repo_id),
                _ => false,
            };

            if should_update {
                // Merge-base and commit-local lists refresh after the tree diff
                // reloads; other bases have no tree diff, so notify consumers
                // immediately.
                if !this.diff_base.uses_tree_diff() {
                    cx.emit(BranchDiffEvent::FileListChanged);
                }
                *this.update_needed.borrow_mut() = ();
            }
        });

        let (send, recv) = postage::watch::channel::<()>();
        let worker =
            cx.spawn(async move |this, cx| Self::handle_status_updates(this, recv, cx).await);

        Self {
            diff_base: source,
            repo,
            git_store: git_store.downgrade(),
            committed_tree_diff: None,
            tree_diff: None,
            statuses_by_path: None,
            tree_diff_base_task: None,
            tree_diff_error: None,
            _subscription: git_store_subscription,
            _task: worker,
            update_needed: send,
        }
    }

    pub fn diff_base(&self) -> &DiffBase {
        &self.diff_base
    }

    pub fn set_repo(&mut self, repo: Option<Entity<Repository>>, cx: &mut Context<Self>) {
        let same_repo = match (self.repo.as_ref(), repo.as_ref()) {
            (Some(current), Some(new)) => current.read(cx).id == new.read(cx).id,
            (None, None) => true,
            _ => false,
        };
        if same_repo {
            return;
        }

        self.repo = repo;
        self.committed_tree_diff = None;
        self.tree_diff = None;
        self.statuses_by_path = None;
        self.tree_diff_base_task = None;
        self.tree_diff_error = None;
        cx.emit(BranchDiffEvent::FileListChanged);
        *self.update_needed.borrow_mut() = ();
    }

    pub fn set_diff_base(&mut self, diff_base: DiffBase, cx: &mut Context<Self>) {
        if self.diff_base == diff_base {
            *self.update_needed.borrow_mut() = ();
            return;
        }

        self.committed_tree_diff = None;
        self.tree_diff = None;
        self.statuses_by_path = None;
        self.tree_diff_base_task = None;
        self.tree_diff_error = None;
        self.diff_base = diff_base;

        cx.emit(BranchDiffEvent::DiffBaseChanged);
        *self.update_needed.borrow_mut() = ();
    }

    pub async fn handle_status_updates(
        this: WeakEntity<Self>,
        mut recv: postage::watch::Receiver<()>,
        cx: &mut AsyncApp,
    ) {
        this.update(cx, |this, cx| this.spawn_reload_tree_diff(cx))
            .log_err();
        while recv.next().await.is_some() {
            let Ok(()) = this.update(cx, |this, cx| {
                if this.repo.is_none() {
                    this.repo = this
                        .git_store
                        .upgrade()
                        .and_then(|git_store| git_store.read(cx).active_repository());
                }
                this.spawn_reload_tree_diff(cx);
            }) else {
                return;
            };
        }
    }

    pub fn status_for_buffer_id(&self, buffer_id: BufferId, cx: &App) -> Option<FileStatus> {
        let git_store = self.git_store.upgrade()?;
        let (repo, path) = git_store
            .read(cx)
            .repository_and_path_for_buffer_id(buffer_id, cx)?;
        (self.repo() == Some(&repo))
            .then(|| self.status_for_path(&path, cx))
            .flatten()
    }

    pub fn status_for_path(&self, path: &RepoPath, cx: &App) -> Option<FileStatus> {
        if let DiffBase::Commit { .. } = self.diff_base {
            return self
                .statuses_by_path
                .as_ref()
                .and_then(|statuses| statuses.iter().find(|entry| &entry.repo_path == path))
                .map(|entry| entry.status);
        }
        let repo_status = self
            .repo
            .as_ref()
            .and_then(|repo| repo.read(cx).status_for_path(path))
            .map(|entry| entry.status);
        if repo_status.is_some_and(|status| {
            status_overrides_tree(
                status,
                self.committed_tree_diff
                    .as_ref()
                    .and_then(|diff| diff.entries.get(path)),
            )
        }) {
            return repo_status;
        }
        self.tree_diff
            .as_ref()
            .and_then(|diff| diff.entries.get(path))
            .map(diff_status_to_file_status)
    }

    pub fn statuses_by_path(&self) -> Option<SumTree<StatusEntry>> {
        self.statuses_by_path.clone()
    }

    pub fn base_oid_for_path(&self, path: &RepoPath) -> Option<Option<git::Oid>> {
        let status = self
            .tree_diff
            .as_ref()
            .and_then(|diff| diff.entries.get(path))
            .or_else(|| {
                self.committed_tree_diff
                    .as_ref()
                    .and_then(|diff| diff.entries.get(path))
            });
        let Some(status) = status else {
            if matches!(self.diff_base, DiffBase::Commit { .. })
                && self
                    .statuses_by_path
                    .as_ref()
                    .is_some_and(|statuses| statuses.iter().any(|entry| &entry.repo_path == path))
            {
                return Some(None);
            }
            return None;
        };
        Some(match status {
            TreeDiffStatus::Added => None,
            TreeDiffStatus::Modified { old } | TreeDiffStatus::Deleted { old } => Some(*old),
        })
    }

    fn spawn_reload_tree_diff(&mut self, cx: &mut Context<Self>) {
        if !self.diff_base.uses_tree_diff() {
            return;
        }

        let task = cx.spawn(async move |this, cx| {
            let Err(error) = Self::reload_tree_diff(this.clone(), cx).await else {
                return;
            };
            log::error!("failed to load tree diff: {error:#}");
            let error = SharedString::from(format!("{error:#}"));
            this.update(cx, |this, cx| {
                // Reloads retry on every status change. Announcing the same
                // failure each time would refresh every consumer, including
                // editor gutters when this is the display diff.
                if this.tree_diff_error.as_ref() != Some(&error) {
                    this.tree_diff_error = Some(error);
                    cx.emit(BranchDiffEvent::FileListChanged);
                }
            })
            .log_err();
        });

        self.tree_diff_base_task = Some(task);
        cx.notify();
    }

    /// The error from the last failed tree diff reload, such as a base ref
    /// that no longer exists.
    pub fn tree_diff_error(&self) -> Option<&SharedString> {
        self.tree_diff_error.as_ref()
    }

    /// Whether a tree-backed list is still waiting for its first tree diff, so
    /// `load_buffers` can't list any files yet.
    pub fn is_awaiting_tree_diff(&self) -> bool {
        self.diff_base.uses_tree_diff()
            && self.repo.is_some()
            && self.tree_diff.is_none()
            && self.tree_diff_error.is_none()
    }

    pub fn is_tree_base_loading(&self) -> bool {
        self.tree_diff_base_task
            .as_ref()
            .is_some_and(|task| !task.is_ready())
    }

    pub async fn reload_tree_diff(this: WeakEntity<Self>, cx: &mut AsyncApp) -> Result<()> {
        let plan = this.update(cx, |this, cx| {
            let Some(repo) = this.repo.as_ref() else {
                this.committed_tree_diff.take();
                this.tree_diff.take();
                this.statuses_by_path.take();
                return None;
            };
            let diff_base = this.diff_base.clone();
            let (committed_task, worktree_task) = repo.update(cx, |repo, cx| match &diff_base {
                DiffBase::Merge { base_ref } => (
                    Some(repo.diff_tree(
                        DiffTreeType::MergeBase {
                            base: base_ref.clone(),
                            head: "HEAD".into(),
                        },
                        cx,
                    )),
                    Some(repo.diff_tree(
                        DiffTreeType::MergeBaseWithWorktree {
                            base: base_ref.clone(),
                        },
                        cx,
                    )),
                ),
                DiffBase::Commit { commit_sha } => (
                    None,
                    Some(repo.diff_tree(
                        DiffTreeType::WithWorktree {
                            base: commit_sha.clone(),
                        },
                        cx,
                    )),
                ),
                DiffBase::Head | DiffBase::Index | DiffBase::Staged => (None, None),
            });
            Some((diff_base, committed_task, worktree_task))
        })?;
        let Some((diff_base, committed_task, worktree_task)) = plan else {
            return Ok(());
        };

        let Some(worktree_task) = worktree_task else {
            return Ok(());
        };
        let tree_diff = worktree_task.await??;
        let committed_tree_diff = match committed_task {
            Some(task) => Some(task.await??),
            None => None,
        };
        this.update(cx, |this, cx| {
            let statuses_by_path = this.repo.as_ref().and_then(|repo| match diff_base {
                DiffBase::Merge { .. } => committed_tree_diff.as_ref().map(|committed| {
                    build_statuses(&repo.read(cx).snapshot, committed, &tree_diff)
                }),
                DiffBase::Commit { .. } => {
                    Some(build_commit_statuses(&repo.read(cx).snapshot, &tree_diff))
                }
                DiffBase::Head | DiffBase::Index | DiffBase::Staged => None,
            });
            this.committed_tree_diff = committed_tree_diff;
            this.tree_diff = Some(tree_diff);
            this.statuses_by_path = statuses_by_path;
            this.tree_diff_error = None;
            cx.emit(BranchDiffEvent::FileListChanged);
            cx.notify();
        })
    }

    pub fn repo(&self) -> Option<&Entity<Repository>> {
        self.repo.as_ref()
    }

    #[instrument(skip_all)]
    pub fn load_buffers(&mut self, cx: &mut Context<Self>) -> Vec<DiffBuffer> {
        let mut output = Vec::default();
        let Some(repo) = self.repo.clone() else {
            return output;
        };
        if self.diff_base.uses_tree_diff() && self.tree_diff.is_none() {
            return output;
        }

        let Some(git_store) = self.git_store.upgrade() else {
            return output;
        };
        if matches!(self.diff_base, DiffBase::Commit { .. }) {
            return self.load_commit_buffers(&repo, &git_store, cx);
        }
        {
            let mut seen = HashSet::default();

            for item in repo.read(cx).cached_status() {
                let status = match self.diff_base {
                    DiffBase::Head => Some(item.status),
                    DiffBase::Index => item.status.staging().has_unstaged().then_some(item.status),
                    DiffBase::Staged => item.status.staging().has_staged().then_some(item.status),
                    DiffBase::Merge { .. } => status_overrides_tree(
                        item.status,
                        self.committed_tree_diff
                            .as_ref()
                            .and_then(|diff| diff.entries.get(&item.repo_path)),
                    )
                    .then_some(item.status),
                    DiffBase::Commit { .. } => None,
                };
                let Some(status) = status.filter(|status| status.has_changes()) else {
                    continue;
                };
                seen.insert(item.repo_path.clone());

                let Some(project_path) =
                    repo.read(cx).repo_path_to_project_path(&item.repo_path, cx)
                else {
                    continue;
                };
                let branch_diff = self
                    .tree_diff
                    .as_ref()
                    .and_then(|tree| tree.entries.get(&item.repo_path))
                    .cloned();
                let task = Self::load_buffer(
                    self.diff_base.clone(),
                    branch_diff,
                    project_path,
                    repo.clone(),
                    git_store.clone(),
                    cx,
                );

                output.push(DiffBuffer {
                    repo_path: item.repo_path,
                    load: task,
                    file_status: status,
                });
            }
            let Some(tree_diff) = self.tree_diff.as_ref() else {
                output.sort_by(|left, right| left.repo_path.cmp(&right.repo_path));
                return output;
            };

            for (path, branch_diff) in tree_diff.entries.iter() {
                if seen.contains(path) {
                    continue;
                }

                let Some(project_path) = repo.read(cx).repo_path_to_project_path(path, cx) else {
                    continue;
                };
                let task = Self::load_buffer(
                    self.diff_base.clone(),
                    Some(branch_diff.clone()),
                    project_path,
                    repo.clone(),
                    git_store.clone(),
                    cx,
                );

                output.push(DiffBuffer {
                    repo_path: path.clone(),
                    load: task,
                    file_status: diff_status_to_file_status(branch_diff),
                });
            }
        }
        output.sort_by(|left, right| left.repo_path.cmp(&right.repo_path));
        output
    }

    /// Builds commit-local buffers from the direct commit-to-worktree tree
    /// diff, overlaying repository status so untracked additions and conflicts
    /// appear exactly once with a status relative to the selected commit.
    fn load_commit_buffers(
        &self,
        repo: &Entity<Repository>,
        git_store: &Entity<GitStore>,
        cx: &mut Context<Self>,
    ) -> Vec<DiffBuffer> {
        let Some(tree_diff) = self.tree_diff.as_ref() else {
            return Vec::new();
        };
        let repo_snapshot = repo.read(cx);
        let mut entries: std::collections::BTreeMap<
            RepoPath,
            (Option<TreeDiffStatus>, FileStatus),
        > = std::collections::BTreeMap::new();

        for (path, status) in tree_diff.entries.iter() {
            entries.insert(
                path.clone(),
                (Some(status.clone()), diff_status_to_file_status(status)),
            );
        }

        for item in repo_snapshot.cached_status() {
            match entries.get_mut(&item.repo_path) {
                Some((tree_status, file_status)) => {
                    // A path that still exists on disk but was removed from
                    // the index is reported as deleted by `git diff <commit>`.
                    // Keep comparing the commit blob against the local file.
                    if let Some(TreeDiffStatus::Deleted { old }) = tree_status
                        && item.status.is_untracked()
                    {
                        *tree_status = Some(TreeDiffStatus::Modified { old: *old });
                        *file_status = FileStatus::Tracked(TrackedStatus {
                            index_status: StatusCode::Modified,
                            worktree_status: StatusCode::Modified,
                        });
                    }
                    if item.status.is_conflicted() {
                        *file_status = item.status;
                    }
                }
                None if item.status.is_untracked() || item.status.is_conflicted() => {
                    entries.insert(item.repo_path.clone(), (None, item.status));
                }
                None => {}
            }
        }

        let mut output = Vec::with_capacity(entries.len());
        for (repo_path, (tree_status, file_status)) in entries {
            let Some(project_path) = repo_snapshot.repo_path_to_project_path(&repo_path, cx) else {
                continue;
            };
            let task = Self::load_buffer(
                self.diff_base.clone(),
                tree_status,
                project_path,
                repo.clone(),
                git_store.clone(),
                cx,
            );
            output.push(DiffBuffer {
                repo_path,
                load: task,
                file_status,
            });
        }
        output.sort_by(|left, right| left.repo_path.cmp(&right.repo_path));
        output
    }

    #[instrument(skip_all)]
    fn load_buffer(
        diff_base: DiffBase,
        branch_diff: Option<git::status::TreeDiffStatus>,
        project_path: crate::ProjectPath,
        repo: Entity<Repository>,
        git_store: Entity<GitStore>,
        cx: &Context<Self>,
    ) -> LocalBoxFuture<'static, Result<LoadedDiffBuffer>> {
        let mut cx = cx.to_async();
        async move {
            let cx = &mut cx;
            let buffer = git_store
                .update(cx, |git_store, cx| {
                    git_store.buffer_store.update(cx, |buffer_store, cx| {
                        buffer_store.open_buffer(project_path, cx)
                    })
                })
                .await?;

            let main_buffer = buffer.clone();
            let load_conflict_set = diff_base != DiffBase::Staged;
            let (display_buffer, changes) = match diff_base {
                DiffBase::Head => {
                    let diff = git_store
                        .update(cx, |git_store, cx| {
                            git_store.open_uncommitted_diff(buffer.clone(), cx)
                        })
                        .await?;
                    (buffer, diff)
                }
                DiffBase::Index => {
                    let diff = git_store
                        .update(cx, |git_store, cx| {
                            git_store.open_unstaged_diff(buffer.clone(), cx)
                        })
                        .await?;
                    (buffer, diff)
                }
                DiffBase::Staged => {
                    let (diff, index_buffer) = git_store
                        .update(cx, |git_store, cx| {
                            git_store.open_staged_diff(buffer.clone(), cx)
                        })
                        .await?;
                    (index_buffer, diff)
                }
                DiffBase::Merge { .. } => {
                    let diff = if let Some(entry) = branch_diff {
                        let oid = match entry {
                            git::status::TreeDiffStatus::Added { .. } => None,
                            git::status::TreeDiffStatus::Modified { old, .. }
                            | git::status::TreeDiffStatus::Deleted { old } => Some(old),
                        };
                        git_store
                            .update(cx, |git_store, cx| {
                                git_store.open_diff_since(oid, buffer.clone(), repo, cx)
                            })
                            .await?
                    } else {
                        git_store
                            .update(cx, |git_store, cx| {
                                git_store.open_uncommitted_diff(buffer.clone(), cx)
                            })
                            .await?
                    };
                    (buffer, diff)
                }
                DiffBase::Commit { .. } => {
                    let oid = match branch_diff {
                        Some(git::status::TreeDiffStatus::Modified { old, .. })
                        | Some(git::status::TreeDiffStatus::Deleted { old }) => Some(old),
                        Some(git::status::TreeDiffStatus::Added { .. }) | None => None,
                    };
                    let diff = git_store
                        .update(cx, |git_store, cx| {
                            git_store.open_diff_since(oid, buffer.clone(), repo, cx)
                        })
                        .await?;
                    (buffer, diff)
                }
            };
            let conflict_set = if load_conflict_set {
                Some(
                    git_store
                        .update(cx, |git_store, cx| {
                            git_store.open_conflict_set(main_buffer.clone(), cx)
                        })
                        .await,
                )
            } else {
                None
            };
            Ok(LoadedDiffBuffer {
                display_buffer,
                main_buffer,
                diff: changes,
                conflict_set,
            })
        }
        .boxed_local()
    }
}

fn build_commit_statuses(
    snapshot: &RepositorySnapshot,
    tree_diff: &TreeDiff,
) -> SumTree<StatusEntry> {
    let mut entries = tree_diff
        .entries
        .iter()
        .map(|(repo_path, status)| {
            (
                repo_path.clone(),
                StatusEntry {
                    repo_path: repo_path.clone(),
                    status: diff_status_to_file_status(status),
                    diff_stat: None,
                    staged_diff_stat: None,
                    unstaged_diff_stat: None,
                },
            )
        })
        .collect::<HashMap<_, _>>();
    for entry in snapshot.statuses_by_path.iter() {
        match entries.get_mut(&entry.repo_path) {
            Some(existing) => {
                if let Some(TreeDiffStatus::Deleted { .. }) =
                    tree_diff.entries.get(&entry.repo_path)
                    && entry.status.is_untracked()
                {
                    existing.status = FileStatus::Tracked(TrackedStatus {
                        index_status: StatusCode::Modified,
                        worktree_status: StatusCode::Modified,
                    });
                }
                if entry.status.is_conflicted() {
                    existing.status = entry.status;
                }
            }
            None if entry.status.is_untracked() || entry.status.is_conflicted() => {
                entries.insert(entry.repo_path.clone(), entry.clone());
            }
            None => {}
        }
    }
    let mut entries = entries.into_values().collect::<Vec<_>>();
    entries.sort_by(|left, right| left.repo_path.cmp(&right.repo_path));
    SumTree::from_iter(entries, ())
}

fn build_statuses(
    snapshot: &RepositorySnapshot,
    committed_tree_diff: &TreeDiff,
    tree_diff: &TreeDiff,
) -> SumTree<StatusEntry> {
    let mut entries = tree_diff
        .entries
        .iter()
        .map(|(repo_path, status)| {
            (
                repo_path.clone(),
                StatusEntry {
                    repo_path: repo_path.clone(),
                    status: diff_status_to_file_status(status),
                    diff_stat: None,
                    staged_diff_stat: None,
                    unstaged_diff_stat: None,
                },
            )
        })
        .collect::<HashMap<_, _>>();
    for entry in snapshot.statuses_by_path.iter() {
        if status_overrides_tree(
            entry.status,
            committed_tree_diff.entries.get(&entry.repo_path),
        ) {
            entries.insert(entry.repo_path.clone(), entry.clone());
        }
    }
    let mut entries = entries.into_values().collect::<Vec<_>>();
    entries.sort_by(|left, right| left.repo_path.cmp(&right.repo_path));
    SumTree::from_iter(entries, ())
}

fn status_overrides_tree(status: FileStatus, committed_status: Option<&TreeDiffStatus>) -> bool {
    status.is_conflicted()
        || status.is_untracked()
            && !matches!(committed_status, Some(TreeDiffStatus::Deleted { .. }))
}

fn diff_status_to_file_status(branch_diff: &git::status::TreeDiffStatus) -> FileStatus {
    let file_status = match branch_diff {
        git::status::TreeDiffStatus::Added { .. } => FileStatus::Tracked(TrackedStatus {
            index_status: StatusCode::Added,
            worktree_status: StatusCode::Added,
        }),
        git::status::TreeDiffStatus::Modified { .. } => FileStatus::Tracked(TrackedStatus {
            index_status: StatusCode::Modified,
            worktree_status: StatusCode::Modified,
        }),
        git::status::TreeDiffStatus::Deleted { .. } => FileStatus::Tracked(TrackedStatus {
            index_status: StatusCode::Deleted,
            worktree_status: StatusCode::Deleted,
        }),
    };
    file_status
}

#[derive(Debug)]
pub struct LoadedDiffBuffer {
    pub display_buffer: Entity<Buffer>,
    /// The worktree buffer. Differs from `display_buffer` for staged diffs,
    /// where the index buffer is displayed.
    /// Must be kept, as `GitStore` drops the buffer's diff state once the
    /// worktree buffer is released.
    pub main_buffer: Entity<Buffer>,
    pub diff: Entity<BufferDiff>,
    pub conflict_set: Option<Entity<ConflictSet>>,
}

pub struct DiffBuffer {
    pub repo_path: RepoPath,
    pub file_status: FileStatus,
    /// Not started until polled, so the consumer controls load concurrency.
    pub load: LocalBoxFuture<'static, Result<LoadedDiffBuffer>>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Project;
    use fs::FakeFs;
    use gpui::{AppContext as _, TestAppContext};
    use serde_json::json;
    use settings::SettingsStore;
    use std::path::Path;
    use util::path;

    fn init_test(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let settings_store = SettingsStore::test(cx);
            cx.set_global(settings_store);
        });
    }

    #[gpui::test]
    async fn test_commit_local_lists_direct_diff_and_untracked_paths(cx: &mut TestAppContext) {
        init_test(cx);
        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(
            path!("/project"),
            json!({
                ".git": {},
                "modified.txt": "local\n",
                "untracked.txt": "new\n",
            }),
        )
        .await;
        fs.set_head_for_repo(
            Path::new(path!("/project/.git")),
            &[
                ("modified.txt", "commit\n".into()),
                ("deleted.txt", "commit\n".into()),
            ],
            "head",
        );
        let commit_oids = fs.set_commit_content_for_repo(
            Path::new(path!("/project/.git")),
            "selected-commit",
            &[
                ("modified.txt", "commit\n".into()),
                ("deleted.txt", "commit\n".into()),
            ],
        );
        fs.set_status_for_repo(
            Path::new(path!("/project/.git")),
            &[
                (
                    "modified.txt",
                    FileStatus::Tracked(TrackedStatus {
                        index_status: StatusCode::Unmodified,
                        worktree_status: StatusCode::Modified,
                    }),
                ),
                ("untracked.txt", FileStatus::Untracked),
            ],
        );

        let project = Project::test(fs, [Path::new(path!("/project"))], cx).await;
        let (git_store, repo) = project.read_with(cx, |project, cx| {
            (
                project.git_store().clone(),
                project.active_repository(cx).expect("repository"),
            )
        });
        let list = cx.new(|cx| {
            DiffBufferList::new(
                DiffBase::Commit {
                    commit_sha: "selected-commit".into(),
                },
                git_store,
                Some(repo),
                cx,
            )
        });
        cx.run_until_parked();

        list.update(cx, |list, cx| {
            assert!(!list.is_awaiting_tree_diff());
            let buffers = list.load_buffers(cx);
            assert_eq!(
                buffers
                    .iter()
                    .map(|buffer| buffer.repo_path.as_unix_str().to_string())
                    .collect::<Vec<_>>(),
                ["deleted.txt", "modified.txt", "untracked.txt"]
            );
            assert_eq!(
                buffers
                    .iter()
                    .find(|buffer| buffer.repo_path.as_unix_str() == "modified.txt")
                    .unwrap()
                    .file_status,
                FileStatus::Tracked(TrackedStatus {
                    index_status: StatusCode::Modified,
                    worktree_status: StatusCode::Modified,
                })
            );
            assert_eq!(
                buffers
                    .iter()
                    .find(|buffer| buffer.repo_path.as_unix_str() == "untracked.txt")
                    .unwrap()
                    .file_status,
                FileStatus::Untracked
            );
            assert_eq!(
                list.status_for_path(&RepoPath::new("modified.txt").unwrap(), cx),
                Some(FileStatus::Tracked(TrackedStatus {
                    index_status: StatusCode::Modified,
                    worktree_status: StatusCode::Modified,
                }))
            );
            assert_eq!(
                list.base_oid_for_path(&RepoPath::new("modified.txt").unwrap()),
                Some(Some(commit_oids[0]))
            );
            assert_eq!(
                list.base_oid_for_path(&RepoPath::new("untracked.txt").unwrap()),
                Some(None)
            );
        });
    }

    #[gpui::test]
    async fn test_commit_local_reports_error_and_recovers_on_retry(cx: &mut TestAppContext) {
        init_test(cx);
        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(
            path!("/project"),
            json!({".git": {}, "file.txt": "local\n"}),
        )
        .await;
        fs.set_head_for_repo(
            Path::new(path!("/project/.git")),
            &[("file.txt", "commit\n".into())],
            "head",
        );
        fs.set_commit_content_for_repo(
            Path::new(path!("/project/.git")),
            "selected-commit",
            &[("file.txt", "commit\n".into())],
        );
        fs.set_status_for_repo(
            Path::new(path!("/project/.git")),
            &[("file.txt", git::status::StatusCode::Modified.worktree())],
        );
        fs.simulate_diff_tree_error_for_repo(
            Path::new(path!("/project/.git")),
            Some("simulated diff failure".into()),
        );

        let project = Project::test(fs.clone(), [Path::new(path!("/project"))], cx).await;
        let (git_store, repo) = project.read_with(cx, |project, cx| {
            (
                project.git_store().clone(),
                project.active_repository(cx).expect("repository"),
            )
        });
        let list = cx.new(|cx| {
            DiffBufferList::new(
                DiffBase::Commit {
                    commit_sha: "selected-commit".into(),
                },
                git_store,
                Some(repo),
                cx,
            )
        });
        cx.run_until_parked();

        list.read_with(cx, |list, _| {
            assert!(
                list.tree_diff_error()
                    .is_some_and(|error| error.as_ref().contains("simulated diff failure"))
            );
        });

        fs.simulate_diff_tree_error_for_repo(Path::new(path!("/project/.git")), None);
        fs.set_status_for_repo(
            Path::new(path!("/project/.git")),
            &[(
                "file.txt",
                FileStatus::Tracked(TrackedStatus {
                    index_status: StatusCode::Modified,
                    worktree_status: StatusCode::Modified,
                }),
            )],
        );
        cx.run_until_parked();

        list.update(cx, |list, cx| {
            assert_eq!(list.tree_diff_error(), None);
            assert!(!list.is_awaiting_tree_diff());
            assert_eq!(
                list.load_buffers(cx)
                    .iter()
                    .map(|buffer| buffer.repo_path.as_unix_str().to_string())
                    .collect::<Vec<_>>(),
                ["file.txt"]
            );
        });
    }

    #[gpui::test]
    async fn test_commit_local_loads_selected_old_and_local_contents(cx: &mut TestAppContext) {
        init_test(cx);
        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(
            path!("/project"),
            json!({
                ".git": {},
                "file.txt": "local\n",
            }),
        )
        .await;
        fs.set_head_for_repo(
            Path::new(path!("/project/.git")),
            &[("file.txt", "commit\n".into())],
            "head",
        );
        let commit_oids = fs.set_commit_content_for_repo(
            Path::new(path!("/project/.git")),
            "selected-commit",
            &[("file.txt", "commit\n".into())],
        );

        let project = Project::test(fs, [Path::new(path!("/project"))], cx).await;
        let (git_store, repo) = project.read_with(cx, |project, cx| {
            (
                project.git_store().clone(),
                project.active_repository(cx).expect("repository"),
            )
        });
        let list = cx.new(|cx| {
            DiffBufferList::new(
                DiffBase::Commit {
                    commit_sha: "selected-commit".into(),
                },
                git_store,
                Some(repo),
                cx,
            )
        });
        cx.run_until_parked();

        let load = list.update(cx, |list, cx| {
            assert_eq!(
                list.base_oid_for_path(&RepoPath::new("file.txt").unwrap()),
                Some(Some(commit_oids[0]))
            );
            list.load_buffers(cx)
                .into_iter()
                .find(|buffer| buffer.repo_path.as_unix_str() == "file.txt")
                .expect("file should be listed")
                .load
        });
        let loaded = load.await.expect("buffer should load");

        let (display_text, base_text) = loaded.diff.read_with(cx, |diff, cx| {
            (
                loaded.display_buffer.read(cx).text(),
                diff.snapshot(cx).base_text_string(),
            )
        });
        assert_eq!(display_text, "local\n");
        assert_eq!(base_text.as_deref(), Some("commit\n"));
    }
}
