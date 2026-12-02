//! Roslyn-specific LSP extensions.
//!
//! Roslyn exposes a small, semi-private protocol on top of LSP for opening a
//! solution and restoring its dependencies. Everything the solution domain
//! needs from it lives here so that `project` does not depend on `solution` and
//! so that a protocol change is a change to one module.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result};
use gpui::{AsyncApp, Task, WeakEntity};
use lsp::{LanguageServer, LanguageServerName, Uri};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{LspStore, LspStoreEvent};

pub const ROSLYN_SERVER_NAME: LanguageServerName = LanguageServerName::new_static("roslyn");

const SOLUTION_REQUEST_TIMEOUT: Duration = Duration::from_secs(5 * 60);

pub fn is_roslyn_name(name: &LanguageServerName) -> bool {
    let name: &str = name.as_ref();
    name == "roslyn"
}

pub fn is_roslyn(server: &LanguageServer) -> bool {
    is_roslyn_name(&server.name())
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SolutionOpenParams {
    /// Roslyn expects the path to the solution, not a URI.
    pub solution: String,
}

pub struct SolutionOpen;

impl lsp::notification::Notification for SolutionOpen {
    type Params = SolutionOpenParams;

    const METHOD: &'static str = "solution/open";
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreParams {
    pub project_file_paths: Vec<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreResult {
    #[serde(default)]
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

pub struct RoslynRestore;

impl lsp::request::Request for RoslynRestore {
    type Params = RestoreParams;

    type Result = RestoreResult;

    const METHOD: &'static str = "workspace/_roslyn_restore";
}

/// Roslyn finished loading the projects of the opened solution.
struct ProjectInitializationComplete;

impl lsp::notification::Notification for ProjectInitializationComplete {
    type Params = Value;

    const METHOD: &'static str = "workspace/projectInitializationComplete";
}

/// Roslyn needs the dependencies of a project to be restored before the model
/// becomes usable.
struct ProjectNeedsRestore;

impl lsp::notification::Notification for ProjectNeedsRestore {
    type Params = Value;

    const METHOD: &'static str = "workspace/_roslyn_projectNeedsRestore";
}

#[derive(Debug, PartialEq)]
pub enum RoslynNotification {
    ProjectInitialized,
    ProjectNeedsRestore(Value),
    Other,
}

/// Maps a raw Roslyn notification to the event the store publishes.
///
/// Kept pure so the mapping can be tested without a running language server.
pub fn notification_event(
    server_id: lsp::LanguageServerId,
    server_name: LanguageServerName,
    notification: RoslynNotification,
) -> Option<LspStoreEvent> {
    match notification {
        RoslynNotification::ProjectInitialized => Some(LspStoreEvent::RoslynProjectInitialized {
            language_server_id: server_id,
            language_server_name: server_name,
        }),
        RoslynNotification::ProjectNeedsRestore(params) => {
            Some(LspStoreEvent::RoslynProjectNeedsRestore {
                language_server_id: server_id,
                language_server_name: server_name,
                params,
            })
        }
        RoslynNotification::Other => None,
    }
}

pub fn register_notifications(lsp_store: WeakEntity<LspStore>, language_server: &LanguageServer) {
    let server_id = language_server.server_id();
    let server_name = language_server.name();

    language_server
        .on_notification::<ProjectInitializationComplete, _>({
            let lsp_store = lsp_store.clone();
            let server_name = server_name.clone();
            move |_, cx| {
                let Some(event) = notification_event(
                    server_id,
                    server_name.clone(),
                    RoslynNotification::ProjectInitialized,
                ) else {
                    return;
                };
                if let Some(lsp_store) = lsp_store.upgrade() {
                    let _ = lsp_store.update(cx, |_, cx| cx.emit(event));
                }
            }
        })
        .detach();

    language_server
        .on_notification::<ProjectNeedsRestore, _>({
            move |params, cx| {
                let Some(event) = notification_event(
                    server_id,
                    server_name.clone(),
                    RoslynNotification::ProjectNeedsRestore(params),
                ) else {
                    return;
                };
                if let Some(lsp_store) = lsp_store.upgrade() {
                    let _ = lsp_store.update(cx, |_, cx| cx.emit(event));
                }
            }
        })
        .detach();
}

/// Asks Roslyn to open `solution_path` as its workspace.
pub fn open_solution(
    language_server: Arc<LanguageServer>,
    solution_path: &Path,
    _cx: &AsyncApp,
) -> Task<Result<()>> {
    let params = SolutionOpenParams {
        solution: solution_path.to_string_lossy().into_owned(),
    };
    let result = language_server
        .notify::<SolutionOpen>(params)
        .context("Roslyn rejected solution/open");
    Task::ready(result)
}

/// Asks Roslyn to restore the projects that Roslyn reported as needing it.
pub fn restore(
    language_server: Arc<LanguageServer>,
    project_file_paths: &[PathBuf],
    cx: &AsyncApp,
) -> Task<Result<()>> {
    let params = RestoreParams {
        project_file_paths: project_file_paths
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect(),
    };
    cx.spawn(async move |_| {
        let result = language_server
            .request::<RoslynRestore>(params, SOLUTION_REQUEST_TIMEOUT)
            .await
            .into_response()
            .context("Roslyn rejected workspace/_roslyn_restore")?;
        if !result.success {
            anyhow::bail!(
                "Roslyn could not restore the solution: {}",
                result.message.unwrap_or_else(|| "no details".to_string())
            );
        }
        Ok(())
    })
}

/// Parameters of a project reference that needs restoration.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectIdentifier {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<Uri>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_framework: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_methods_match_the_roslyn_protocol() {
        assert_eq!(
            <SolutionOpen as lsp::notification::Notification>::METHOD,
            "solution/open"
        );
        assert_eq!(
            <RoslynRestore as lsp::request::Request>::METHOD,
            "workspace/_roslyn_restore"
        );
        assert_eq!(
            <ProjectInitializationComplete as lsp::notification::Notification>::METHOD,
            "workspace/projectInitializationComplete"
        );
        assert_eq!(
            <ProjectNeedsRestore as lsp::notification::Notification>::METHOD,
            "workspace/_roslyn_projectNeedsRestore"
        );
    }

    #[test]
    fn solution_open_params_serialize_the_solution_uri() {
        let value = serde_json::to_value(SolutionOpenParams {
            solution: "/repo/App.sln".to_string(),
        })
        .unwrap();
        assert_eq!(value["solution"], "/repo/App.sln");
    }

    #[test]
    fn restore_params_carry_project_file_paths() {
        let value = serde_json::to_value(RestoreParams {
            project_file_paths: vec![
                "/repo/App/App.csproj".to_string(),
                "/repo/Lib/Lib.csproj".to_string(),
            ],
        })
        .unwrap();
        assert_eq!(
            value["projectFilePaths"],
            serde_json::json!(["/repo/App/App.csproj", "/repo/Lib/Lib.csproj"])
        );
        let result: RestoreResult =
            serde_json::from_value(serde_json::json!({ "success": false, "message": "nope" }))
                .unwrap();
        assert!(!result.success);
        assert_eq!(result.message.as_deref(), Some("nope"));
    }

    #[test]
    fn only_the_roslyn_server_is_recognised() {
        assert!(is_roslyn_name(&LanguageServerName::new_static("roslyn")));
        assert!(!is_roslyn_name(&LanguageServerName::new_static(
            "csharp-ls"
        )));
        assert!(!is_roslyn_name(&LanguageServerName::new_static(
            "omnisharp"
        )));
    }

    #[test]
    fn notifications_map_to_store_events() {
        let name = LanguageServerName::new_static("roslyn");

        let initialized = notification_event(
            lsp::LanguageServerId(1),
            name.clone(),
            RoslynNotification::ProjectInitialized,
        )
        .unwrap();
        assert!(matches!(
            initialized,
            LspStoreEvent::RoslynProjectInitialized { language_server_id, .. } if language_server_id == lsp::LanguageServerId(1)
        ));

        let params = serde_json::json!({ "project": "file:///repo/App.csproj" });
        let needs_restore = notification_event(
            lsp::LanguageServerId(2),
            name,
            RoslynNotification::ProjectNeedsRestore(params.clone()),
        )
        .unwrap();
        assert!(matches!(
            needs_restore,
            LspStoreEvent::RoslynProjectNeedsRestore { params: ref received, .. } if *received == params
        ));

        assert!(
            notification_event(
                lsp::LanguageServerId(3),
                LanguageServerName::new_static("roslyn"),
                RoslynNotification::Other
            )
            .is_none()
        );
    }
}
