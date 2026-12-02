//! One backend session for the active solution.
//!
//! A session owns at most one backend process, restarts it after a crash within
//! a bounded budget, and discards answers that belong to a superseded load.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{Value, json};

use crate::backend::{BackendClient, BackendLauncher, ProcessTransport, RpcError};
use crate::model::{Generation, SolutionSnapshot};

const LOAD_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const OPERATION_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// Result of a `dotnet restore`, reported per invocation rather than folded into
/// the model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreOutcome {
    pub success: bool,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub output: String,
}

/// The async operations the solution UI needs from a backend session.
///
/// Keeping this behind a trait lets the UI and coordination logic be tested
/// without spawning a .NET process.
/// Result of one validated solution operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperationOutcome {
    pub applied: bool,
    pub reload_required: bool,
    pub details: Value,
    pub steps: Vec<String>,
}

pub trait SolutionBackend: Send + Sync + 'static {
    fn load<'a>(
        &'a self,
        solution_path: &'a Path,
    ) -> Pin<Box<dyn Future<Output = std::result::Result<LoadOutcome, SessionError>> + Send + 'a>>;

    fn reload(
        &self,
    ) -> Pin<Box<dyn Future<Output = std::result::Result<LoadOutcome, SessionError>> + Send + '_>>;

    fn load_with_build<'a>(
        &'a self,
        solution_path: &'a Path,
        _configuration: Option<String>,
        _platform: Option<String>,
    ) -> Pin<Box<dyn Future<Output = std::result::Result<LoadOutcome, SessionError>> + Send + 'a>>
    {
        self.load(solution_path)
    }

    fn reload_with_build(
        &self,
        _configuration: Option<String>,
        _platform: Option<String>,
    ) -> Pin<Box<dyn Future<Output = std::result::Result<LoadOutcome, SessionError>> + Send + '_>>
    {
        self.reload()
    }

    fn restore(
        &self,
        path: Option<PathBuf>,
    ) -> Pin<Box<dyn Future<Output = std::result::Result<RestoreOutcome, SessionError>> + Send + '_>>;

    fn close(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>;

    /// Validates and applies a typed operation plan. The backend repeats every
    /// check before touching a file; a stale plan is rejected, never patched up.
    fn apply_operation(
        &self,
        _plan: Value,
    ) -> Pin<
        Box<dyn Future<Output = std::result::Result<OperationOutcome, SessionError>> + Send + '_>,
    > {
        Box::pin(async {
            Err(SessionError::BackendUnavailable(
                "this backend does not support solution operations".to_string(),
            ))
        })
    }

    fn list_templates(
        &self,
    ) -> Pin<Box<dyn Future<Output = std::result::Result<Value, SessionError>> + Send + '_>> {
        Box::pin(async { Ok(Value::Array(Vec::new())) })
    }

    fn search_packages<'a>(
        &'a self,
        _query: &'a str,
        _include_prerelease: bool,
    ) -> Pin<Box<dyn Future<Output = std::result::Result<Value, SessionError>> + Send + 'a>> {
        Box::pin(async { Ok(Value::Array(Vec::new())) })
    }

    fn package_versions<'a>(
        &'a self,
        _id: &'a str,
        _include_prerelease: bool,
    ) -> Pin<Box<dyn Future<Output = std::result::Result<Value, SessionError>> + Send + 'a>> {
        Box::pin(async { Ok(Value::Null) })
    }

    fn restore_with_sources(
        &self,
        path: Option<PathBuf>,
        _sources: Vec<String>,
    ) -> Pin<Box<dyn Future<Output = std::result::Result<RestoreOutcome, SessionError>> + Send + '_>>
    {
        self.restore(path)
    }
}

