# Spec Delta

## Purpose

Provides consistent, scalable navigation of Git changes by path and lets users inspect one selected file without scrolling through unrelated file diffs.

## ADDED Requirements

### Requirement: Uncommitted changes support independent status-grouped trees
The Git panel SHALL provide a directly accessible flat/tree switch and SHALL render separate Tracked and Untracked trees when status grouping and tree mode are active.

#### Scenario: Nested uncommitted files are shown in two trees
- **GIVEN** a repository has tracked modifications and nested untracked files
- **AND** status grouping and tree mode are active
- **WHEN** the user views uncommitted changes
- **THEN** the panel shows separate Tracked and Untracked sections with path-based directory hierarchies and independently expandable folders

#### Scenario: User switches between tree and flat presentations
- **GIVEN** uncommitted changes are visible
- **WHEN** the user activates the flat/tree switch
- **THEN** the same file entries are presented in the selected mode without changing their Git status or the chosen status grouping

### Requirement: Tree rows retain existing Git operations
File and directory rows in uncommitted tree mode SHALL preserve the selection, staging, discarding, opening, and context-menu behavior available for the corresponding paths.

#### Scenario: Directory action targets all descendants
- **GIVEN** an expanded directory contains tracked and untracked descendants
- **WHEN** the user invokes a supported directory action
- **THEN** the action applies to the same descendant files as before the navigation change and reports failures to the user

### Requirement: Full commit view presents one selected file
The full commit view SHALL show all changed paths in a navigator and SHALL display only the selected file's diff instead of a continuous all-file diff.

#### Scenario: Commit with multiple files opens
- **WHEN** the user opens a commit containing multiple changed files
- **THEN** the view shows the changed-file navigator and the diff for one deterministically selected file
- **AND** no other changed file's diff is inserted into the diff area

#### Scenario: User selects another changed file
- **GIVEN** a commit diff is open
- **WHEN** the user selects a different file in the navigator
- **THEN** that file becomes visibly selected and its diff replaces the previous file's diff

#### Scenario: Existing single-file entry point opens
- **WHEN** a changed file is opened from Git Graph or another existing file-specific entry point
- **THEN** the commit view selects that file while retaining access to the other changed files in the navigator

### Requirement: Commit navigator supports tree and flat modes
The commit changed-file navigator SHALL support tree and flat presentations, folder expansion, path-based ordering, and a visible selected-file state.

#### Scenario: Folder is collapsed and expanded
- **GIVEN** the navigator is in tree mode
- **WHEN** the user collapses or expands a folder
- **THEN** descendant rows are hidden or revealed without changing the selected file's diff

#### Scenario: Navigator mode changes
- **WHEN** the user switches the navigator between tree and flat modes
- **THEN** all changed files remain available and the current file selection is preserved

### Requirement: Single-file loading isolates progress and failures
The commit view SHALL load diff content for the selected file on demand and SHALL keep the navigator usable during loading, empty-content, binary, deleted-file, and error states.

#### Scenario: Selected file is loading
- **WHEN** the user selects a file whose diff is not loaded
- **THEN** the diff area shows a loading state and other navigator files remain selectable

#### Scenario: One file fails to load
- **GIVEN** one selected file cannot be loaded
- **WHEN** the failure is reported
- **THEN** the view shows an actionable error in the diff area without removing or mislabeling other changed files

#### Scenario: Commit has no displayable changes
- **WHEN** a commit has no changed files available for display
- **THEN** the view shows an explicit empty state rather than an indefinitely loading or blank diff
