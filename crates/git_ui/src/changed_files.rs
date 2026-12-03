use crate::git_status_icon;
use collections::{BTreeMap, HashMap};
use file_icons::FileIcons;
use git::{
    repository::RepoPath,
    status::{FileStatus, StatusCode, TrackedStatus},
};
use gpui::{
    AnyElement, App, Entity, IntoElement, ParentElement, Render, ScrollStrategy, SharedString,
    Styled, UniformListScrollHandle, WeakEntity, Window, prelude::*, px, uniform_list,
};
use project::git_store::CommitFile;
use project_panel::project_panel_settings::ProjectPanelSettings;
use settings::{ProjectPanelEntrySpacing, Settings as _};
use std::rc::Rc;
use ui::{
    DiffStat, Divider, Icon, IconButton, IconName, IconSize, IndentGuideColors, Label, LabelSize,
    ListItem, ListItemSpacing, Tooltip, WithScrollbar, prelude::*,
};

/// Fallback indentation per tree level when the Project Panel settings are not
/// registered (for example in isolated tests); matches their default.
const DEFAULT_INDENT_SIZE: f32 = 20.0;

/// Layout values taken from the Project Panel settings so changed-file rows use
/// exactly the same indentation and spacing as the file tree.
struct TreeMetrics {
    indent_size: f32,
    spacing: ListItemSpacing,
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
            },
            None => Self {
                indent_size: DEFAULT_INDENT_SIZE,
                spacing: ListItemSpacing::Dense,
            },
        }
    }
}

/// A single changed path shown in a changed-file navigator.
#[derive(Clone)]
pub(crate) struct ChangedFileEntry {
    pub status: FileStatus,
    file_name: SharedString,
    dir_path: SharedString,
    pub repo_path: RepoPath,
}

impl ChangedFileEntry {
    pub(crate) fn from_commit_file(file: &CommitFile) -> Self {
        let status_code = match (&file.old_text, &file.new_text) {
            (None, Some(_)) => StatusCode::Added,
            (Some(_), None) => StatusCode::Deleted,
            _ => StatusCode::Modified,
        };

        Self::from_path_and_status(
            file.path.clone(),
            FileStatus::Tracked(TrackedStatus {
                index_status: status_code,
                worktree_status: StatusCode::Unmodified,
            }),
        )
    }

    pub(crate) fn from_path_and_status(repo_path: RepoPath, status: FileStatus) -> Self {
        let file_name: SharedString = repo_path
            .file_name()
            .map(|name| name.to_string())
            .unwrap_or_default()
            .into();
        let dir_path: SharedString = repo_path
            .parent()
            .map(|parent| parent.as_unix_str().to_string())
            .unwrap_or_default()
            .into();
        Self {
            status,
            file_name,
            dir_path,
            repo_path,
        }
    }

    fn render(
        &self,
        ix: usize,
        depth: usize,
        directory_label: Option<SharedString>,
        selected: bool,
        changed_files: WeakEntity<ChangedFiles>,
        cx: &App,
    ) -> AnyElement {
        let file_name = self.file_name.clone();
        let dir_path = self.dir_path.clone();
        let metrics = TreeMetrics::new(cx);

        ListItem::new(("changed-file", ix))
            .spacing(metrics.spacing)
            .indent_level(depth)
            .indent_step_size(px(metrics.indent_size))
            .start_slot(git_status_icon(self.status))
            .child(
                h_flex()
                    .h_6()
                    .gap_1()
                    .child(Label::new(file_name.clone()).single_line().truncate())
                    .when_some(directory_label, |this, directory_label| {
                        this.child(
                            Label::new(directory_label)
                                .single_line()
                                .color(Color::Muted)
                                .truncate_start(),
                        )
                    }),
            )
            .tooltip({
                let meta = if dir_path.is_empty() {
                    file_name
                } else {
                    format!("{}/{}", dir_path, file_name).into()
                };
                move |_, cx| Tooltip::with_meta("View Changes", None, meta.clone(), cx)
            })
            .toggle_state(selected)
            .on_click({
                let entry = self.clone();
                move |_, window, cx| {
                    let changed_files = changed_files.clone();
                    let selected_path = entry.repo_path.clone();
                    changed_files
                        .update(cx, |changed_files, cx| {
                            changed_files.select_path(selected_path, cx);
                        })
                        .ok();
                    if let Ok(activate) = changed_files
                        .read_with(cx, |changed_files, _| changed_files.on_activate.clone())
                    {
                        activate(&entry.repo_path, window, cx);
                    }
                }
            })
            .into_any_element()
    }
}

