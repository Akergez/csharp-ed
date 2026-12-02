//! Asynchronous IPC client for the `Zed.SolutionService` .NET backend.
//!
//! The backend is a separate process speaking JSON-RPC 2.0 over
//! newline-delimited JSON on stdin/stdout. This module owns the process
//! lifecycle, request correlation, timeouts and cancellation. It intentionally
//! exposes a closed set of methods; there is no generic command execution.

use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use async_channel::{Receiver, Sender};
use futures::future::{Either, select};
use serde_json::{Value, json};

use crate::model::PROTOCOL_VERSION;

const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// A single connection to the backend, split into a reader, writer and a way to
/// stop the underlying process.
///
/// The process implementation holds interior locks, so reading and writing can
/// proceed independently: the reader blocks on a line while the writer is free.
pub trait BackendTransport: Send + Sync {
    fn read_line(&self) -> Pin<Box<dyn Future<Output = io::Result<Option<String>>> + Send + '_>>;
    fn write_line(&self, line: String)
    -> Pin<Box<dyn Future<Output = io::Result<()>> + Send + '_>>;
    fn kill(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RpcError {
    /// The backend process exited or the transport broke.
    Transport(String),
    /// The backend answered with a JSON-RPC error.
    Remote { code: i64, message: String },
    /// No response arrived within the request timeout.
    Timeout,
    /// The client was closed before the request completed.
    Closed,
    /// An incoming message exceeded the configured size limit.
    MessageTooLarge,
}

impl RpcError {
    pub fn is_cancelled(&self) -> bool {
        matches!(
            self,
            Self::Remote { code, .. } if *code == -32800
        )
    }
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Transport(message) => write!(f, "solution backend transport error: {message}"),
            Self::Remote { code, message } => {
                write!(f, "solution backend error {code}: {message}")
            }
            Self::Timeout => f.write_str("solution backend request timed out"),
            Self::Closed => f.write_str("solution backend client is closed"),
            Self::MessageTooLarge => {
                f.write_str("solution backend message exceeded the size limit")
            }
        }
    }
}

impl std::error::Error for RpcError {}

#[derive(Debug, Clone)]
pub struct BackendClientOptions {
    pub request_timeout: Duration,
    pub max_message_bytes: usize,
}

