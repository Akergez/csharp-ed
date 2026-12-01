use anyhow::{Context as _, Result, bail};
use async_trait::async_trait;
use futures::StreamExt;
use futures::io::AsyncReadExt;
use gpui::AsyncApp;
use language::{LspAdapter, LspAdapterDelegate, LspInstaller, Toolchain};
use lsp::{LanguageServerBinary, LanguageServerName, Uri};
use project::{ContextProviderWithTasks, lsp_store::language_server_settings};
use serde_json::{Value, json};
use settings::SemanticTokenRules;
use smol::fs;
use std::{
    env::consts,
    ffi::OsStr,
    future::Future,
    path::{Path, PathBuf},
    sync::Arc,
};
use task::{HideStrategy, RevealTarget, TaskTemplate, TaskTemplates, VariableName};
use util::{ResultExt as _, archive::extract_zip, fs::remove_matching};

pub(crate) fn semantic_token_rules() -> SemanticTokenRules {
    let content = grammars::get_file("csharp/semantic_token_rules.json")
        .expect("missing csharp/semantic_token_rules.json");
    let json = std::str::from_utf8(&content.data).expect("invalid utf-8 in semantic_token_rules");
    settings::parse_json_with_comments::<SemanticTokenRules>(json)
        .expect("failed to parse csharp semantic_token_rules.json")
}

pub(crate) fn csharp_task_context() -> ContextProviderWithTasks {
    ContextProviderWithTasks::new(TaskTemplates(vec![TaskTemplate {
        label: "dotnet run".to_owned(),
        command: "dotnet".to_owned(),
        args: vec!["run".to_owned()],
        cwd: Some(VariableName::Dirname.template_value()),
        tags: vec!["csharp-main".to_owned()],
        ..TaskTemplate::default()
    }]))
}

pub(crate) fn csproj_task_context() -> ContextProviderWithTasks {
    ContextProviderWithTasks::new(TaskTemplates(vec![
        TaskTemplate {
            label: "Restore Current Project".to_owned(),
            command: "dotnet restore".to_owned(),
            args: vec![VariableName::File.template_value()],
            use_new_terminal: false,
            allow_concurrent_runs: false,
            reveal_target: RevealTarget::Center,
            hide: HideStrategy::OnSuccess,
            ..TaskTemplate::default()
        },
        TaskTemplate {
            label: "Build Current Project".to_owned(),
            command: "dotnet build".to_owned(),
            args: vec![VariableName::File.template_value()],
            use_new_terminal: false,
            allow_concurrent_runs: false,
            reveal_target: RevealTarget::Center,
            hide: HideStrategy::OnSuccess,
            ..TaskTemplate::default()
        },
    ]))
}

pub(crate) fn slnx_task_context() -> ContextProviderWithTasks {
    ContextProviderWithTasks::new(TaskTemplates(vec![
        TaskTemplate {
            label: "Restore Current Solution".to_owned(),
            command: "dotnet restore".to_owned(),
            args: vec![VariableName::File.template_value()],
            use_new_terminal: false,
            allow_concurrent_runs: false,
            reveal_target: RevealTarget::Center,
            hide: HideStrategy::OnSuccess,
            ..TaskTemplate::default()
        },
        TaskTemplate {
            label: "Build Current Solution".to_owned(),
            command: "dotnet build".to_owned(),
            args: vec![VariableName::File.template_value()],
            use_new_terminal: false,
            allow_concurrent_runs: false,
            reveal_target: RevealTarget::Center,
            hide: HideStrategy::OnSuccess,
            ..TaskTemplate::default()
        },
    ]))
}

// ---------------------------------------------------------------------------
// NuGet
// ---------------------------------------------------------------------------

const ROSLYN_NUGET_FEED_INDEX: &str = "https://api.nuget.org/v3/index.json";