#[derive(Clone)]
enum ChangedFileTreeEntry {
    Directory(ChangedFileDirectoryEntry),
    File(ChangedFileTreeStatusEntry),
}

#[derive(Clone)]
struct ChangedFileTreeStatusEntry {
    entry: ChangedFileEntry,
    depth: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ChangedFilesViewMode {
    Flat,
    #[default]
    Tree,
}

impl ChangedFilesViewMode {
    fn toggled(self) -> Self {
        match self {
            Self::Flat => Self::Tree,
            Self::Tree => Self::Flat,
        }
    }

    fn is_tree(self) -> bool {
        matches!(self, Self::Tree)
    }
}

#[derive(Clone)]
struct ChangedFileDirectoryEntry {
    path: RepoPath,
    name: SharedString,
    depth: usize,
    expanded: bool,
}

impl ChangedFileDirectoryEntry {
    fn render(&self, ix: usize, changed_files: WeakEntity<ChangedFiles>, cx: &App) -> AnyElement {
        let path = self.path.clone();
        let expanded = self.expanded;
        let metrics = TreeMetrics::new(cx);
        let folder_icon = FileIcons::get_folder_icon(expanded, path.as_std_path(), cx)
            .map(|icon| Icon::from_path(icon).color(Color::Muted))
            .unwrap_or_else(|| {
                let icon = if expanded {
                    IconName::FolderOpen
                } else {
                    IconName::Folder
                };
                Icon::new(icon).color(Color::Muted)
            });

        ListItem::new(("changed-file-dir", ix))
            .spacing(metrics.spacing)
            .indent_level(self.depth)
            .indent_step_size(px(metrics.indent_size))
            .start_slot(folder_icon)
            .child(
                h_flex().h_6().child(
                    Label::new(self.name.clone())
                        .single_line()
                        .color(Color::Muted)
                        .truncate(),
                ),
            )
            .tooltip({
                let name = self.name.clone();
                move |_, cx| Tooltip::with_meta("Toggle Folder", None, name.clone(), cx)
            })
            .on_click(move |_, _, cx| {
                changed_files
                    .update(cx, |changed_files, cx| {
                        changed_files.expanded_dirs.insert(path.clone(), !expanded);
                        changed_files.rebuild_tree();
                        cx.notify();
                    })
                    .ok();
            })
            .into_any_element()
    }
}

#[derive(Default)]
struct ChangedFileTreeNode {
    name: SharedString,
    path: Option<RepoPath>,
    children: BTreeMap<SharedString, ChangedFileTreeNode>,
    files: Vec<ChangedFileEntry>,
}

fn build_changed_file_tree_entries(
    mut files: Vec<ChangedFileEntry>,
    expanded_dirs: &HashMap<RepoPath, bool>,
) -> Vec<ChangedFileTreeEntry> {
    files.sort_by(|left, right| left.repo_path.cmp(&right.repo_path));

    let mut root = ChangedFileTreeNode::default();
    for file in files {
        let components: Vec<&str> = file.repo_path.components().collect();
        if components.is_empty() {
            root.files.push(file);
            continue;
        }

        let mut current = &mut root;
        let mut current_path = String::new();

        for (ix, component) in components.iter().enumerate() {
            if ix == components.len() - 1 {
                current.files.push(file.clone());
            } else {
                if !current_path.is_empty() {
                    current_path.push('/');
                }
                current_path.push_str(component);

                let Ok(dir_path) = RepoPath::new(&current_path) else {
                    continue;
                };
                let component = SharedString::from(component.to_string());

                current = current
                    .children
                    .entry(component.clone())
                    .or_insert_with(|| ChangedFileTreeNode {
                        name: component,
                        path: Some(dir_path),
                        ..Default::default()
                    });
            }
        }
    }

    flatten_changed_file_tree(&root, 0, expanded_dirs)
}

fn flatten_changed_file_tree(
    node: &ChangedFileTreeNode,
    depth: usize,
    expanded_dirs: &HashMap<RepoPath, bool>,
) -> Vec<ChangedFileTreeEntry> {
    let mut entries = Vec::new();

    for child in node.children.values() {
        let (terminal, name) = compact_changed_file_directory_chain(child);
        let Some(path) = terminal.path.clone().or_else(|| child.path.clone()) else {
            continue;
        };
        let expanded = *expanded_dirs.get(&path).unwrap_or(&true);
        let child_entries = flatten_changed_file_tree(terminal, depth + 1, expanded_dirs);

        entries.push(ChangedFileTreeEntry::Directory(ChangedFileDirectoryEntry {
            path,
            name,
            depth,
            expanded,
        }));

        if expanded {
            entries.extend(child_entries);
        }
    }

    entries.extend(
        node.files
            .iter()
            .cloned()
            .map(|entry| ChangedFileTreeEntry::File(ChangedFileTreeStatusEntry { entry, depth })),
    );
    entries
}

fn compact_changed_file_directory_chain(
    mut node: &ChangedFileTreeNode,
) -> (&ChangedFileTreeNode, SharedString) {
    let mut parts = vec![node.name.clone()];
    while node.files.is_empty() && node.children.len() == 1 {
        let Some(child) = node.children.values().next() else {
            continue;
        };
        if child.path.is_none() {
            break;
        }
        parts.push(child.name.clone());
        node = child;
    }
    (node, SharedString::from(parts.join("/")))
}

type ActivateFile = Rc<dyn Fn(&RepoPath, &mut Window, &mut App)>;

/// A reusable changed-file navigator with flat and tree presentations.
///
/// Hosts own selection policies through [`Self::set_selected_path`] and
/// [`Self::set_show_selection`], and activate files through the callback passed
/// to [`Self::new`].
pub(crate) struct ChangedFiles {
    entries: Vec<ChangedFileEntry>,
    tree_entries: Vec<ChangedFileTreeEntry>,
    view_mode: ChangedFilesViewMode,
    pub(crate) expanded_dirs: HashMap<RepoPath, bool>,
    selected_path: Option<RepoPath>,
    show_selection: bool,
    on_activate: ActivateFile,
    pub(crate) scroll_handle: UniformListScrollHandle,
}

impl ChangedFiles {
    pub(crate) fn new(on_activate: impl Fn(&RepoPath, &mut Window, &mut App) + 'static) -> Self {
        Self {
            entries: Vec::new(),
            tree_entries: Vec::new(),
            view_mode: ChangedFilesViewMode::default(),
            expanded_dirs: HashMap::default(),
            selected_path: None,
            show_selection: true,
            on_activate: Rc::new(on_activate),
            scroll_handle: UniformListScrollHandle::new(),
        }
    }