impl Default for BackendClientOptions {
    fn default() -> Self {
        Self {
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
            max_message_bytes: 16 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handshake {
    pub protocol_version: u32,
    pub backend_version: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendNotification {
    pub method: String,
    pub params: Value,
}

pub struct BackendClient {
    transport: Arc<dyn BackendTransport>,
    options: BackendClientOptions,
    next_id: AtomicU64,
    pending: Arc<Mutex<HashMap<u64, Sender<Result<Value, RpcError>>>>>,
    closed: AtomicBool,
    last_error: Mutex<Option<RpcError>>,
    notifications: (Sender<BackendNotification>, Receiver<BackendNotification>),
    reader_task: Mutex<Option<smol::Task<()>>>,
    handshake: OnceLock<Handshake>,
}

impl BackendClient {
    /// Starts reading from `transport` and performs the protocol handshake.
    pub async fn connect(
        transport: Box<dyn BackendTransport>,
        options: BackendClientOptions,
    ) -> Result<Arc<Self>> {
        let transport: Arc<dyn BackendTransport> = Arc::from(transport);
        let pending = Arc::new(Mutex::new(HashMap::new()));
        let notifications = async_channel::unbounded();
        let max_message_bytes = options.max_message_bytes;

        // The handshake is a normal request, so the client needs to exist first.
        // A placeholder handshake is replaced once the request succeeds.
        let client = Arc::new(Self {
            transport: transport.clone(),
            options,
            next_id: AtomicU64::new(1),
            pending: pending.clone(),
            closed: AtomicBool::new(false),
            last_error: Mutex::new(None),
            notifications: notifications.clone(),
            reader_task: Mutex::new(None),
            handshake: OnceLock::new(),
        });

        let reader_task = smol::spawn({
            let client = Arc::downgrade(&client);
            let notifications = notifications.0.clone();
            let transport = transport.clone();
            async move {
                read_loop(client, transport, notifications, max_message_bytes).await;
            }
        });

        let handshake = match client.request_handshake().await {
            Ok(handshake) => handshake,
            Err(error) => {
                transport.kill().await;
                reader_task.cancel().await;
                return Err(error);
            }
        };
        let _ = client.handshake.set(handshake);

        *client.reader_task.lock().unwrap() = Some(reader_task);
        Ok(client)
    }

    async fn request_handshake(&self) -> Result<Handshake> {
        let result = self
            .request("handshake", json!({ "protocolVersion": PROTOCOL_VERSION }))
            .await
            .context("solution backend handshake failed")?;

        let protocol_version = result
            .get("protocolVersion")
            .and_then(Value::as_u64)
            .ok_or_else(|| anyhow!("solution backend handshake is missing protocolVersion"))?;
        let backend_version = result
            .get("backendVersion")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();

        if protocol_version != u64::from(PROTOCOL_VERSION) {
            bail!(
                "solution backend speaks protocol {}, this build supports {}",
                protocol_version,
                PROTOCOL_VERSION
            );
        }

        Ok(Handshake {
            protocol_version: protocol_version as u32,
            backend_version,
        })
    }

    pub fn backend_version(&self) -> &str {
        self.handshake
            .get()
            .map(|handshake| handshake.backend_version.as_str())
            .unwrap_or("unknown")
    }

    pub fn protocol_version(&self) -> Option<u32> {
        self.handshake
            .get()
            .map(|handshake| handshake.protocol_version)
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    pub fn last_error(&self) -> Option<RpcError> {
        self.last_error.lock().unwrap().clone()
    }

    pub fn subscribe_notifications(&self) -> Receiver<BackendNotification> {
        self.notifications.1.clone()
    }

    pub fn pending_request_count(&self) -> usize {
        self.pending.lock().unwrap().len()
    }

    /// Sends a request and waits for its response.
    ///
    /// Dropping the returned future removes the pending request and notifies the
    /// backend that it was cancelled, so a superseded reload does not keep the
    /// backend busy.
    pub async fn request(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        self.request_with_timeout(method, params, self.options.request_timeout)
            .await
    }

    // The transport layer has no GPUI context; its timeout must run on the
    // executor that drives the request, not on the foreground dispatcher.
    #[allow(clippy::disallowed_methods)]
    pub async fn request_with_timeout(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, RpcError> {
        if self.is_closed() {
            return Err(self.last_error().unwrap_or(RpcError::Closed));
        }

        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (sender, receiver) = async_channel::bounded(1);
        self.pending.lock().unwrap().insert(id, sender);

        let guard = PendingGuard { id, client: self };

        let line = serde_json::to_string(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))
        .expect("request payload is always serializable");
        self.transport
            .write_line(line)
            .await
            .map_err(|error| RpcError::Transport(format!("failed to write request: {error}")))?;

        let outcome = match select(
            Box::pin(receiver.recv()),
            Box::pin(async_io::Timer::after(timeout)),
        )
        .await
        {
            Either::Left((Ok(result), _)) => result,
            Either::Left((Err(_), _)) => Err(RpcError::Transport(
                "backend dropped the response channel".to_string(),
            )),
            Either::Right(_) => Err(RpcError::Timeout),
        };

        drop(guard);

        outcome
    }

    pub async fn notify(&self, method: &str, params: Value) -> Result<(), RpcError> {
        if self.is_closed() {
            return Err(RpcError::Closed);
        }
        let line = serde_json::to_string(&json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        }))
        .expect("notification payload is always serializable");
        self.transport
            .write_line(line)
            .await
            .map_err(|error| RpcError::Transport(error.to_string()))
    }

    /// Stops the backend and fails any request that is still waiting.
    pub async fn close(&self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        self.transport.kill().await;
        self.fail_pending(RpcError::Closed);
        let reader_task = self.reader_task.lock().unwrap().take();
        if let Some(task) = reader_task {
            task.cancel().await;
        }
    }

    fn fail_pending(&self, error: RpcError) {
        let mut pending = self.pending.lock().unwrap();
        for (_, sender) in pending.drain() {
            let _ = sender.try_send(Err(error.clone()));
        }
    }

    fn mark_transport_failure(&self, error: RpcError) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        *self.last_error.lock().unwrap() = Some(error.clone());
        self.fail_pending(error);
    }

    fn cancel_request(&self, id: u64) {
        let removed = self.pending.lock().unwrap().remove(&id).is_some();
        if !removed {
            return;
        }
        let transport = self.transport.clone();
        // Cancellation is best effort: the request may have completed already,
        // and the backend ignores stale ids.
        smol::spawn(async move {
            let line = serde_json::to_string(&json!({
                "jsonrpc": "2.0",
                "method": "$/cancelRequest",
                "params": { "id": id },
            }))
            .expect("cancellation payload is always serializable");
            if let Err(error) = transport.write_line(line).await {
                log::debug!("failed to send cancellation to solution backend: {error}");
            }
        })
        .detach();
    }

    fn complete_request(&self, id: u64, result: Result<Value, RpcError>) {
        let sender = self.pending.lock().unwrap().remove(&id);
        if let Some(sender) = sender {
            // The requester may have timed out and dropped the receiver.
            let _ = sender.try_send(result);
        }
    }
}

struct PendingGuard<'a> {
    id: u64,
    client: &'a BackendClient,
}

impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        self.client.cancel_request(self.id);
    }
}