async fn nuget_package_base_address(delegate: &Arc<dyn LspAdapterDelegate>) -> Result<String> {
    let mut response = delegate
        .http_client()
        .get(ROSLYN_NUGET_FEED_INDEX, Default::default(), true)
        .await?;
    let mut bytes = Vec::new();
    response.body_mut().read_to_end(&mut bytes).await?;

    let index: Value =
        serde_json::from_slice(&bytes).context("failed to parse NuGet service index")?;
    let base_url = index["resources"]
        .as_array()
        .context("invalid NuGet service index: missing 'resources' array")?
        .iter()
        .find(|r| r["@type"].as_str() == Some("PackageBaseAddress/3.0.0"))
        .and_then(|r| r["@id"].as_str())
        .context("PackageBaseAddress/3.0.0 not found in NuGet service index")?
        .trim_end_matches('/')
        .to_string();
    Ok(base_url)
}

async fn nuget_latest_version(
    delegate: &Arc<dyn LspAdapterDelegate>,
    package_id: &str,
) -> Result<String> {
    let base = nuget_package_base_address(delegate).await?;
    let lower_id = package_id.to_lowercase();
    let url = format!("{base}/{lower_id}/index.json");
    let mut response = delegate
        .http_client()
        .get(&url, Default::default(), true)
        .await?;
    let mut bytes = Vec::new();
    response
        .body_mut()
        .read_to_end(&mut bytes)
        .await
        .with_context(|| format!("reading NuGet version index for '{package_id}'"))?;
    let body: Value = serde_json::from_slice(&bytes)
        .with_context(|| format!("failed to parse NuGet version index for '{package_id}'"))?;
    let versions = body["versions"]
        .as_array()
        .with_context(|| format!("no versions array for NuGet package '{package_id}'"))?;
    versions
        .iter()
        .filter_map(|v| v.as_str())
        .filter_map(NuGetVersion::parse)
        .max()
        .map(|v| v.raw)
        .with_context(|| format!("no parseable versions found for NuGet package '{package_id}'"))
}

async fn nuget_download_and_extract(
    delegate: &Arc<dyn LspAdapterDelegate>,
    package_id: &str,
    version: &str,
    container_dir: &Path,
    version_dir: &Path,
) -> Result<()> {
    let base = nuget_package_base_address(delegate).await?;
    let lower_id = package_id.to_lowercase();
    let lower_version = version.to_lowercase();
    let url = format!("{base}/{lower_id}/{lower_version}/{lower_id}.{lower_version}.nupkg");

    let mut response = delegate
        .http_client()
        .get(&url, Default::default(), true)
        .await?;
    anyhow::ensure!(
        response.status().is_success(),
        "failed to download NuGet package '{package_id}' v{version}: status {}",
        response.status()
    );

    if !version_dir.exists() {
        extract_zip(version_dir, response.body_mut())
            .await
            .with_context(|| {
                format!("failed to download NuGet package '{package_id}' v{version}")
            })?;
    }
    remove_matching(container_dir, |entry| entry != version_dir).await;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct NuGetVersion {
    major: u64,
    minor: u64,
    patch: u64,
    revision: u64,
    prerelease: Option<String>,
    raw: String,
}

impl NuGetVersion {
    fn parse(input: &str) -> Option<Self> {
        let (core, prerelease) = match input.split_once('-') {
            Some((c, p)) => (c, Some(p.to_string())),
            None => (input, None),
        };

        let segments: Vec<u64> = core
            .split('.')
            .map(|s| s.parse::<u64>().ok())
            .collect::<Option<Vec<_>>>()?;

        let (major, minor, patch, revision) = match segments[..] {
            [major] => (major, 0, 0, 0),
            [major, minor] => (major, minor, 0, 0),
            [major, minor, patch] => (major, minor, patch, 0),
            [major, minor, patch, revision] => (major, minor, patch, revision),
            _ => return None,
        };

        Some(NuGetVersion {
            major,
            minor,
            patch,
            revision,
            prerelease,
            raw: input.to_string(),
        })
    }
}

fn cmp_prerelease_token(a: &str, b: &str) -> std::cmp::Ordering {
    match (a.parse::<u64>(), b.parse::<u64>()) {
        (Ok(na), Ok(nb)) => na.cmp(&nb),
        (Ok(_), Err(_)) => std::cmp::Ordering::Less,
        (Err(_), Ok(_)) => std::cmp::Ordering::Greater,
        (Err(_), Err(_)) => a.to_ascii_lowercase().cmp(&b.to_ascii_lowercase()),
    }
}

impl Ord for NuGetVersion {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        self.major
            .cmp(&other.major)
            .then(self.minor.cmp(&other.minor))
            .then(self.patch.cmp(&other.patch))
            .then(self.revision.cmp(&other.revision))
            .then_with(|| match (&self.prerelease, &other.prerelease) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => {
                    let mut a_parts = a.split('.');
                    let mut b_parts = b.split('.');
                    loop {
                        match (a_parts.next(), b_parts.next()) {
                            (Some(at), Some(bt)) => {
                                let ord = cmp_prerelease_token(at, bt);
                                if ord != Ordering::Equal {
                                    return ord;
                                }
                            }
                            (None, Some(_)) => return Ordering::Less,
                            (Some(_), None) => return Ordering::Greater,
                            (None, None) => return Ordering::Equal,
                        }
                    }
                }
            })
    }
}