    pub(crate) fn set_entries(&mut self, mut entries: Vec<ChangedFileEntry>) -> bool {
        entries.sort_by(|left, right| left.repo_path.cmp(&right.repo_path));
        entries.dedup_by(|left, right| left.repo_path == right.repo_path);
        let unchanged = self.entries.len() == entries.len()
            && self
                .entries
                .iter()
                .zip(entries.iter())
                .all(|(old, new)| old.repo_path == new.repo_path && old.status == new.status);
        if unchanged {
            return false;
        }
        if let Some(selected_path) = self.selected_path.as_ref()
            && !entries
                .iter()
                .any(|entry| &entry.repo_path == selected_path)
        {
            self.selected_path = None;
        }
        self.entries = entries;
        self.rebuild_tree();
        true
    }

    pub(crate) fn clear(&mut self, cx: &mut Context<Self>) {
        self.entries.clear();
        self.tree_entries.clear();
        self.expanded_dirs.clear();
        self.selected_path = None;
        self.scroll_handle.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }

    pub(crate) fn set_show_selection(&mut self, show_selection: bool) {
        self.show_selection = show_selection;
    }

    pub(crate) fn set_selected_path(&mut self, path: Option<RepoPath>, cx: &mut Context<Self>) {
        if self.selected_path == path {
            return;
        }
        self.selected_path = path;
        cx.notify();
    }