async fn read_loop(
    client: Weak<BackendClient>,
    transport: Arc<dyn BackendTransport>,
    notifications: Sender<BackendNotification>,
    max_message_bytes: usize,
) {
    loop {
        let line = match transport.read_line().await {
            Ok(Some(line)) => line,
            Ok(None) => {
                if let Some(client) = client.upgrade() {
                    client.mark_transport_failure(RpcError::Transport(
                        "solution backend exited".to_string(),
                    ));
                }
                return;
            }
            Err(error) => {
                if let Some(client) = client.upgrade() {
                    client.mark_transport_failure(RpcError::Transport(error.to_string()));
                }
                return;
            }
        };

        let Some(client) = client.upgrade() else {
            return;
        };

        if line.len() > max_message_bytes {
            client.mark_transport_failure(RpcError::MessageTooLarge);
            return;
        }

        let value: Value = match serde_json::from_str(line.trim_end()) {
            Ok(value) => value,
            Err(error) => {
                client.mark_transport_failure(RpcError::Transport(format!(
                    "backend sent invalid JSON: {error}"
                )));
                return;
            }
        };

        if let Some(id) = value.get("id").and_then(Value::as_u64) {
            let result = match value.get("error") {
                Some(error) => Err(RpcError::Remote {
                    code: error.get("code").and_then(Value::as_i64).unwrap_or(-32603),
                    message: error
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown backend error")
                        .to_string(),
                }),
                None => Ok(value.get("result").cloned().unwrap_or(Value::Null)),
            };
            client.complete_request(id, result);
        } else if let Some(method) = value.get("method").and_then(Value::as_str) {
            let _ = notifications.try_send(BackendNotification {
                method: method.to_string(),
                params: value.get("params").cloned().unwrap_or(Value::Null),
            });
        }
    }
}

/// Spawns backend processes and limits how often a crash can be followed by an
/// automatic restart.
pub struct BackendLauncher {
    factory: Box<
        dyn Fn() -> Pin<Box<dyn Future<Output = Result<Box<dyn BackendTransport>>> + Send>>
            + Send
            + Sync,
    >,
    max_restarts: usize,
    restart_window: Duration,
    attempts: Mutex<Vec<std::time::Instant>>,
    options: BackendClientOptions,
}

impl BackendLauncher {
    pub fn new(
        factory: impl Fn() -> Pin<Box<dyn Future<Output = Result<Box<dyn BackendTransport>>> + Send>>
        + Send
        + Sync
        + 'static,
        max_restarts: usize,
        restart_window: Duration,
    ) -> Self {
        Self {
            factory: Box::new(factory),
            max_restarts,
            restart_window,
            attempts: Mutex::new(Vec::new()),
            options: BackendClientOptions::default(),
        }
    }

    pub fn with_options(mut self, options: BackendClientOptions) -> Self {
        self.options = options;
        self
    }

    /// Launches the backend unless the restart budget is exhausted.
    pub async fn launch(&self) -> Result<Arc<BackendClient>> {
        {
            let mut attempts = self.attempts.lock().unwrap();
            let now = std::time::Instant::now();
            attempts.retain(|attempt| now.duration_since(*attempt) < self.restart_window);
            if attempts.len() > self.max_restarts {
                bail!(
                    "solution backend was restarted {} times in {:?}; refusing another attempt",
                    attempts.len(),
                    self.restart_window
                );
            }
            attempts.push(now);
        }

        let transport = (self.factory)().await?;
        BackendClient::connect(transport, self.options.clone()).await
    }
}