impl PartialOrd for NuGetVersion {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

// ---------------------------------------------------------------------------
// Roslyn
// ---------------------------------------------------------------------------

const ROSLYN_PACKAGE_PREFIX: &str = "roslyn-language-server";
const ROSLYN_SERVER_BINARY: &str = "Microsoft.CodeAnalysis.LanguageServer";

pub struct RoslynLspAdapter;

impl RoslynLspAdapter {
    const SERVER_NAME: LanguageServerName = LanguageServerName::new_static("roslyn");

    fn rid() -> &'static str {
        match (consts::OS, consts::ARCH) {
            ("macos", "aarch64") => "osx-arm64",
            ("macos", _) => "osx-x64",
            ("linux", "aarch64") => "linux-arm64",
            ("linux", _) => "linux-x64",
            ("windows", "aarch64") => "win-arm64",
            ("windows", _) => "win-x64",
            _ => "any",
        }
    }

    fn package_id(rid: &str) -> String {
        format!("{ROSLYN_PACKAGE_PREFIX}.{rid}")
    }

    fn version_dir(container_dir: &Path, version: &str) -> PathBuf {
        container_dir.join(format!("roslyn-{version}"))
    }

    /// Finds the server DLL/executable inside an extracted version directory.
    async fn server_path(version_dir: &Path, rid: &str) -> Result<(PathBuf, bool)> {
        let tools_dir = version_dir.join("tools");
        let mut tfm = None;
        let mut entries = fs::read_dir(&tools_dir)
            .await
            .context("failed to read tools directory")?;
        while let Some(entry) = entries.next().await {
            let Some(entry) = entry.log_err() else {
                continue;
            };
            if entry
                .file_type()
                .await
                .is_ok_and(|file_type| file_type.is_dir())
            {
                tfm = entry.file_name().into_string().ok();
                break;
            }
        }
        let tfm = tfm.context("no TFM directory found inside the tools directory")?;

        let server_dir = tools_dir.join(tfm).join(rid);
        if rid == "any" {
            let dll = server_dir.join(format!("{ROSLYN_SERVER_BINARY}.dll"));
            anyhow::ensure!(dll.is_file(), "Roslyn server not found at {dll:?}");
            Ok((dll, false))
        } else {
            let exe = if rid.starts_with("win-") { ".exe" } else { "" };
            let path = server_dir.join(format!("{ROSLYN_SERVER_BINARY}{exe}"));
            anyhow::ensure!(path.is_file(), "Roslyn server not found at {path:?}");
            Ok((path, true))
        }
    }

