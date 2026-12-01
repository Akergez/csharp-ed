use anyhow::{Context as _, Result, bail};
use async_trait::async_trait;
use collections::HashMap;
use dap::{
    StartDebuggingRequestArguments, StartDebuggingRequestArgumentsRequest,
    adapters::{
        AdapterVersion, DapDelegate, DebugAdapter, DebugAdapterBinary, DebugAdapterName,
        DebugTaskDefinition, DownloadedFileType, download_adapter_from_github,
        latest_github_release,
    },
};
use gpui::AsyncApp;
use language::LanguageName;
use serde_json::{Map, Value, json};
use std::{
    env::consts,
    ffi::OsStr,
    path::PathBuf,
    sync::{Arc, OnceLock},
};
use task::{DebugRequest, DebugScenario, ZedDebugConfig};

pub(crate) struct NetcoredbgAdapter {
    cached_binary_path: OnceLock<PathBuf>,
}

impl NetcoredbgAdapter {
    const ADAPTER_NAME: &'static str = "netcoredbg";
    const REPO: &'static str = "Samsung/netcoredbg";

    async fn latest_adapter_version(delegate: &Arc<dyn DapDelegate>) -> Result<AdapterVersion> {
        let release =
            latest_github_release(Self::REPO, true, false, delegate.http_client()).await?;

        let (os, arch) = (consts::OS, consts::ARCH);
        let asset_name = match (os, arch) {
            ("macos", "aarch64") => "netcoredbg-osx-arm64.zip",
            ("linux", "aarch64") => "netcoredbg-linux-arm64.tar.gz",
            ("linux", _) => "netcoredbg-linux-amd64.tar.gz",
            ("windows", _) => "netcoredbg-win64.zip",
            (os, arch) => {
                bail!("netcoredbg has no build for {os} {arch}; set `dap.netcoredbg.binary`")
            }
        };
        let asset = release
            .assets
            .iter()
            .find(|asset| asset.name == asset_name)
            .with_context(|| {
                format!(
                    "netcoredbg {} has no asset '{asset_name}'; set `dap.netcoredbg.binary`",
                    release.tag_name
                )
            })?;

        Ok(AdapterVersion {
            tag_name: release.tag_name.clone(),
            url: asset.browser_download_url.clone(),
        })
    }

    async fn download(&self, delegate: &Arc<dyn DapDelegate>) -> Result<PathBuf> {
        if let Some(path) = self.cached_binary_path.get().cloned() {
            return Ok(path);
        }

        let version = Self::latest_adapter_version(delegate).await?;
        let file_type = if version.url.ends_with(".zip") {
            DownloadedFileType::Zip
        } else {
            DownloadedFileType::GzipTar
        };

        let version_path = download_adapter_from_github(
            Self::ADAPTER_NAME.into(),
            version,
            file_type,
            delegate.as_ref(),
        )
        .await?;

        // Every release archive extracts to a `netcoredbg/` directory.
        let exe = if consts::OS == "windows" {
            "netcoredbg.exe"
        } else {
            "netcoredbg"
        };
        let binary_path = version_path.join("netcoredbg").join(exe);

        anyhow::ensure!(
            binary_path.is_file(),
            "netcoredbg binary not found at {binary_path:?} after download"
        );
        util::fs::make_file_executable(&binary_path).await?;

        self.cached_binary_path.set(binary_path.clone()).ok();
        Ok(binary_path)
    }
}

impl Default for NetcoredbgAdapter {
    fn default() -> Self {
        Self {
            cached_binary_path: OnceLock::new(),
        }
    }
}

#[async_trait(?Send)]
impl DebugAdapter for NetcoredbgAdapter {
    fn name(&self) -> DebugAdapterName {
        DebugAdapterName(Self::ADAPTER_NAME.into())
    }

    fn adapter_language_name(&self) -> Option<LanguageName> {
        Some(LanguageName::new_static("CSharp"))
    }

    fn dap_schema(&self) -> serde_json::Value {
        serde_json::from_str(include_str!("netcoredbg.json"))
            .expect("netcoredbg schema should be valid JSON")
    }