impl SolutionBackend for BackendSession {
    fn load<'a>(
        &'a self,
        solution_path: &'a Path,
    ) -> Pin<Box<dyn Future<Output = std::result::Result<LoadOutcome, SessionError>> + Send + 'a>>
    {
        Box::pin(BackendSession::load(self, solution_path))
    }

    fn reload(
        &self,
    ) -> Pin<Box<dyn Future<Output = std::result::Result<LoadOutcome, SessionError>> + Send + '_>>
    {
        Box::pin(BackendSession::reload(self))
    }

    fn restore(
        &self,
        path: Option<PathBuf>,
    ) -> Pin<Box<dyn Future<Output = std::result::Result<RestoreOutcome, SessionError>> + Send + '_>>
    {
        Box::pin(BackendSession::restore(self, path))
    }

    fn close(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(BackendSession::close(self))
    }

    fn load_with_build<'a>(
        &'a self,
        solution_path: &'a Path,
        configuration: Option<String>,
        platform: Option<String>,
    ) -> Pin<Box<dyn Future<Output = std::result::Result<LoadOutcome, SessionError>> + Send + 'a>>
    {
        Box::pin(BackendSession::load_with_build(
            self,
            solution_path,
            configuration,
            platform,
        ))
    }

    fn reload_with_build(
        &self,
        configuration: Option<String>,
        platform: Option<String>,
    ) -> Pin<Box<dyn Future<Output = std::result::Result<LoadOutcome, SessionError>> + Send + '_>>
    {
        Box::pin(BackendSession::reload_with_build(
            self,
            configuration,
            platform,
        ))
    }

    fn apply_operation(
        &self,
        plan: Value,
    ) -> Pin<
        Box<dyn Future<Output = std::result::Result<OperationOutcome, SessionError>> + Send + '_>,
    > {
        Box::pin(BackendSession::apply_operation(self, plan))
    }

    fn list_templates(
        &self,
    ) -> Pin<Box<dyn Future<Output = std::result::Result<Value, SessionError>> + Send + '_>> {
        Box::pin(BackendSession::list_templates(self))
    }

    fn search_packages<'a>(
        &'a self,
        query: &'a str,
        include_prerelease: bool,
    ) -> Pin<Box<dyn Future<Output = std::result::Result<Value, SessionError>> + Send + 'a>> {
        Box::pin(BackendSession::search_packages(
            self,
            query,
            include_prerelease,
        ))
    }

    fn package_versions<'a>(
        &'a self,
        id: &'a str,
        include_prerelease: bool,
    ) -> Pin<Box<dyn Future<Output = std::result::Result<Value, SessionError>> + Send + 'a>> {
        Box::pin(BackendSession::package_versions(
            self,
            id,
            include_prerelease,
        ))
    }

    fn restore_with_sources(
        &self,
        path: Option<PathBuf>,
        sources: Vec<String>,
    ) -> Pin<Box<dyn Future<Output = std::result::Result<RestoreOutcome, SessionError>> + Send + '_>>
    {
        Box::pin(BackendSession::restore_with_sources(self, path, sources))
    }
}

#[derive(Debug)]
pub enum LoadOutcome {
    /// The snapshot belongs to the newest requested load and is now current.
    Applied(Arc<SolutionSnapshot>),
    /// A newer load started before this one finished; the answer is dropped.
    Superseded,
}

/// What the UI needs to know about the session without running an async call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionError {
    BackendUnavailable(String),
    InvalidResponse(String),
}

impl SessionError {
    pub fn message(&self) -> &str {
        match self {
            Self::BackendUnavailable(message) => message,
            Self::InvalidResponse(message) => message,
        }
    }
}

impl std::fmt::Display for SessionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for SessionError {}

pub struct BackendSession {
    launcher: Arc<BackendLauncher>,
    client: smol::lock::Mutex<Option<Arc<BackendClient>>>,
    generation: AtomicU64,
    snapshot: std::sync::Mutex<Option<Arc<SolutionSnapshot>>>,
}

impl BackendSession {
    pub fn new(launcher: Arc<BackendLauncher>) -> Self {
        Self {
            launcher,
            client: smol::lock::Mutex::new(None),
            generation: AtomicU64::new(0),
            snapshot: std::sync::Mutex::new(None),
        }
    }

    pub fn current_generation(&self) -> Generation {
        Generation::new(self.generation.load(Ordering::SeqCst))
    }

    pub fn snapshot(&self) -> Option<Arc<SolutionSnapshot>> {
        self.snapshot.lock().unwrap().clone()
    }

    /// Returns a live backend client, restarting a crashed one if the restart
    /// budget allows it.
    pub async fn client(&self) -> std::result::Result<Arc<BackendClient>, SessionError> {
        let mut slot = self.client.lock().await;
        if let Some(client) = slot.as_ref() {
            if !client.is_closed() {
                return Ok(client.clone());
            }
            let reason = client
                .last_error()
                .map(|error| error.to_string())
                .unwrap_or_else(|| "solution backend stopped".to_string());
            log::debug!("solution backend is unavailable, restarting: {reason}");
        }

        match self.launcher.launch().await {
            Ok(client) => {
                *slot = Some(client.clone());
                Ok(client)
            }
            Err(error) => Err(SessionError::BackendUnavailable(format!("{error:#}"))),
        }
    }