    async fn binary_for_version_dir(
        version_dir: &Path,
        delegate: &dyn LspAdapterDelegate,
    ) -> Result<LanguageServerBinary> {
        let rid = Self::rid();
        let (path, is_exe) = Self::server_path(version_dir, rid).await?;
        let extra_args = vec!["--stdio".to_string(), "--autoLoadProjects".to_string()];

        if is_exe {
            Ok(LanguageServerBinary {
                path,
                env: None,
                arguments: extra_args.into_iter().map(Into::into).collect(),
            })
        } else {
            let dotnet = delegate
                .which(OsStr::new("dotnet"))
                .await
                .context("Roslyn requires the .NET SDK on PATH or `lsp.roslyn.binary.path`")?;
            let mut arguments = vec!["exec".into(), path.as_os_str().to_owned()];
            arguments.extend(extra_args.iter().map(|arg| arg.as_str().to_owned().into()));
            Ok(LanguageServerBinary {
                path: dotnet,
                env: None,
                arguments,
            })
        }
    }
}

#[async_trait(?Send)]
impl LspAdapter for RoslynLspAdapter {
    fn name(&self) -> LanguageServerName {
        Self::SERVER_NAME
    }

    async fn workspace_configuration(
        self: Arc<Self>,
        delegate: &Arc<dyn LspAdapterDelegate>,
        _: Option<Toolchain>,
        _: Option<Uri>,
        cx: &mut AsyncApp,
    ) -> Result<Value> {
        let settings = cx.update(|cx| {
            language_server_settings(delegate.as_ref(), &Self::SERVER_NAME, cx)
                .and_then(|s| s.settings.clone())
        });
        Ok(settings
            .map(transform_settings_for_roslyn)
            .unwrap_or(Value::Null))
    }
}

fn transform_settings_for_roslyn(settings: Value) -> Value {
    let mut roslyn_config = json!({
        // These code lenses show up as "Unknown Command" in Zed and don't do anything when clicked. Disable them by default.
        "csharp|code_lens.dotnet_enable_references_code_lens": false,
        "csharp|code_lens.dotnet_enable_tests_code_lens": false,
        // Enable inlay hints in the language server by default.
        "csharp|inlay_hints.dotnet_enable_inlay_hints_for_parameters": true,
        "csharp|inlay_hints.dotnet_enable_inlay_hints_for_literal_parameters": true,
        "csharp|inlay_hints.dotnet_enable_inlay_hints_for_indexer_parameters": true,
        "csharp|inlay_hints.dotnet_enable_inlay_hints_for_object_creation_parameters": true,
        "csharp|inlay_hints.dotnet_enable_inlay_hints_for_other_parameters": true,
        "csharp|inlay_hints.csharp_enable_inlay_hints_for_types": true,
        "csharp|inlay_hints.csharp_enable_inlay_hints_for_implicit_variable_types": true,
        "csharp|inlay_hints.csharp_enable_inlay_hints_for_lambda_parameter_types": true,
        "csharp|inlay_hints.csharp_enable_inlay_hints_for_implicit_object_creation": true,
        "csharp|inlay_hints.csharp_enable_inlay_hints_for_collection_expressions": true,
    });

    if let Some(config_map) = roslyn_config.as_object_mut()
        && let Value::Object(settings_map) = settings
    {
        for (key, value) in settings_map {
            if key.contains('|') {
                // `language|category` format: flatten nested keys onto the prefix.
                if let Value::Object(nested_settings) = value {
                    for (nested_key, nested_value) in nested_settings {
                        config_map.insert(format!("{key}.{nested_key}"), nested_value);
                    }
                }
            } else if key.contains('.') {
                // Already in roslyn-format settings.
                config_map.insert(key.clone(), value.clone());
            }
        }
    }

    roslyn_config
}

impl LspInstaller for RoslynLspAdapter {
    type BinaryVersion = String;

    async fn fetch_latest_server_version(
        &self,
        delegate: &Arc<dyn LspAdapterDelegate>,
        _: bool,
        _: &mut AsyncApp,
    ) -> Result<String> {
        let rid = Self::rid();
        let package_id = Self::package_id(rid);
        nuget_latest_version(delegate, &package_id).await
    }

    async fn check_if_user_installed(
        &self,
        _: &Arc<dyn LspAdapterDelegate>,
        _: Option<Toolchain>,
        _: &AsyncApp,
    ) -> Option<LanguageServerBinary> {
        None
    }

