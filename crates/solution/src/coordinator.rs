//! Coordination between the solution backend and the Roslyn language server.
//!
//! The backend is the source of truth for the tree; Roslyn only receives the
//! solution it should open. Keeping the decision logic pure makes both startup
//! orders (backend first and Roslyn first) testable without a real process or
//! language server.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::model::SolutionSnapshot;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum SolutionState {
    #[default]
    NoSolution,
    Discovering,
    Untrusted,
    Remote,
    /// A solution is selected but no Roslyn server is running for the worktree.
    RoslynUnavailable,
    Loading,
    Restoring,
    Ready,
    Error(String),
}

impl SolutionState {
    pub fn is_busy(&self) -> bool {
        matches!(self, Self::Loading | Self::Restoring)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoslynAction {
    OpenSolution(PathBuf),
    RestoreSolution,
}

/// Whether a worktree may run the .NET backend at all.
///
/// Remote worktrees are refused outright: the backend would otherwise load the
/// solution from the local machine. Untrusted worktrees are refused because
/// MSBuild evaluation can execute arbitrary code from the project files.
pub fn environment_state(is_local: bool, trusted: bool) -> Option<SolutionState> {
    if !is_local {
        Some(SolutionState::Remote)
    } else if !trusted {
        Some(SolutionState::Untrusted)
    } else {
        None
    }
}

/// What the caller should do with the newly produced model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadDisposition {
    /// Keep the snapshot and notify the UI.
    Applied,
    /// The answer belongs to a superseded load and must be dropped.
    Superseded,
}

#[derive(Debug, Default)]
pub struct RoslynCoordinator {
    selected: Option<PathBuf>,
    roslyn_available: bool,
    sent_solution: Option<PathBuf>,
    has_snapshot: bool,
    state: SolutionState,
}

impl RoslynCoordinator {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn state(&self) -> &SolutionState {
        &self.state
    }

    fn set_state(&mut self, state: SolutionState) {
        self.state = state;
    }

    pub fn selected_solution(&self) -> Option<&Path> {
        self.selected.as_deref()
    }

    pub fn roslyn_available(&self) -> bool {
        self.roslyn_available
    }

    pub fn select_solution(&mut self, path: PathBuf) {
        if self.selected.as_ref() != Some(&path) {
            self.sent_solution = None;
        }
        self.selected = Some(path);
    }

    pub fn clear_solution(&mut self) {
        self.selected = None;
        self.sent_solution = None;
        self.has_snapshot = false;
        self.set_state(SolutionState::NoSolution);
    }

    pub fn no_solution(&mut self) {
        self.set_state(SolutionState::NoSolution);
    }

    pub fn begin_discovery(&mut self) {
        if self.selected.is_none() {
            self.set_state(SolutionState::Discovering);
        }
    }

    pub fn untrusted(&mut self) {
        self.set_state(SolutionState::Untrusted);
    }

    pub fn remote(&mut self) {
        self.set_state(SolutionState::Remote);
    }

    pub fn begin_load(&mut self) {
        self.has_snapshot = false;
        self.set_state(SolutionState::Loading);
    }

    pub fn load_failed(&mut self, message: impl Into<String>) {
        self.set_state(SolutionState::Error(message.into()));
    }

    pub fn restore_started(&mut self) {
        self.set_state(SolutionState::Restoring);
    }

    pub fn restore_finished(&mut self) {
        if let SolutionState::Restoring = self.state {
            self.set_state(SolutionState::Loading);
        }
    }

    /// Records that the backend produced a model and returns what still has to
    /// be done on the Roslyn side.
    ///
    /// Roslyn is only asked to open a solution once per selection; a backend
    /// restart does not resend it unless the selection changed.
    pub fn on_snapshot_loaded(&mut self) -> Option<RoslynAction> {
        self.has_snapshot = true;
        if !self.roslyn_available {
            self.set_state(SolutionState::RoslynUnavailable);
            return None;
        }

        self.set_state(SolutionState::Ready);
        self.action_for_selected_solution()
    }

    pub fn on_stale_snapshot(&mut self) -> LoadDisposition {
        LoadDisposition::Superseded
    }

    /// Forces the next loaded snapshot to be sent to Roslyn again. Used after
    /// mutations, where the language server has to reopen the solution.
    pub fn resend_solution(&mut self) {
        self.sent_solution = None;
    }