/// Transport backed by a real child process started as `dotnet exec <dll>`.
pub struct ProcessTransport {
    child: Mutex<async_process::Child>,
    stdin: smol::lock::Mutex<async_process::ChildStdin>,
    stdout: smol::lock::Mutex<futures::io::BufReader<async_process::ChildStdout>>,
    stderr_task: Mutex<Option<smol::Task<()>>>,
}

impl ProcessTransport {
    pub async fn spawn(program: &std::path::Path, args: &[String]) -> Result<Self> {
        let mut command = async_process::Command::new(program);
        command
            .args(args)
            .env("MSBUILDDISABLENODEREUSE", "1")
            .env("DOTNET_CLI_USE_MSBUILD_SERVER", "0")
            .stdin(async_process::Stdio::piped())
            .stdout(async_process::Stdio::piped())
            .stderr(async_process::Stdio::piped());
        let mut child = command
            .spawn()
            .with_context(|| format!("failed to start solution backend {:?}", program))?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow!("solution backend stdin is not piped"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow!("solution backend stdout is not piped"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| anyhow!("solution backend stderr is not piped"))?;

        let stderr_task = smol::spawn(async move {
            use futures::AsyncBufReadExt as _;
            let mut stderr = futures::io::BufReader::new(stderr);
            let mut line = String::new();
            loop {
                line.clear();
                match stderr.read_line(&mut line).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => log::warn!("solution backend: {}", line.trim_end()),
                }
            }
        });

        Ok(Self {
            child: Mutex::new(child),
            stdin: smol::lock::Mutex::new(stdin),
            stdout: smol::lock::Mutex::new(futures::io::BufReader::new(stdout)),
            stderr_task: Mutex::new(Some(stderr_task)),
        })
    }
}

impl Drop for ProcessTransport {
    fn drop(&mut self) {
        // The editor can go away without unwinding through `kill`; make sure
        // the backend never outlives this transport.
        let child = match self.child.get_mut() {
            Ok(child) => child,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Err(error) = child.kill() {
            log::debug!("failed to kill solution backend on drop: {error}");
        }
    }
}

impl BackendTransport for ProcessTransport {
    fn read_line(&self) -> Pin<Box<dyn Future<Output = io::Result<Option<String>>> + Send + '_>> {
        Box::pin(async move {
            use futures::AsyncBufReadExt as _;
            let mut stdout = self.stdout.lock().await;
            let mut line = String::new();
            let read = stdout.read_line(&mut line).await?;
            if read == 0 { Ok(None) } else { Ok(Some(line)) }
        })
    }