    fn check_if_version_installed(
        &self,
        version: &String,
        container_dir: &PathBuf,
        delegate: &Arc<dyn LspAdapterDelegate>,
    ) -> impl Send + Future<Output = Option<LanguageServerBinary>> + use<> {
        let container_dir = container_dir.clone();
        let delegate = delegate.clone();
        let version_dir = Self::version_dir(&container_dir, version);

        async move {
            Self::binary_for_version_dir(&version_dir, delegate.as_ref())
                .await
                .ok()
        }
    }

    fn fetch_server_binary(
        &self,
        latest_version: String,
        container_dir: PathBuf,
        delegate: &Arc<dyn LspAdapterDelegate>,
    ) -> impl Send + Future<Output = Result<LanguageServerBinary>> + use<> {
        let delegate = delegate.clone();

        async move {
            let rid = Self::rid();
            let package_id = Self::package_id(rid);
            let version_dir = Self::version_dir(&container_dir, &latest_version);

            if !version_dir.join("tools").exists() {
                nuget_download_and_extract(
                    &delegate,
                    &package_id,
                    &latest_version,
                    &container_dir,
                    &version_dir,
                )
                .await?;
            }

            Self::binary_for_version_dir(&version_dir, delegate.as_ref()).await
        }
    }

    async fn cached_server_binary(
        &self,
        container_dir: PathBuf,
        delegate: &dyn LspAdapterDelegate,
    ) -> Option<LanguageServerBinary> {
        let version_dir = cached_version_dir(&container_dir, Self::SERVER_NAME.as_ref()).await?;
        Self::binary_for_version_dir(&version_dir, delegate)
            .await
            .log_err()
    }
}

// ---------------------------------------------------------------------------
// csharp-ls
// ---------------------------------------------------------------------------

const CSHARP_LS_PACKAGE_ID: &str = "csharp-ls";
const CSHARP_LS_SERVER_DLL: &str = "CSharpLanguageServer.dll";
const DOTNET_HINT: &str = "csharp-ls requires the .NET SDK on PATH. Install .NET 10+ or set `lsp.csharp-ls.binary.path` to a working `csharp-ls` binary.";

pub struct CsharpLsLspAdapter;

impl CsharpLsLspAdapter {
    const SERVER_NAME: LanguageServerName = LanguageServerName::new_static("csharp-ls");
    const BINARY_NAME: &'static str = "csharp-ls";

    fn version_dir(container_dir: &Path, version: &str) -> PathBuf {
        container_dir.join(format!("csharp-ls-{version}"))
    }

    async fn dll_path(version_dir: &Path) -> Result<PathBuf> {
        let tools_dir = version_dir.join("tools");
        let mut tfm = None;
        let mut entries = fs::read_dir(&tools_dir)
            .await
            .context("failed to read tools directory")?;
        while let Some(entry) = entries.next().await {
            let Some(entry) = entry.log_err() else {
                continue;
            };
            if entry
                .file_type()
                .await
                .is_ok_and(|file_type| file_type.is_dir())
            {
                tfm = entry.file_name().into_string().ok();
                break;
            }
        }
        let tfm = tfm.context("no TFM directory found inside the tools directory")?;
        let dll_path = tools_dir.join(tfm).join("any").join(CSHARP_LS_SERVER_DLL);
        anyhow::ensure!(
            dll_path.is_file(),
            "csharp-ls package layout unexpected: missing entry DLL at {dll_path:?}"
        );
        Ok(dll_path)
    }

    async fn binary_for_version_dir(
        version_dir: &Path,
        delegate: &dyn LspAdapterDelegate,
    ) -> Result<LanguageServerBinary> {
        let dll_path = Self::dll_path(version_dir).await?;
        let dotnet = delegate
            .which(OsStr::new("dotnet"))
            .await
            .with_context(|| DOTNET_HINT.to_string())?;
        let env = delegate.shell_env().await;
        Ok(LanguageServerBinary {
            path: dotnet,
            env: Some(env),
            arguments: vec!["exec".into(), dll_path.as_os_str().to_owned()],
        })
    }
}