    pub async fn load(
        &self,
        solution_path: &Path,
    ) -> std::result::Result<LoadOutcome, SessionError> {
        self.load_with_build(solution_path, None, None).await
    }

    pub async fn load_with_build(
        &self,
        solution_path: &Path,
        configuration: Option<String>,
        platform: Option<String>,
    ) -> std::result::Result<LoadOutcome, SessionError> {
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let client = self.client().await?;

        let mut params = json!({ "solutionPath": solution_path.to_string_lossy() });
        if let Some(configuration) = configuration {
            params["configuration"] = Value::String(configuration);
        }
        if let Some(platform) = platform {
            params["platform"] = Value::String(platform);
        }

        let result = client
            .request_with_timeout("loadSolution", params, LOAD_TIMEOUT)
            .await;

        self.finish_load(generation, result)
    }

    pub async fn reload(&self) -> std::result::Result<LoadOutcome, SessionError> {
        self.reload_with_build(None, None).await
    }

    pub async fn reload_with_build(
        &self,
        configuration: Option<String>,
        platform: Option<String>,
    ) -> std::result::Result<LoadOutcome, SessionError> {
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let client = self.client().await?;

        let mut params = serde_json::Map::new();
        if let Some(configuration) = configuration {
            params.insert("configuration".to_string(), Value::String(configuration));
        }
        if let Some(platform) = platform {
            params.insert("platform".to_string(), Value::String(platform));
        }

        let result = client
            .request_with_timeout("reloadSolution", Value::Object(params), LOAD_TIMEOUT)
            .await;

        self.finish_load(generation, result)
    }

    pub async fn restore(
        &self,
        path: Option<PathBuf>,
    ) -> std::result::Result<RestoreOutcome, SessionError> {
        let client = self.client().await?;
        let mut params = serde_json::Map::new();
        if let Some(path) = path {
            params.insert(
                "path".to_string(),
                Value::String(path.to_string_lossy().into_owned()),
            );
        }

        let result = client
            .request_with_timeout("restore", Value::Object(params), LOAD_TIMEOUT)
            .await
            .map_err(|error| SessionError::BackendUnavailable(error.to_string()))?;

        Ok(RestoreOutcome {
            success: result
                .get("success")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            exit_code: result
                .get("exitCode")
                .and_then(Value::as_i64)
                .map(|code| code as i32),
            timed_out: result
                .get("timedOut")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            output: result
                .get("output")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        })
    }

