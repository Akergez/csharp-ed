# Design

## Context

See `proposal.md` for motivation and the two delta specs for observable behavior.

The Git panel already has a persisted `tree_view` setting, status grouping, directory trees, and directory-aware Git actions in `crates/git_ui/src/git_panel.rs`; its mode switch is currently inside the View Options menu. Git Graph has a separate changed-file tree implementation in `crates/git_ui/src/git_graph.rs`, but selecting a file opens `CommitView` with `file_filter`, which discards all other paths.

`CommitView` currently creates excerpts for every `CommitFile`. `BranchDiff` and `DiffMultibuffer` already provide live local buffers through `DiffBufferList`, but `DiffBase::Merge` and `DiffTreeType::MergeBaseWithWorktree` deliberately use merge-base semantics and therefore cannot implement direct commit-to-local comparison.

## Goals / Non-Goals

**Goals:**

- Reuse existing tree behavior and local-buffer loading instead of building parallel Git action or diff infrastructures.
- Keep file metadata and navigation available independently of selected-file loading.
- Preserve existing behavior for project, staged, unstaged, and merge-base branch diffs.
- Make direct comparison correct across diverged history and all local change kinds.

**Non-Goals:**

- Do not rewrite the Git panel's established tree model or change its saved default/grouping preferences.
- Do not replace merge-base semantics for existing branch comparisons.
- Do not add rename detection, side-by-side file editing to historical commit buffers, or persistence for commit-local comparison tabs.
- Do not introduce a new Git content-loading protocol solely for this UI change.

## Decisions

### 1. Expose the existing Git panel mode action

Add a small ListTree icon button beside the View Options control in `git_panel.rs`. It dispatches the existing `ToggleTreeView` action, reflects the current setting, and leaves the menu entries intact. Status grouping remains an independent option, so its existing Tracked and Untracked sections become separate trees without new tree or action logic.

**Alternative:** change the default to tree mode or rebuild the panel using the Git Graph tree. Both would alter unrelated preferences or increase regression risk without adding capability.

### 2. Extract a shared changed-file navigator

Move the view-independent path/status model, tree construction, directory-chain compaction, flat/tree toggle, expansion state, and row presentation from `git_graph.rs` into one shared `changed_files` UI component. Parameterize file activation, folder activation, and selected-path styling so each owner retains its behavior:

- Git Graph continues to activate a file-specific `CommitView` entry point.
- `CommitView` changes its selected path in place.
- Commit-local comparison changes the selected path in its diff model.

Use path ordering and `uniform_list` in all three hosts. Leave `GitPanel`'s status/action-aware tree untouched.

**Alternative:** duplicate the navigator in `CommitView` and the comparison view. This is smaller initially but would make the three already-similar presentations drift.

### 3. Turn file filtering into initial selection in CommitView

Retain the complete `CommitDiff.files` collection as navigator data. Treat existing `file_filter` and `reveal_file` entry points as requests to select a path, updating the option naming and call sites rather than dropping other files. When no path is requested, select the first path in navigator order.

Store the selected path independently of loaded editor content. Folder and mode changes must not alter it.

### 4. Load only the selected commit file into the diff editor

Refactor the existing `append_commit_file` path into selected-file loading. Keep one read-only multibuffer/editor host and replace its excerpts when selection changes. Register the selected buffer's status addon as part of the same update.

Each selection owns a cancellable task and a generation/path token. A completion may update the editor only if it still matches the current selection. Clear the previous excerpt before loading, and render loading, binary, deleted, empty, and error states in the diff area rather than treating them as an empty commit.

The existing `CommitDiff` payload already contains file text, so this change avoids constructing buffers, diffs, excerpts, and subscriptions for unselected files but does not make the original Git payload lazy. A future per-file Git API can optimize that separately without changing the UI contract.

**Alternative:** open a new filtered `CommitView` tab per file. This preserves less context, causes tab churn, and conflicts with the requested navigator experience.