#[async_trait(?Send)]
impl LspAdapter for CsharpLsLspAdapter {
    fn name(&self) -> LanguageServerName {
        Self::SERVER_NAME
    }

    async fn workspace_configuration(
        self: Arc<Self>,
        delegate: &Arc<dyn LspAdapterDelegate>,
        _: Option<Toolchain>,
        _: Option<Uri>,
        cx: &mut AsyncApp,
    ) -> Result<Value> {
        let settings = cx.update(|cx| {
            language_server_settings(delegate.as_ref(), &Self::SERVER_NAME, cx)
                .and_then(|s| s.settings.clone())
        });
        Ok(settings
            .map(|s| json!({ "csharp": s }))
            .unwrap_or(Value::Null))
    }
}

impl LspInstaller for CsharpLsLspAdapter {
    type BinaryVersion = String;

    async fn fetch_latest_server_version(
        &self,
        delegate: &Arc<dyn LspAdapterDelegate>,
        _: bool,
        _: &mut AsyncApp,
    ) -> Result<String> {
        nuget_latest_version(delegate, CSHARP_LS_PACKAGE_ID).await
    }

    async fn check_if_user_installed(
        &self,
        delegate: &Arc<dyn LspAdapterDelegate>,
        _: Option<Toolchain>,
        _: &AsyncApp,
    ) -> Option<LanguageServerBinary> {
        let path = delegate.which(Self::BINARY_NAME.as_ref()).await?;
        let env = delegate.shell_env().await;
        Some(LanguageServerBinary {
            path,
            env: Some(env),
            arguments: vec![],
        })
    }

    fn check_if_version_installed(
        &self,
        version: &String,
        container_dir: &PathBuf,
        delegate: &Arc<dyn LspAdapterDelegate>,
    ) -> impl Send + Future<Output = Option<LanguageServerBinary>> + use<> {
        let container_dir = container_dir.clone();
        let delegate = delegate.clone();
        let version_dir = Self::version_dir(&container_dir, version);

        async move {
            Self::binary_for_version_dir(&version_dir, delegate.as_ref())
                .await
                .ok()
        }
    }

    fn fetch_server_binary(
        &self,
        latest_version: String,
        container_dir: PathBuf,
        delegate: &Arc<dyn LspAdapterDelegate>,
    ) -> impl Send + Future<Output = Result<LanguageServerBinary>> + use<> {
        let delegate = delegate.clone();

        async move {
            let version_dir = Self::version_dir(&container_dir, &latest_version);

            if !version_dir.join("tools").exists() {
                nuget_download_and_extract(
                    &delegate,
                    CSHARP_LS_PACKAGE_ID,
                    &latest_version,
                    &container_dir,
                    &version_dir,
                )
                .await?;
            }

            Self::binary_for_version_dir(&version_dir, delegate.as_ref()).await
        }
    }

    async fn cached_server_binary(
        &self,
        container_dir: PathBuf,
        delegate: &dyn LspAdapterDelegate,
    ) -> Option<LanguageServerBinary> {
        let version_dir = cached_version_dir(&container_dir, Self::SERVER_NAME.as_ref()).await?;
        Self::binary_for_version_dir(&version_dir, delegate)
            .await
            .log_err()
    }
}

// ---------------------------------------------------------------------------
// OmniSharp
// ---------------------------------------------------------------------------

pub struct OmnisharpLspAdapter;

impl OmnisharpLspAdapter {
    const SERVER_NAME: LanguageServerName = LanguageServerName::new_static("omnisharp");
    const REPO: &'static str = "OmniSharp/omnisharp-roslyn";

    fn asset_name() -> Result<String> {
        let os = consts::OS;
        let arch = consts::ARCH;
        let (asset_os, ext) = match os {
            "macos" => ("osx", "tar.gz"),
            "linux" => ("linux", "tar.gz"),
            "windows" => ("win", "zip"),
            other => bail!("unsupported OS for OmniSharp: {other}"),
        };
        let asset_arch = match arch {
            "aarch64" => "arm64",
            "x86" => "x86",
            "x86_64" => "x64",
            other => bail!("unsupported architecture for OmniSharp: {other}"),
        };
        Ok(format!("omnisharp-{asset_os}-{asset_arch}.{ext}"))
    }