    /// Called when the application learns that a Roslyn server is running for
    /// the worktree.
    pub fn on_roslyn_started(&mut self) -> Option<RoslynAction> {
        self.roslyn_available = true;
        if matches!(self.state, SolutionState::RoslynUnavailable) {
            self.set_state(if self.has_snapshot {
                SolutionState::Ready
            } else {
                SolutionState::Loading
            });
        }
        self.action_for_selected_solution()
    }

    pub fn on_roslyn_stopped(&mut self) {
        self.roslyn_available = false;
        self.sent_solution = None;
        if self.selected.is_some() && !self.state.is_busy() {
            self.set_state(SolutionState::RoslynUnavailable);
        }
    }

    /// Roslyn asked for a restore. The caller runs `dotnet restore` through the
    /// backend and then reloads the model.
    pub fn on_restore_requested(&mut self) -> RoslynAction {
        self.restore_started();
        RoslynAction::RestoreSolution
    }

    fn action_for_selected_solution(&mut self) -> Option<RoslynAction> {
        let selected = self.selected.as_ref()?;
        if self.sent_solution.as_ref() == Some(selected) {
            return None;
        }
        self.sent_solution = Some(selected.clone());
        Some(RoslynAction::OpenSolution(selected.clone()))
    }
}

/// A loaded model together with the generation it was produced for.
#[derive(Debug, Clone)]
pub struct LoadedSolution {
    pub snapshot: Arc<SolutionSnapshot>,
    pub disposition: LoadDisposition,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solution() -> PathBuf {
        PathBuf::from("/repo/App.sln")
    }

    #[test]
    fn roslyn_starting_after_the_backend_opens_the_loaded_solution() {
        let mut coordinator = RoslynCoordinator::new();
        coordinator.select_solution(solution());
        coordinator.begin_load();
        assert_eq!(coordinator.on_snapshot_loaded(), None);
        assert_eq!(coordinator.state(), &SolutionState::RoslynUnavailable);

        assert_eq!(
            coordinator.on_roslyn_started(),
            Some(RoslynAction::OpenSolution(solution()))
        );
        assert_eq!(coordinator.state(), &SolutionState::Ready);
        // A second notification does not resend the same solution.
        assert_eq!(coordinator.on_roslyn_started(), None);
    }

    #[test]
    fn backend_loading_after_roslyn_opens_the_solution_once() {
        let mut coordinator = RoslynCoordinator::new();
        coordinator.select_solution(solution());
        assert_eq!(
            coordinator.on_roslyn_started(),
            Some(RoslynAction::OpenSolution(solution()))
        );
        assert_eq!(coordinator.on_snapshot_loaded(), None);
        assert_eq!(coordinator.state(), &SolutionState::Ready);
    }

    #[test]
    fn without_roslyn_the_alternative_server_is_reported_without_switching() {
        let mut coordinator = RoslynCoordinator::new();
        coordinator.select_solution(solution());
        coordinator.begin_load();
        assert_eq!(coordinator.on_snapshot_loaded(), None);
        assert_eq!(coordinator.state(), &SolutionState::RoslynUnavailable);
        assert_eq!(coordinator.selected_solution(), Some(solution().as_path()));
        assert!(!coordinator.roslyn_available());
    }

    #[test]
    fn changing_the_solution_resends_it_to_roslyn() {
        let mut coordinator = RoslynCoordinator::new();
        coordinator.select_solution(solution());
        assert_eq!(
            coordinator.on_roslyn_started(),
            Some(RoslynAction::OpenSolution(solution()))
        );
        coordinator.select_solution(PathBuf::from("/repo/Other.sln"));
        assert_eq!(
            coordinator.on_snapshot_loaded(),
            Some(RoslynAction::OpenSolution(PathBuf::from("/repo/Other.sln")))
        );
    }

    #[test]
    fn remote_and_untrusted_worktrees_are_blocked_before_the_backend() {
        assert_eq!(environment_state(false, true), Some(SolutionState::Remote));
        assert_eq!(environment_state(false, false), Some(SolutionState::Remote));
        assert_eq!(
            environment_state(true, false),
            Some(SolutionState::Untrusted)
        );
        assert_eq!(environment_state(true, true), None);
    }

    #[test]
    fn restore_moves_through_restoring_back_to_loading() {
        let mut coordinator = RoslynCoordinator::new();
        coordinator.select_solution(solution());
        coordinator.on_roslyn_started();
        coordinator.on_snapshot_loaded();
        assert_eq!(
            coordinator.on_restore_requested(),
            RoslynAction::RestoreSolution
        );
        assert_eq!(coordinator.state(), &SolutionState::Restoring);
        coordinator.restore_finished();
        assert_eq!(coordinator.state(), &SolutionState::Loading);
    }
}