### 5. Add a direct commit base to the existing diff-list pipeline

Add `DiffBase::Commit { commit_sha }` and a direct `DiffTreeType::WithWorktree { base }`. The Git implementation runs a raw, no-renames diff with the selected commit as the old endpoint and the working tree as the new endpoint; it does not pass `--merge-base`.

Generalize tree-backed loading in `DiffBufferList` so both Merge and Commit variants reload and report errors, while keeping their command semantics separate. Reuse `open_diff_since` with the old blob OID for the historical side and the normal project buffer for the local side.

Reconcile the direct tracked diff with repository status before publishing entries:

- staged and unstaged tracked content is already represented by the direct commit-to-worktree diff;
- locally deleted paths retain the selected commit's old OID;
- untracked paths absent from the direct diff are added with no old OID;
- an untracked path that exists in the selected commit must remain a comparison between that commit's blob and the local file, not be discarded or mislabeled as deleted;
- conflict and status overlays must not create duplicate paths.

Use the existing status/HEAD subscriptions to reload the list and existing buffer-diff subscriptions to refresh loaded local content. Preserve selection if its path remains; otherwise choose the first remaining path or the no-changes state.

**Alternative:** pass the commit SHA to `BranchDiff` as a merge base. This is incorrect for diverged commits and was rejected.

### 6. Add a single-file presentation mode to DiffMultibuffer

Add a presentation mode that defaults to the current all-files behavior. In single-file mode, `refresh` still obtains the complete lightweight `DiffBuffer` list for navigation but polls only the selected entry's lazy load future, removes excerpts for other paths, and retains only the selected buffer's subscriptions.

Mode and selection changes use the same refresh path as file-list changes. Stale asynchronous completions must be ignored after selection changes. Existing project, staged, unstaged, and merge-base views continue using all-files mode.

**Alternative:** build another editor/stack for comparison. Reusing `DiffMultibuffer` preserves local file opening, conflict handling, diff styling, saving, and live updates.

### 7. Extend BranchDiff internally for commit-local tabs

Add a constructor/deploy path for `DiffBase::Commit` and single-file mode. Reuse the `BranchDiff` workspace item and `DiffBufferList` plumbing, but make rendering variant-aware:

- Merge keeps the existing all-file editor, branch picker, review action, and serialization.
- Commit shows a short selected-commit/local title and the shared navigator beside the single-file editor, with no branch picker or merge-base review action.
- Commit tabs are keyed by repository and full commit SHA for reuse and are not serialized by the existing branch-diff persistence path.

Add **Compare with Local** in the shared commit context menu and call this deploy path with the originating repository, covering both Git Graph and Git panel history.

**Alternative:** rename the general branch-diff hierarchy as part of this change. That would create unnecessary serialization and test churn; a later rename can separate naming from behavior.

## Risks / Trade-offs

- [Untracked files can overlap paths reported as deleted by a direct Git diff] → Reconcile status and tree entries explicitly and test files present in the selected commit but untracked locally.
- [Rapid selection can apply an older file after a newer one] → Cancel prior work and validate a generation/path token before every editor update.
- [Single-file mode could regress existing DiffMultibuffer consumers] → Make all-files the default and run existing project/staged/unstaged/branch diff tests unchanged.
- [The initial CommitDiff Git payload remains eager] → Limit this change to editor construction and navigation; measure before proposing a backend protocol change.
- [Refreshing local state can remove the selected file] → Define deterministic fallback selection and retain expansion/mode state.
- [Extracting Git Graph rows can change existing actions] → Keep host-specific activation callbacks and cover Git Graph file opening with tests.

## Migration Plan

No data or settings migration is required. Existing `git_panel.tree_view` and grouping values retain their meaning, and existing serialized merge-base tabs retain their format. New commit-local tabs are session-only. Rollback consists of reverting the UI and diff-base changes; no persisted new state needs cleanup.