    fn binary_path(version_dir: &Path) -> PathBuf {
        let exe = if consts::OS == "windows" {
            "OmniSharp.exe"
        } else {
            "OmniSharp"
        };
        version_dir.join(exe)
    }

    fn version_dir(container_dir: &Path, version: &str) -> PathBuf {
        container_dir.join(format!("omnisharp-{version}"))
    }
}

#[async_trait(?Send)]
impl LspAdapter for OmnisharpLspAdapter {
    fn name(&self) -> LanguageServerName {
        Self::SERVER_NAME
    }

    async fn workspace_configuration(
        self: Arc<Self>,
        _: &Arc<dyn LspAdapterDelegate>,
        _: Option<Toolchain>,
        _: Option<Uri>,
        _: &mut AsyncApp,
    ) -> Result<Value> {
        Ok(Value::Null)
    }
}

impl LspInstaller for OmnisharpLspAdapter {
    type BinaryVersion = String;

    async fn fetch_latest_server_version(
        &self,
        delegate: &Arc<dyn LspAdapterDelegate>,
        _: bool,
        _: &mut AsyncApp,
    ) -> Result<String> {
        let release =
            github_releases::latest_github_release(Self::REPO, true, false, delegate.http_client())
                .await?;
        let asset_name = Self::asset_name()?;
        release
            .assets
            .iter()
            .find(|asset| asset.name == asset_name)
            .with_context(|| format!("no asset found matching {asset_name:?}"))?;
        Ok(release.tag_name)
    }

    async fn check_if_user_installed(
        &self,
        delegate: &Arc<dyn LspAdapterDelegate>,
        _: Option<Toolchain>,
        _: &AsyncApp,
    ) -> Option<LanguageServerBinary> {
        let path = delegate.which("OmniSharp".as_ref()).await?;
        Some(LanguageServerBinary {
            path,
            env: None,
            arguments: vec!["-lsp".into()],
        })
    }

    fn check_if_version_installed(
        &self,
        version: &String,
        container_dir: &PathBuf,
        _delegate: &Arc<dyn LspAdapterDelegate>,
    ) -> impl Send + Future<Output = Option<LanguageServerBinary>> + use<> {
        let version_dir = Self::version_dir(&container_dir, version);

        async move {
            let binary_path = Self::binary_path(&version_dir);
            if !binary_path.is_file() {
                return None;
            }
            Some(LanguageServerBinary {
                path: binary_path,
                env: None,
                arguments: vec!["-lsp".into()],
            })
        }
    }

    fn fetch_server_binary(
        &self,
        latest_version: String,
        container_dir: PathBuf,
        delegate: &Arc<dyn LspAdapterDelegate>,
    ) -> impl Send + Future<Output = Result<LanguageServerBinary>> + use<> {
        let delegate = delegate.clone();

        async move {
            let release = github_releases::latest_github_release(
                Self::REPO,
                true,
                false,
                delegate.http_client(),
            )
            .await?;
            let asset_name = Self::asset_name()?;
            let asset = release
                .assets
                .iter()
                .find(|asset| asset.name == asset_name)
                .with_context(|| format!("no asset found matching {asset_name:?}"))?;

            let version_dir = Self::version_dir(&container_dir, &latest_version);
            let binary_path = Self::binary_path(&version_dir);

            if !binary_path.is_file() {
                let mut response = delegate
                    .http_client()
                    .get(&asset.browser_download_url, Default::default(), true)
                    .await?;
                if consts::OS == "windows" {
                    extract_zip(&version_dir, response.body_mut()).await?;
                } else {
                    let decompressed_bytes = async_compression::futures::bufread::GzipDecoder::new(
                        futures::io::BufReader::new(response.body_mut()),
                    );
                    let archive = async_tar::Archive::new(decompressed_bytes);
                    archive.unpack(&version_dir).await?;
                }
                remove_matching(&container_dir, |entry| entry != version_dir).await;
            }

            anyhow::ensure!(
                binary_path.is_file(),
                "OmniSharp binary not found at {binary_path:?} after download"
            );
            util::fs::make_file_executable(&binary_path).await?;
            Ok(LanguageServerBinary {
                path: binary_path,
                env: None,
                arguments: vec!["-lsp".into()],
            })
        }
    }