    pub async fn apply_operation(
        &self,
        plan: Value,
    ) -> std::result::Result<OperationOutcome, SessionError> {
        let client = self.client().await?;
        let result = client
            .request_with_timeout("applyOperation", plan, OPERATION_TIMEOUT)
            .await
            .map_err(|error| SessionError::BackendUnavailable(error.to_string()))?;

        let details = result.get("details").cloned().unwrap_or(Value::Null);
        let steps = details
            .get("steps")
            .and_then(Value::as_array)
            .map(|steps| {
                steps
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        Ok(OperationOutcome {
            applied: result
                .get("applied")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            reload_required: result
                .get("reloadRequired")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            details,
            steps,
        })
    }

    pub async fn list_templates(&self) -> std::result::Result<Value, SessionError> {
        let client = self.client().await?;
        client
            .request_with_timeout("listTemplates", json!({}), LOAD_TIMEOUT)
            .await
            .map_err(|error| SessionError::BackendUnavailable(error.to_string()))
    }

    pub async fn search_packages(
        &self,
        query: &str,
        include_prerelease: bool,
    ) -> std::result::Result<Value, SessionError> {
        let client = self.client().await?;
        client
            .request_with_timeout(
                "searchPackages",
                json!({ "query": query, "includePrerelease": include_prerelease }),
                LOAD_TIMEOUT,
            )
            .await
            .map_err(|error| SessionError::BackendUnavailable(error.to_string()))
    }

    pub async fn package_versions(
        &self,
        id: &str,
        include_prerelease: bool,
    ) -> std::result::Result<Value, SessionError> {
        let client = self.client().await?;
        client
            .request_with_timeout(
                "getPackageVersions",
                json!({ "id": id, "includePrerelease": include_prerelease }),
                LOAD_TIMEOUT,
            )
            .await
            .map_err(|error| SessionError::BackendUnavailable(error.to_string()))
    }

    pub async fn restore_with_sources(
        &self,
        path: Option<PathBuf>,
        sources: Vec<String>,
    ) -> std::result::Result<RestoreOutcome, SessionError> {
        let client = self.client().await?;
        let mut params = serde_json::Map::new();
        if let Some(path) = path {
            params.insert(
                "path".to_string(),
                Value::String(path.to_string_lossy().into_owned()),
            );
        }
        if !sources.is_empty() {
            params.insert(
                "sources".to_string(),
                Value::Array(sources.into_iter().map(Value::String).collect()),
            );
        }

        let result = client
            .request_with_timeout("restore", Value::Object(params), LOAD_TIMEOUT)
            .await
            .map_err(|error| SessionError::BackendUnavailable(error.to_string()))?;

        Ok(RestoreOutcome {
            success: result
                .get("success")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            exit_code: result
                .get("exitCode")
                .and_then(Value::as_i64)
                .map(|code| code as i32),
            timed_out: result
                .get("timedOut")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            output: result
                .get("output")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        })
    }

    fn finish_load(
        &self,
        generation: u64,
        result: std::result::Result<Value, RpcError>,
    ) -> std::result::Result<LoadOutcome, SessionError> {
        let value = match result {
            Ok(value) => value,
            Err(RpcError::Remote { code: -32800, .. }) => {
                // The backend cancelled the load because a newer one arrived.
                return Ok(LoadOutcome::Superseded);
            }
            Err(error) => return Err(SessionError::BackendUnavailable(error.to_string())),
        };

        if self.generation.load(Ordering::SeqCst) != generation {
            return Ok(LoadOutcome::Superseded);
        }

        let bytes = serde_json::to_vec(&value)
            .map_err(|error| SessionError::InvalidResponse(error.to_string()))?;
        let snapshot = SolutionSnapshot::parse(&bytes)
            .map_err(|error| SessionError::InvalidResponse(format!("{error:#}")))?;
        snapshot
            .validate()
            .map_err(|error| SessionError::InvalidResponse(format!("{error:#}")))?;

        if self.generation.load(Ordering::SeqCst) != generation {
            return Ok(LoadOutcome::Superseded);
        }

        let snapshot = Arc::new(snapshot);
        *self.snapshot.lock().unwrap() = Some(snapshot.clone());
        Ok(LoadOutcome::Applied(snapshot))
    }

    pub async fn close(&self) {
        let client = self.client.lock().await.take();
        if let Some(client) = client {
            client.close().await;
        }
        self.generation.fetch_add(1, Ordering::SeqCst);
        *self.snapshot.lock().unwrap() = None;
    }
}

impl BackendLauncher {
    /// Builds a launcher that starts the backend as `dotnet exec <dll>`.
    pub fn for_dotnet(
        program: impl Into<std::path::PathBuf>,
        backend_dll: impl Into<std::path::PathBuf>,
    ) -> Self {
        let program = program.into();
        let backend_dll = backend_dll.into();
        Self::new(
            move || {
                let program = program.clone();
                let backend_dll = backend_dll.clone();
                Box::pin(async move {
                    let args = vec![
                        "exec".to_string(),
                        backend_dll.to_string_lossy().into_owned(),
                        "--parent-pid".to_string(),
                        std::process::id().to_string(),
                    ];
                    let transport = ProcessTransport::spawn(&program, &args).await?;
                    Ok(Box::new(transport) as Box<dyn crate::backend::BackendTransport>)
                })
            },
            3,
            Duration::from_secs(60),
        )
    }
}

#[cfg(test)]
mod tests {
    use anyhow::Result;
    use std::sync::atomic::AtomicUsize;

    use async_channel::{Receiver, Sender};

    use super::*;
    use crate::backend::BackendClientOptions;
    use crate::model::PROTOCOL_VERSION;

    struct FakeBackend {
        requests: Receiver<String>,
        responses: Sender<String>,
    }

    impl FakeBackend {
        fn pair() -> (Box<FakeTransport>, FakeBackend) {
            let (to_backend, from_client) = async_channel::unbounded();
            let (to_client, from_backend) = async_channel::unbounded();
            (
                Box::new(FakeTransport {
                    incoming: from_backend,
                    outgoing: to_backend,
                }),
                FakeBackend {
                    requests: from_client,
                    responses: to_client,
                },
            )
        }

        async fn next_request(&self) -> Value {
            let line = self.requests.recv().await.unwrap();
            serde_json::from_str(&line).unwrap()
        }

        async fn respond(&self, id: &Value, result: Value) {
            self.responses
                .send(
                    serde_json::to_string(&json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": result,
                    }))
                    .unwrap(),
                )
                .await
                .unwrap();
        }
    }