    fn select_path(&mut self, path: RepoPath, cx: &mut Context<Self>) {
        self.selected_path = Some(path);
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn selected_path(&self) -> Option<&RepoPath> {
        self.selected_path.as_ref()
    }

    pub(crate) fn entry_count(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn first_path(&self) -> Option<RepoPath> {
        if self.view_mode.is_tree() {
            self.tree_entries.iter().find_map(|entry| match entry {
                ChangedFileTreeEntry::File(file) => Some(file.entry.repo_path.clone()),
                ChangedFileTreeEntry::Directory(_) => None,
            })
        } else {
            self.entries.first().map(|entry| entry.repo_path.clone())
        }
    }

    pub(crate) fn toggle_view(&mut self, cx: &mut Context<Self>) {
        self.view_mode = self.view_mode.toggled();
        self.scroll_handle.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }

    fn rebuild_tree(&mut self) {
        self.tree_entries = if self.view_mode.is_tree() {
            build_changed_file_tree_entries(self.entries.clone(), &self.expanded_dirs)
        } else {
            Vec::new()
        };
    }

    pub(crate) fn render(
        &self,
        this: &Entity<ChangedFiles>,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        v_flex()
            .size_full()
            .child(self.render_header(this, None, cx))
            .child(self.render_list(this, window, cx))
            .into_any_element()
    }

    pub(crate) fn render_header(
        &self,
        this: &Entity<ChangedFiles>,
        trailing: Option<AnyElement>,
        _cx: &App,
    ) -> AnyElement {
        let is_tree_view = self.view_mode.is_tree();
        let count = self.entry_count();
        let changed_files = this.downgrade();

        h_flex()
            .w_full()
            .px_2()
            .py_1()
            .gap_1()
            .justify_between()
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        Label::new(format!(
                            "{} Changed {}",
                            count,
                            if count == 1 { "File" } else { "Files" }
                        ))
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                    )
                    .child(Divider::vertical())
                    .child(
                        IconButton::new("toggle-changed-files-view", IconName::ListTree)
                            .icon_size(IconSize::Small)
                            .toggle_state(is_tree_view)
                            .tooltip({
                                let tooltip = if is_tree_view {
                                    "Show Flat View"
                                } else {
                                    "Show Tree View"
                                };
                                move |_, cx| Tooltip::simple(tooltip, cx)
                            })
                            .on_click(move |_, _, cx| {
                                changed_files
                                    .update(cx, |changed_files, cx| {
                                        changed_files.toggle_view(cx);
                                    })
                                    .ok();
                            }),
                    ),
            )
            .children(trailing)
            .into_any_element()
    }

    pub(crate) fn render_list(
        &self,
        this: &Entity<ChangedFiles>,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let is_tree_view = self.view_mode.is_tree();
        let metrics = TreeMetrics::new(cx);
        let flat_entries = Rc::new(self.entries.clone());
        let tree_entries = Rc::new(self.tree_entries.clone());
        let selected_path = self.selected_path.clone();
        let show_selection = self.show_selection;
        let changed_files = this.downgrade();
        let entry_count = if is_tree_view {
            tree_entries.len()
        } else {
            flat_entries.len()
        };
        let indent_tree_entries = tree_entries.clone();
        let compute_entity = this.clone();

        let list = uniform_list(
            "changed-files-list",
            entry_count,
            move |range, _window, cx| {
                let selected_path = selected_path.clone();
                let show_selection = show_selection;
                range
                    .map(|ix| {
                        if is_tree_view {
                            match &tree_entries[ix] {
                                ChangedFileTreeEntry::Directory(entry) => {
                                    entry.render(ix, changed_files.clone(), cx)
                                }
                                ChangedFileTreeEntry::File(entry) => entry.entry.render(
                                    ix,
                                    entry.depth,
                                    None,
                                    show_selection
                                        && selected_path.as_ref() == Some(&entry.entry.repo_path),
                                    changed_files.clone(),
                                    cx,
                                ),
                            }
                        } else {
                            let file_name = &flat_entries[ix];
                            let directory_label = (!file_name.dir_path.is_empty())
                                .then(|| file_name.dir_path.clone());
                            flat_entries[ix].render(
                                ix,
                                0,
                                directory_label,
                                show_selection
                                    && selected_path.as_ref() == Some(&flat_entries[ix].repo_path),
                                changed_files.clone(),
                                cx,
                            )
                        }
                    })
                    .collect()
            },
        )
        .when(is_tree_view, |list| {
            list.with_decoration(
                ui::indent_guides(px(metrics.indent_size), IndentGuideColors::panel(cx))
                    .with_left_offset(ui::LIST_ITEM_INDENT_GUIDE_LEFT_OFFSET - px(2.))
                    .with_compute_indents_fn(compute_entity, move |_, range, _window, _cx| {
                        range
                            .map(|ix| match indent_tree_entries.get(ix) {
                                Some(ChangedFileTreeEntry::Directory(entry)) => entry.depth,
                                Some(ChangedFileTreeEntry::File(entry)) => entry.depth,
                                None => 0,
                            })
                            .collect()
                    }),
            )
        })
        .size_full()
        .track_scroll(&self.scroll_handle);

        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(list)
            .vertical_scrollbar_for(&self.scroll_handle, window, cx)
            .into_any_element()
    }
}

impl Render for ChangedFiles {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity();
        ChangedFiles::render(self, &this, window, cx)
    }
}

