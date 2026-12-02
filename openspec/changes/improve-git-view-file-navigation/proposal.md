# Proposal

## Why

The Git panel's flat-by-default file list makes nested uncommitted changes difficult to scan, and the full commit view forces users through a continuous diff containing every changed file. Commit history also lacks a direct way to inspect how the current local state differs from an arbitrary commit.

## What Changes

- Make the Git panel's existing flat/tree mode switch directly discoverable and present the Tracked and Untracked groups as independent hierarchical trees when those grouping and tree modes are selected. Preserve flat mode, existing grouping preferences, directory expansion, and file/directory Git actions.
- Replace the full commit view's continuous all-file diff with a changed-file navigator beside a single-file diff. Support tree and flat navigation, folder expansion, selection, and loading only the selected file while preserving commit metadata and existing single-file entry points.
- Add **Compare with Local** to commit context menus in Git Graph and Git panel history. It opens a direct comparison from the selected commit to the current local state, including staged, unstaged, and untracked files, using the same file navigator and single-file diff experience.
- Surface loading, empty, binary, deleted-file, and diff-loading failure states without discarding the rest of the file navigator.

## Capabilities

### New Capabilities

- `git-diff-file-navigation`: Hierarchical and flat changed-file navigation for uncommitted changes, commit diffs, and related comparisons, with single-file diff presentation where applicable.
- `commit-local-comparison`: Opening and maintaining a direct comparison between an arbitrary selected commit and the repository's current local state.

### Modified Capabilities

None; this repository has no existing OpenSpec capability specifications.

## Impact

- `crates/git_ui`: Git panel view controls, reusable changed-file tree/list presentation, commit view layout and loading behavior, commit context menus, and comparison UI.
- `crates/project`: Diff-base and buffer-list support needed to enumerate and load direct commit-to-local comparisons and react to local changes.
- `crates/git`: Git diff-tree request support for direct commit-to-worktree comparisons without merge-base rewriting.
- Existing Git panel settings and serialized view behavior remain compatible; no new external dependency is anticipated.
