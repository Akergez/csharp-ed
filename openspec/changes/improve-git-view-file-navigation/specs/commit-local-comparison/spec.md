# Spec Delta

## Purpose

Lets users compare any commit directly with the repository's current local state and inspect each differing file through the standard changed-file navigator.

## ADDED Requirements

### Requirement: Commit context menus offer local comparison
Commit context menus in Git Graph and Git panel history SHALL provide a **Compare with Local** action when the commit's repository is available.

#### Scenario: Compare action opens from Git Graph
- **GIVEN** a commit belongs to an available repository
- **WHEN** the user selects **Compare with Local** from its Git Graph context menu
- **THEN** a comparison between that commit and the current local state opens in the workspace

#### Scenario: Compare action opens from Git panel history
- **WHEN** the user selects **Compare with Local** from a commit in Git panel history
- **THEN** the same comparison experience opens for that commit and repository

### Requirement: Comparison uses the selected commit directly
The comparison SHALL treat the selected commit as the old side and the current local working state as the new side, without substituting a merge-base or another commit.

#### Scenario: Selected commit is not an ancestor of HEAD
- **GIVEN** the selected commit and current HEAD have diverged
- **WHEN** the comparison opens
- **THEN** the displayed differences are computed directly between the selected commit and local state, not from their merge-base

#### Scenario: Local state contains all uncommitted change kinds
- **GIVEN** the local state contains staged modifications, unstaged modifications, deleted tracked files, and untracked files relative to the selected commit
- **WHEN** the comparison loads
- **THEN** every resulting differing path appears exactly once with a status relative to the selected commit

#### Scenario: Local state matches the selected commit
- **WHEN** there are no differences between the selected commit and local state
- **THEN** the comparison shows an explicit no-changes state and an empty changed-file navigator

### Requirement: Local comparison uses single-file navigation
The comparison SHALL use the same tree/flat changed-file navigator and single-selected-file diff behavior as the full commit view.

#### Scenario: User inspects a differing file
- **GIVEN** a local comparison lists multiple differing files
- **WHEN** the user selects a file
- **THEN** only that file's old commit content and new local content are compared in the diff area

#### Scenario: Selected file is binary or deleted locally
- **WHEN** the selected differing file is binary or absent from the local side
- **THEN** the comparison presents the corresponding binary or deleted-file state without showing unrelated files

### Requirement: Open comparison follows local changes
While a local comparison remains open, it SHALL refresh its file list and selected diff after relevant repository status, HEAD, or working-file changes.

#### Scenario: Local edit introduces a difference
- **GIVEN** a file initially matches the selected commit
- **WHEN** the user changes that file locally and the repository observes the change
- **THEN** the file is added to the comparison navigator and can be selected

#### Scenario: Selected file stops differing
- **GIVEN** the selected file is displayed in a local comparison
- **WHEN** local changes make it match the selected commit
- **THEN** the file is removed from the navigator and the view selects another differing file or shows the no-changes state

### Requirement: Comparison failures are visible and recoverable
Failures to resolve or load a local comparison SHALL be reported in the comparison UI without being presented as an empty diff, and subsequent repository updates SHALL be able to retry loading.

#### Scenario: Git comparison request fails
- **WHEN** the selected commit or local state cannot be compared because of a Git error
- **THEN** the view displays the failure and preserves enough context to retry when repository state changes