/// Renders a count and tree toggle for a navigator header, with an optional
/// trailing element such as a diff stat.
pub(crate) fn render_changed_files_summary(
    changed_files: &Entity<ChangedFiles>,
    trailing: Option<AnyElement>,
    cx: &mut App,
) -> AnyElement {
    changed_files.update(cx, |changed_files, cx| {
        let this = cx.entity();
        changed_files.render_header(&this, trailing, cx)
    })
}

/// Renders a full navigator, including its header.
pub(crate) fn render_changed_files(
    changed_files: &Entity<ChangedFiles>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    changed_files.update(cx, |changed_files, cx| {
        let this = cx.entity();
        ChangedFiles::render(changed_files, &this, window, cx)
    })
}

/// Renders only the scrollable rows of a navigator.
pub(crate) fn render_changed_files_list(
    changed_files: &Entity<ChangedFiles>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    changed_files.update(cx, |changed_files, cx| {
        let this = cx.entity();
        changed_files.render_list(&this, window, cx)
    })
}

pub(crate) fn render_changed_files_diff_stat(additions: u32, deletions: u32) -> AnyElement {
    DiffStat::new(
        "changed-files-diff-stat",
        additions as usize,
        deletions as usize,
    )
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str) -> ChangedFileEntry {
        ChangedFileEntry::from_path_and_status(
            RepoPath::new(path).expect("valid repository path"),
            FileStatus::Untracked,
        )
    }

    fn directory_names(entries: &[ChangedFileTreeEntry]) -> Vec<(String, usize, bool)> {
        entries
            .iter()
            .filter_map(|entry| match entry {
                ChangedFileTreeEntry::Directory(directory) => Some((
                    directory.name.to_string(),
                    directory.depth,
                    directory.expanded,
                )),
                ChangedFileTreeEntry::File(_) => None,
            })
            .collect()
    }

    fn file_names(entries: &[ChangedFileTreeEntry]) -> Vec<(String, usize)> {
        entries
            .iter()
            .filter_map(|entry| match entry {
                ChangedFileTreeEntry::File(file) => {
                    Some((file.entry.repo_path.as_unix_str().to_string(), file.depth))
                }
                ChangedFileTreeEntry::Directory(_) => None,
            })
            .collect()
    }

    #[test]
    fn test_tree_orders_directories_before_files_and_compacts_chains() {
        let entries = build_changed_file_tree_entries(
            vec![
                entry("deep/nested/file.rs"),
                entry("root.txt"),
                entry("src/a.rs"),
            ],
            &HashMap::default(),
        );

        assert_eq!(
            directory_names(&entries),
            [
                ("deep/nested".to_string(), 0, true),
                ("src".to_string(), 0, true),
            ]
        );
        assert_eq!(
            file_names(&entries),
            [
                ("deep/nested/file.rs".to_string(), 1),
                ("src/a.rs".to_string(), 1),
                ("root.txt".to_string(), 0),
            ]
        );
    }

    #[test]
    fn test_tree_expansion_hides_descendants_without_losing_file_order() {
        let file = RepoPath::new("src").expect("valid repository path");
        let entries = build_changed_file_tree_entries(
            vec![entry("src/a.rs"), entry("src/b.rs")],
            &HashMap::from_iter([(file, false)]),
        );

        assert_eq!(directory_names(&entries), [("src".to_string(), 0, false)]);
        assert!(file_names(&entries).is_empty());
    }

    #[test]
    fn test_entries_are_sorted_and_deduplicated_by_path() {
        let mut changed_files = ChangedFiles::new(|_, _, _| {});
        changed_files.set_entries(vec![entry("b.txt"), entry("a.txt"), entry("a.txt")]);

        assert_eq!(changed_files.entry_count(), 2);
        assert_eq!(
            changed_files
                .entries
                .iter()
                .map(|entry| entry.repo_path.as_unix_str().to_string())
                .collect::<Vec<_>>(),
            ["a.txt", "b.txt"]
        );
    }
}
