# Tasks

## 1. Make Git panel tree mode discoverable

- [ ] 1.1 Add the selected-state ListTree button beside View Options in `git_panel.rs`, dispatching the existing `ToggleTreeView` action; add a UI test proving the button switches both ways without changing grouping or file entries, and run the targeted `cargo test -p git_ui git_panel` tests.
- [ ] 1.2 Cover status-grouped nested tracked and untracked files, independent folder expansion, and representative file/directory actions with focused tests; run the existing Git panel tree and directory-action tests to confirm no behavior regression.

## 2. Extract the shared changed-file navigator

- [ ] 2.1 Move Git Graph's view-independent changed-file model, tree building, compacted directories, flat/tree state, expansion, and row presentation into the shared `changed_files` component; verify path ordering, nesting, compaction, and expansion with component unit tests.
- [ ] 2.2 Refactor Git Graph to use the shared component with its existing file-activation behavior; run `cargo test -p git_ui git_graph` and verify changed-file counts, tree/list toggle, folder controls, and file opening still work.
- [ ] 2.3 Add optional selected-path styling and host callbacks needed by in-place diff views; verify with tests that collapsing folders and switching modes preserve selection and do not activate a file.

## 3. Convert CommitView to single-file navigation

- [ ] 3.1 Replace filtering of `CommitDiff.files` with initial selected-path options and deterministic first-file fallback; update all CommitView callers and add tests proving Git Graph's file entry point selects that file while retaining every changed path in the navigator.
- [ ] 3.2 Refactor commit-file buffer construction into selected-file loading with one read-only multibuffer, current-file status addon registration, cancellation, and generation/path checks; test that only one file's excerpts exist and rapid selection cannot display a stale file.
- [ ] 3.3 Render the shared navigator beside the selected diff and wire in-place selection, tree/flat switching, and folder expansion; add tests for selected-row state, mode preservation, and exact single-file replacement.
- [ ] 3.4 Implement selected-file loading, empty, binary, deleted, and actionable error states without disabling the navigator; add focused tests and rerun existing CommitView shallow-boundary, stash, split/clone, reveal, and file-specific tests.

## 4. Add direct commit-to-worktree Git support

- [ ] 4.1 Add `DiffTreeType::WithWorktree` and implement its direct raw no-renames Git diff without `--merge-base`; add repository tests using diverged commits to prove the selected commit, rather than the merge-base, is the old endpoint.
- [ ] 4.2 Cover direct-diff parsing and old blob IDs for added, modified, and deleted paths, including staged plus unstaged content; run the targeted `cargo test -p git` repository diff tests.

## 5. Add commit-local comparison to DiffBufferList

- [ ] 5.1 Add `DiffBase::Commit`, generalize tree-backed reload/loading/error handling without changing Merge behavior, and load historical content through the direct diff's old OID; verify selected-file old/local contents with `cargo test -p project` diff-buffer-list tests.
- [ ] 5.2 Merge direct diff entries with repository statuses, explicitly handling untracked additions, local deletion, conflicts, and an untracked local path that exists in the selected commit; test unique paths, correct old OIDs/statuses, and no false no-changes result.
- [ ] 5.3 Verify status/HEAD updates reload the comparison and local buffer-diff updates refresh content; add tests for a newly differing file, a file that stops differing, empty results, and a Git failure followed by a successful retry.

## 6. Build the single-file comparison workspace view

- [ ] 6.1 Add an opt-in single-file presentation mode and selected-path API to `DiffMultibuffer`, polling only the selected lazy buffer load and guarding asynchronous refreshes against stale selections; test one-excerpt behavior and run existing project, staged, unstaged, and merge-base diff tests to verify the default all-files mode.
- [ ] 6.2 Add the `BranchDiff` constructor/deploy path for `DiffBase::Commit`, repository-plus-full-SHA tab reuse, variant-aware title/rendering, and session-only behavior; verify merge tabs retain their picker, review action, and serialization while commit-local tabs show the shared navigator and no merge-base controls.
- [ ] 6.3 Wire comparison navigator selection and deterministic fallback after refreshes; test tree/flat selection, binary/deleted display, selection preservation, removal of a selected path, and the final no-changes state.

## 7. Connect commit menus and verify the complete flows

- [ ] 7.1 Add **Compare with Local** to the shared commit context menu and deploy using the originating repository; add action/deploy tests for both Git Graph and Git panel history, including unavailable-repository and Git-error handling.
- [ ] 7.2 Exercise the original scenarios in a debug build: switch nested Tracked/Untracked trees, open and navigate a multi-file commit, compare a diverged commit with staged/unstaged/untracked local changes, and confirm only the selected file is shown.
- [ ] 7.3 Run `cargo test -p git -p project -p git_ui` and `./script/clippy`; resolve change-related failures and verify the final diff contains no generated test artifacts or unrelated changes.