    async fn config_from_zed_format(&self, zed_scenario: ZedDebugConfig) -> Result<DebugScenario> {
        let adapter_config = match zed_scenario.request {
            DebugRequest::Launch(launch) => json!({
                "request": "launch",
                "program": launch.program,
                "args": launch.args,
                "cwd": launch.cwd,
                "env": launch
                    .env
                    .into_iter()
                    .map(|(k, v)| (k, Value::String(v)))
                    .collect::<Map<_, _>>(),
                "stopAtEntry": zed_scenario.stop_on_entry.unwrap_or(false),
                "justMyCode": true,
            }),
            DebugRequest::Attach(attach) => json!({
                "request": "attach",
                "processId": attach
                    .process_id
                    .context("attaching requires a process id")?,
            }),
        };

        Ok(DebugScenario {
            label: zed_scenario.label,
            adapter: zed_scenario.adapter,
            build: None,
            config: adapter_config,
            tcp_connection: None,
        })
    }

    async fn get_binary(
        &self,
        delegate: &Arc<dyn DapDelegate>,
        task_definition: &DebugTaskDefinition,
        user_installed_path: Option<PathBuf>,
        user_args: Option<Vec<String>>,
        user_env: Option<HashMap<String, String>>,
        _: &mut AsyncApp,
    ) -> Result<DebugAdapterBinary> {
        let config = &task_definition.config;
        let command = match user_installed_path {
            Some(path) => path.to_string_lossy().into_owned(),
            None => match delegate.which(OsStr::new("netcoredbg")).await {
                Some(path) => path.to_string_lossy().into_owned(),
                None => self
                    .download(delegate)
                    .await?
                    .to_string_lossy()
                    .into_owned(),
            },
        };

        Ok(DebugAdapterBinary {
            command: Some(command),
            arguments: user_args.unwrap_or_else(|| vec!["--interpreter=vscode".into()]),
            envs: user_env.unwrap_or_default(),
            cwd: task_definition
                .config
                .get("cwd")
                .and_then(Value::as_str)
                .map(PathBuf::from),
            connection: None,
            request_args: StartDebuggingRequestArguments {
                request: self.request_kind(config).await?,
                configuration: config.clone(),
            },
        })
    }

    async fn request_kind(
        &self,
        config: &serde_json::Value,
    ) -> Result<StartDebuggingRequestArgumentsRequest> {
        match config.get("request").and_then(Value::as_str) {
            Some("launch") => Ok(StartDebuggingRequestArgumentsRequest::Launch),
            Some("attach") => Ok(StartDebuggingRequestArgumentsRequest::Attach),
            Some(other) => bail!("unsupported request '{other}'; expected launch or attach"),
            None => bail!("debug configuration is missing \"request\""),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use collections::FxHashMap;
    use task::LaunchRequest;

    #[gpui::test]
    async fn test_request_kind_launch_attach() {
        let adapter = NetcoredbgAdapter::default();
        let launch = json!({ "request": "launch" });
        assert!(matches!(
            adapter.request_kind(&launch).await.unwrap(),
            StartDebuggingRequestArgumentsRequest::Launch
        ));
        let attach = json!({ "request": "attach" });
        assert!(matches!(
            adapter.request_kind(&attach).await.unwrap(),
            StartDebuggingRequestArgumentsRequest::Attach
        ));
        assert!(adapter.request_kind(&json!({})).await.is_err());
        assert!(
            adapter
                .request_kind(&json!({"request": "fork"}))
                .await
                .is_err()
        );
    }

    #[gpui::test]
    async fn test_config_from_zed_format_launch() {
        let adapter = NetcoredbgAdapter::default();
        let mut env = FxHashMap::default();
        env.insert("DOTNET_ENV".to_string(), "test".to_string());
        let scenario = zed_config_launch(env);
        let scenario = adapter.config_from_zed_format(scenario).await.unwrap();
        assert_eq!(scenario.config.get("request").unwrap(), "launch");
        assert_eq!(
            scenario.config.get("program").unwrap().as_str().unwrap(),
            "/tmp/app.dll"
        );
        assert_eq!(
            scenario
                .config
                .get("args")
                .unwrap()
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(scenario.config.get("stopAtEntry").unwrap(), true);
        assert_eq!(scenario.config.get("justMyCode").unwrap(), true);
    }

    fn zed_config_launch(env: FxHashMap<String, String>) -> ZedDebugConfig {
        ZedDebugConfig {
            label: "Debug".into(),
            adapter: "netcoredbg".into(),
            request: task::DebugRequest::Launch(LaunchRequest {
                program: "/tmp/app.dll".into(),
                cwd: Some(PathBuf::from("/tmp")),
                args: vec!["--arg1".into()],
                env,
            }),
            stop_on_entry: Some(true),
        }
    }
}
