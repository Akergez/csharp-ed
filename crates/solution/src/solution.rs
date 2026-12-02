//! Domain model of a C# solution, its lifecycle and the IPC client for the
//! `Zed.SolutionService` backend.

mod backend;
mod coordinator;
mod discovery;
mod model;
mod mutation;
mod operations;
mod session;
mod store;

pub use backend::{
    BackendClient, BackendClientOptions, BackendLauncher, BackendNotification, BackendTransport,
    Handshake, ProcessTransport, RpcError,
};
pub use coordinator::{
    LoadDisposition, LoadedSolution, RoslynAction, RoslynCoordinator, SolutionState,
    environment_state,
};
pub use discovery::{SolutionCandidate, auto_select, discover_solutions};
pub use model::{
    Capability, Diagnostic, DiagnosticSeverity, Fingerprint, Generation, LaunchTarget, NodeId,
    NodeKind, PROTOCOL_VERSION, SolutionFormat, SolutionNode, SolutionSnapshot, solution_key,
};
pub use mutation::{
    LocalFs, MutationError, MutationFs, MutationQueue, MutationReport, MutationStep, PathKind,
    StepOutcome,
};
pub use operations::{Operation, OperationPlan, PreflightError, fingerprint_files, is_within};
pub use session::{
    BackendSession, LoadOutcome, OperationOutcome, RestoreOutcome, SessionError, SolutionBackend,
};
pub use store::{
    LspRoslynClient, RoslynClient, SolutionSelection, SolutionStore, SolutionStoreEvent,
};

/// Locates the published `Zed.SolutionService` backend.
///
/// `ZED_SOLUTION_BACKEND` overrides the location so development builds and
/// packaging can point at their own copy without rebuilding.
pub fn default_backend_dll() -> Option<std::path::PathBuf> {
    if let Some(path) = std::env::var_os("ZED_SOLUTION_BACKEND") {
        let path = std::path::PathBuf::from(path);
        return resolve_backend_path(path);
    }

    for candidate in backend_dll_candidates() {
        if let Some(path) = resolve_backend_path(candidate) {
            return Some(path);
        }
    }
    None
}

fn resolve_backend_path(path: std::path::PathBuf) -> Option<std::path::PathBuf> {
    if path.is_dir() {
        let dll = path.join("Zed.SolutionService.dll");
        return dll.is_file().then_some(dll);
    }
    path.is_file().then_some(path)
}

/// Locations where a packaged editor can ship the backend next to its own
/// executable. Development builds fall back to the source tree.
fn backend_dll_candidates() -> Vec<std::path::PathBuf> {
    let mut candidates = Vec::new();

    // Development tree.
    candidates.push(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("backend/build/publish/Zed.SolutionService.dll"),
    );

    if let Ok(executable) = std::env::current_exe() {
        let mut directory = executable.parent();
        let mut ancestors = 0;
        while let Some(current) = directory {
            candidates.push(
                current.join("crates/solution/backend/build/publish/Zed.SolutionService.dll"),
            );
            candidates.push(current.join("solution-backend/Zed.SolutionService.dll"));
            candidates.push(current.join("share/zed/solution-backend/Zed.SolutionService.dll"));
            directory = current.parent();
            ancestors += 1;
            if ancestors >= 6 {
                break;
            }
        }

        if let Some(binary_directory) = executable.parent() {
            // macOS application bundle: Contents/MacOS/zed -> Contents/Resources.
            candidates.push(
                binary_directory.join("../Resources/solution-backend/Zed.SolutionService.dll"),
            );
            candidates.push(
                binary_directory.join("../share/zed/solution-backend/Zed.SolutionService.dll"),
            );
            candidates.push(binary_directory.join("solution-backend/Zed.SolutionService.dll"));
        }
    }

    candidates
}