    struct FakeTransport {
        incoming: Receiver<String>,
        outgoing: Sender<String>,
    }

    impl crate::backend::BackendTransport for FakeTransport {
        fn read_line(
            &self,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = std::io::Result<Option<String>>> + Send + '_>,
        > {
            Box::pin(async move { Ok(self.incoming.recv().await.ok()) })
        }

        fn write_line(
            &self,
            line: String,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = std::io::Result<()>> + Send + '_>>
        {
            Box::pin(async move {
                self.outgoing.send(line).await.map_err(|_| {
                    std::io::Error::new(std::io::ErrorKind::BrokenPipe, "backend exited")
                })
            })
        }

        fn kill(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
            Box::pin(async {})
        }
    }

    fn snapshot_result(generation: u64, name: &str) -> Value {
        json!({
            "protocolVersion": PROTOCOL_VERSION,
            "generation": generation,
            "solutionPath": "/repo/App.sln",
            "name": name,
            "format": "sln",
            "rootDirectory": "/repo",
            "fingerprint": "abc",
            "projects": [],
            "launchTargets": []
        })
    }

    fn launcher(
        factory: impl Fn() -> std::pin::Pin<
            Box<
                dyn std::future::Future<Output = Result<Box<dyn crate::backend::BackendTransport>>>
                    + Send,
            >,
        > + Send
        + Sync
        + 'static,
    ) -> Arc<BackendLauncher> {
        Arc::new(
            BackendLauncher::new(factory, 1, Duration::from_secs(60)).with_options(
                BackendClientOptions {
                    request_timeout: Duration::from_secs(5),
                    max_message_bytes: 1024 * 1024,
                },
            ),
        )
    }

    #[test]
    fn concurrent_loads_discard_the_stale_answer() {
        smol::block_on(async {
            let (transport, backend) = FakeBackend::pair();
            let transport = std::sync::Mutex::new(Some(transport));
            let session = Arc::new(BackendSession::new(launcher(move || {
                let transport = transport.lock().unwrap().take().unwrap();
                Box::pin(async move { Ok(transport as Box<dyn crate::backend::BackendTransport>) })
            })));

            let first = smol::spawn({
                let session = session.clone();
                async move { session.load(Path::new("/repo/App.sln")).await.unwrap() }
            });

            let first_request = backend.next_request().await;
            assert_eq!(first_request["method"], "handshake");
            backend
                .respond(
                    &first_request["id"],
                    json!({ "protocolVersion": PROTOCOL_VERSION, "backendVersion": "test" }),
                )
                .await;
            let first_load = backend.next_request().await;
            assert_eq!(first_load["method"], "loadSolution");

            let second = smol::spawn({
                let session = session.clone();
                async move { session.load(Path::new("/repo/App.sln")).await.unwrap() }
            });
            let second_load = backend.next_request().await;
            assert_eq!(second_load["method"], "loadSolution");

            backend
                .respond(&second_load["id"], snapshot_result(2, "new"))
                .await;
            let second = second.await;
            assert!(matches!(second, LoadOutcome::Applied(ref snapshot) if snapshot.name == "new"));

            backend
                .respond(&first_load["id"], snapshot_result(1, "old"))
                .await;
            let first = first.await;
            assert!(matches!(first, LoadOutcome::Superseded));

            let snapshot = session.snapshot().unwrap();
            assert_eq!(snapshot.name, "new");
        });
    }

    #[test]
    fn restart_budget_is_enforced() {
        smol::block_on(async {
            let attempts = Arc::new(AtomicUsize::new(0));
            let launcher = Arc::new(BackendLauncher::new(
                {
                    let attempts = attempts.clone();
                    move || {
                        attempts.fetch_add(1, Ordering::SeqCst);
                        Box::pin(async move {
                            Err(anyhow::anyhow!("failed to spawn"))
                                as Result<Box<dyn crate::backend::BackendTransport>>
                        })
                    }
                },
                0,
                Duration::from_secs(60),
            ));
            let session = BackendSession::new(launcher);

            let first = session.client().await;
            assert!(first.is_err());
            let second = session
                .client()
                .await
                .err()
                .expect("the second launch must be rejected");
            assert!(second.message().contains("restarted"));
            assert_eq!(attempts.load(Ordering::SeqCst), 1);
        });
    }
}