    fn write_line(
        &self,
        line: String,
    ) -> Pin<Box<dyn Future<Output = io::Result<()>> + Send + '_>> {
        Box::pin(async move {
            use futures::AsyncWriteExt as _;
            let mut stdin = self.stdin.lock().await;
            stdin.write_all(line.as_bytes()).await?;
            stdin.write_all(b"\n").await?;
            stdin.flush().await
        })
    }

    fn kill(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async move {
            {
                let mut child = self.child.lock().unwrap();
                if let Err(error) = child.kill() {
                    log::debug!("failed to kill solution backend: {error}");
                }
            }
            let stderr_task = self.stderr_task.lock().unwrap().take();
            if let Some(task) = stderr_task {
                task.cancel().await;
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    struct FakeTransport {
        incoming: Receiver<String>,
        outgoing: Sender<String>,
        killed: AtomicBool,
    }

    impl FakeTransport {
        fn pair() -> (Box<FakeTransport>, FakeBackend) {
            let (to_backend, from_client) = async_channel::unbounded();
            let (to_client, from_backend) = async_channel::unbounded();
            (
                Box::new(FakeTransport {
                    incoming: from_backend,
                    outgoing: to_backend,
                    killed: AtomicBool::new(false),
                }),
                FakeBackend {
                    requests: from_client,
                    responses: to_client,
                    handled: AtomicUsize::new(0),
                },
            )
        }
    }

    impl BackendTransport for FakeTransport {
        fn read_line(
            &self,
        ) -> Pin<Box<dyn Future<Output = io::Result<Option<String>>> + Send + '_>> {
            Box::pin(async move { Ok(self.incoming.recv().await.ok()) })
        }

        fn write_line(
            &self,
            line: String,
        ) -> Pin<Box<dyn Future<Output = io::Result<()>> + Send + '_>> {
            Box::pin(async move {
                self.outgoing
                    .send(line)
                    .await
                    .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "backend exited"))
            })
        }

        fn kill(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
            self.killed.store(true, Ordering::SeqCst);
            Box::pin(async {})
        }
    }

    struct FakeBackend {
        requests: Receiver<String>,
        responses: Sender<String>,
        handled: AtomicUsize,
    }

    impl FakeBackend {
        async fn next_request(&self) -> Option<Value> {
            let line = self.requests.recv().await.ok()?;
            self.handled.fetch_add(1, Ordering::SeqCst);
            Some(serde_json::from_str(&line).unwrap())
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

        async fn handshake(&self) {
            let request = self.next_request().await.unwrap();
            assert_eq!(request["method"], "handshake");
            self.respond(
                &request["id"],
                json!({ "protocolVersion": PROTOCOL_VERSION, "backendVersion": "test" }),
            )
            .await;
        }

        fn crash(&self) {
            self.responses.close();
        }
    }

    fn short_options() -> BackendClientOptions {
        BackendClientOptions {
            request_timeout: Duration::from_millis(100),
            max_message_bytes: 1024 * 1024,
        }
    }

    #[test]
    fn handshake_and_requests_round_trip() {
        smol::block_on(async {
            let (transport, backend) = FakeTransport::pair();
            let connect = smol::spawn(BackendClient::connect(transport, short_options()));
            backend.handshake().await;
            let client = connect.await.unwrap();

            assert_eq!(client.backend_version(), "test");

            let request = smol::spawn({
                let client = client.clone();
                async move {
                    client
                        .request("loadSolution", json!({ "solutionPath": "/a.sln" }))
                        .await
                }
            });
            let received = backend.next_request().await.unwrap();
            assert_eq!(received["method"], "loadSolution");
            backend
                .respond(&received["id"], json!({ "generation": 1 }))
                .await;
            let response = request.await.unwrap();
            assert_eq!(response["generation"], 1);
            assert_eq!(client.pending_request_count(), 0);

            client.close().await;
        });
    }

    #[test]
    fn backend_exit_fails_pending_and_later_requests() {
        smol::block_on(async {
            let (transport, backend) = FakeTransport::pair();
            let connect = smol::spawn(BackendClient::connect(transport, short_options()));
            backend.handshake().await;
            let client = connect.await.unwrap();

            let request = smol::spawn({
                let client = client.clone();
                async move { client.request("loadSolution", json!({})).await }
            });
            let _ = backend.next_request().await.unwrap();
            backend.crash();

            let error = request.await.unwrap_err();
            assert!(matches!(error, RpcError::Transport(_)), "{error:?}");
            assert!(client.is_closed());

            let error = client.request("loadSolution", json!({})).await.unwrap_err();
            assert!(matches!(error, RpcError::Transport(_)), "{error:?}");
        });
    }

    #[test]
    fn timeout_removes_the_pending_request() {
        smol::block_on(async {
            let (transport, backend) = FakeTransport::pair();
            let connect = smol::spawn(BackendClient::connect(transport, short_options()));
            backend.handshake().await;
            let client = connect.await.unwrap();

            let error = client
                .request("reloadSolution", json!({}))
                .await
                .unwrap_err();
            assert_eq!(error, RpcError::Timeout);
            assert_eq!(client.pending_request_count(), 0);

            // The cancellation notification is best effort and may arrive after
            // the timeout; drain whatever the backend received.
            while let Ok(request) = backend.requests.try_recv() {
                let request: Value = serde_json::from_str(&request).unwrap();
                if request["method"] == "$/cancelRequest" {
                    return;
                }
            }
        });
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn dropped_request_cancels_on_the_backend() {
        smol::block_on(async {
            let (transport, backend) = FakeTransport::pair();
            let connect = smol::spawn(BackendClient::connect(transport, short_options()));
            backend.handshake().await;
            let client = connect.await.unwrap();

            let request =
                client.request_with_timeout("loadSolution", json!({}), Duration::from_secs(60));
            let request = Box::pin(request);
            match select(
                request,
                Box::pin(async_io::Timer::after(Duration::from_millis(10))),
            )
            .await
            {
                Either::Left(_) => panic!("the request must not complete without a response"),
                Either::Right(_) => {}
            }
            // Dropping the request future above must remove the request and
            // notify the backend rather than leaving it pending until timeout.
            let received = backend.next_request().await.unwrap();
            assert_eq!(received["method"], "loadSolution");
            let cancellation = backend.next_request().await.unwrap();
            assert_eq!(cancellation["method"], "$/cancelRequest");
            assert_eq!(client.pending_request_count(), 0);
        });
    }
}
