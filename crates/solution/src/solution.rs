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
pub use mutation::{
    LocalFs, MutationError, MutationFs, MutationQueue, MutationReport, MutationStep, PathKind,
    StepOutcome,
};
pub use operations::{
    Operation, OperationPlan, PreflightError, fingerprint_files, is_within,
};
pub use model::{
    Capability, Diagnostic, DiagnosticSeverity, Fingerprint, Generation, LaunchTarget, NodeId,
    NodeKind, PROTOCOL_VERSION, SolutionFormat, SolutionNode, SolutionSnapshot, solution_key,
};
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
        return Some(std::path::PathBuf::from(path));
    }

    let published = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("backend/build/publish/Zed.SolutionService.dll");
    published.is_file().then_some(published)
}