    async fn cached_server_binary(
        &self,
        container_dir: PathBuf,
        _: &dyn LspAdapterDelegate,
    ) -> Option<LanguageServerBinary> {
        let version_dir = cached_version_dir(&container_dir, Self::SERVER_NAME.as_ref()).await?;
        let binary_path = Self::binary_path(&version_dir);
        if binary_path.is_file() {
            Some(LanguageServerBinary {
                path: binary_path,
                env: None,
                arguments: vec!["-lsp".into()],
            })
        } else {
            None
        }
    }
}

async fn cached_version_dir(container_dir: &Path, prefix: &str) -> Option<PathBuf> {
    let mut last = None;
    let mut entries = fs::read_dir(container_dir).await.log_err()?;
    while let Some(entry) = entries.next().await {
        let Some(entry) = entry.log_err() else {
            continue;
        };
        let path = entry.path();
        if path.is_dir()
            && path
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with(prefix))
        {
            last = Some(path);
        }
    }
    last
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_nuget_version_parse_and_ord() {
        let v = NuGetVersion::parse("4.5.1").unwrap();
        assert_eq!(v.major, 4);
        assert_eq!(v.patch, 1);
        assert!(v.prerelease.is_none());

        let v2 = NuGetVersion::parse("4.5.1-beta.1").unwrap();
        assert_eq!(v2.prerelease.as_deref(), Some("beta.1"));

        assert!(v2 < NuGetVersion::parse("4.5.1").unwrap());
        assert!(
            NuGetVersion::parse("4.5.1-alpha").unwrap()
                < NuGetVersion::parse("4.5.1-beta").unwrap()
        );
        assert!(
            NuGetVersion::parse("4.5.1-beta.2").unwrap()
                > NuGetVersion::parse("4.5.1-beta.1").unwrap()
        );
        assert!(NuGetVersion::parse("4.5.2").unwrap() > NuGetVersion::parse("4.5.1").unwrap());
        assert!(NuGetVersion::parse("not-a-version").is_none());
    }

    #[test]
    fn test_transform_settings_for_roslyn_defaults() {
        let settings = transform_settings_for_roslyn(json!({}));
        assert_eq!(
            settings.get("csharp|inlay_hints.dotnet_enable_inlay_hints_for_parameters"),
            Some(&json!(true))
        );
        assert_eq!(
            settings.get("csharp|code_lens.dotnet_enable_references_code_lens"),
            Some(&json!(false))
        );
    }

    #[test]
    fn test_transform_settings_for_roslyn_user_overrides_and_flattening() {
        let user = json!({
            "csharp|symbol_search": {
                "dotnet_search_reference_assemblies": false,
            },
            "csharp|navigation": {
                "dotnet_navigate_to_decompiled_sources": false,
            },
            "csharp|code_lens.dotnet_enable_references_code_lens": {
                "nested": true,
            },
            "category.key": true,
        });
        let settings = transform_settings_for_roslyn(user);
        assert_eq!(
            settings.get("csharp|symbol_search.dotnet_search_reference_assemblies"),
            Some(&json!(false))
        );
        assert_eq!(
            settings.get("csharp|navigation.dotnet_navigate_to_decompiled_sources"),
            Some(&json!(false))
        );
        assert_eq!(
            settings.get("csharp|code_lens.dotnet_enable_references_code_lens.nested"),
            Some(&json!(true))
        );
        assert_eq!(settings.get("category.key"), Some(&json!(true)));
        // Defaults are preserved.
        assert_eq!(
            settings.get("csharp|code_lens.dotnet_enable_tests_code_lens"),
            Some(&json!(false))
        );
    }
}
