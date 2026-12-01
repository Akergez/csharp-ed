use anyhow::{Context as _, Result};
use async_trait::async_trait;
use dap::{DapLocator, DebugRequest, adapters::DebugAdapterName};
use gpui::{BackgroundExecutor, SharedString};
use serde_json::json;
use task::{BuildTaskDefinition, DebugScenario, LaunchRequest, SpawnInTerminal, TaskTemplate};
use util::command::new_command;

pub struct DotnetLocator;

#[async_trait]
impl DapLocator for DotnetLocator {
    fn name(&self) -> SharedString {
        SharedString::new_static("dotnet")
    }

    /// Turns `dotnet run [options] [-- program args]` into a `dotnet build` task.
    async fn create_scenario(
        &self,
        build_config: &TaskTemplate,
        resolved_label: &str,
        adapter: &DebugAdapterName,
    ) -> Option<DebugScenario> {
        if build_config.command != "dotnet" || build_config.args.first()? != "run" {
            return None;
        }

        let mut args = build_config.args[1..].iter().cloned();
        let mut project = None;
        let mut build_args = Vec::new();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--" => break,
                // `dotnet build` takes the project positionally.
                "--project" => project = args.next(),
                // Options `dotnet build` would reject.
                "--launch-profile" | "-lp" => {
                    args.next();
                }
                "--no-launch-profile" | "--no-build" => {}
                _ => match arg
                    .strip_prefix("--project=")
                    .or(arg.strip_prefix("--project:"))
                {
                    Some(path) => project = Some(path.into()),
                    None => build_args.push(arg),
                },
            }
        }
        let program_args: Vec<String> = args.collect();

        let template = TaskTemplate {
            label: build_config.label.clone(),
            command: build_config.command.clone(),
            args: ["build".to_owned()]
                .into_iter()
                .chain(project)
                .chain(build_args)
                .collect(),
            cwd: build_config.cwd.clone(),
            ..build_config.clone()
        };

        Some(DebugScenario {
            label: resolved_label.to_string().into(),
            adapter: adapter.0.clone(),
            build: Some(BuildTaskDefinition::Template {
                task_template: template,
                locator_name: Some(self.name()),
            }),
            // Zed merges this over the request returned by `run`.
            config: json!({ "args": program_args }),
            tcp_connection: None,
        })
    }

    /// Finds the assembly the `dotnet build` task produced.
    async fn run(
        &self,
        build_config: SpawnInTerminal,
        _executor: BackgroundExecutor,
    ) -> Result<DebugRequest> {
        let cwd = build_config
            .cwd
            .clone()
            .context("the dotnet build task has no working directory")?;
        let cwd = cwd.to_string_lossy().into_owned();

        // Processes started by locators don't run in the task's directory, so
        // the project has to be passed as an absolute path.
        let mut args = build_config.args;
        match args.get(1) {
            Some(project) if !project.starts_with('-') => args[1] = resolve(&cwd, project),
            _ => args.insert(1, cwd.clone()),
        }
        args.extend(["-getProperty:TargetPath".into(), "-nologo".into()]);

        let output = new_command("dotnet")
            .args(args.iter().cloned())
            .envs(build_config.env.iter().map(|(k, v)| (k.clone(), v.clone())))
            .current_dir(&cwd)
            .output()
            .await?;
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();

        if !output.status.success() {
            // MSBuild reports most errors on stdout.
            let stderr = String::from_utf8_lossy(&output.stderr);
            let reason = if stderr.trim().is_empty() {
                &stdout
            } else {
                stderr.trim()
            };
            anyhow::bail!("`dotnet {}` failed: {reason}", args.join(" "));
        }
        if stdout.is_empty() {
            return Err(anyhow::anyhow!(
                "MSBuild reported no TargetPath for '{}'; for a multi-targeted project, pass `-f <framework>`",
                args[1]
            ));
        }

        Ok(DebugRequest::Launch(LaunchRequest {
            program: stdout,
            cwd: Some(cwd.into()),
            args: Vec::new(),
            env: build_config.env.into_iter().collect(),
        }))
    }
}

fn resolve(cwd: &str, path: &str) -> String {
    let is_absolute = path.starts_with(['/', '\\']) || path.get(1..2) == Some(":");
    if is_absolute {
        path.to_owned()
    } else {
        format!("{cwd}/{path}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use task::TaskTemplate;

    fn run_task(args: Vec<&str>) -> TaskTemplate {
        TaskTemplate {
            label: "dotnet run".to_owned(),
            command: "dotnet".to_owned(),
            args: args.iter().map(|s| s.to_string()).collect(),
            ..TaskTemplate::default()
        }
    }

    #[gpui::test]
    async fn test_resolve_absolute_and_relative() {
        assert_eq!(resolve("/tmp/project", "/usr/bin/app"), "/usr/bin/app");
        assert_eq!(
            resolve("/tmp/project", "sub/dir/app"),
            "/tmp/project/sub/dir/app"
        );
        assert_eq!(resolve("/tmp/project", "C:\\app.dll"), "C:\\app.dll");
        assert_eq!(
            resolve("/tmp/project", "./relative"),
            "/tmp/project/./relative"
        );
    }

    #[gpui::test]
    async fn test_create_scenario_dotnet_run() {
        let locator = DotnetLocator;
        let adapter = DebugAdapterName("netcoredbg".into());
        let task = run_task(vec!["run"]);
        let scenario = locator
            .create_scenario(&task, "Debug", &adapter)
            .await
            .unwrap();
        let BuildTaskDefinition::Template {
            task_template,
            locator_name,
        } = scenario.build.unwrap()
        else {
            panic!("expected template build task");
        };
        assert_eq!(locator_name.unwrap(), "dotnet");
        assert_eq!(task_template.command, "dotnet");
        assert_eq!(task_template.args, vec!["build".to_string()]);
        assert_eq!(
            scenario
                .config
                .get("args")
                .unwrap()
                .as_array()
                .unwrap()
                .len(),
            0
        );
    }

    #[gpui::test]
    async fn test_create_scenario_project_and_program_args() {
        let locator = DotnetLocator;
        let adapter = DebugAdapterName("netcoredbg".into());
        let task = run_task(vec![
            "run",
            "--project",
            "src/app.csproj",
            "--no-launch-profile",
            "--",
            "--verbose",
            "arg1",
        ]);
        let scenario = locator
            .create_scenario(&task, "Debug", &adapter)
            .await
            .unwrap();
        let BuildTaskDefinition::Template { task_template, .. } = scenario.build.unwrap() else {
            panic!("expected template build task");
        };
        assert_eq!(
            task_template.args,
            vec!["build".to_string(), "src/app.csproj".to_string()]
        );
        let args = scenario.config.get("args").unwrap().as_array().unwrap();
        assert_eq!(args, &vec!["--verbose".to_string(), "arg1".to_string()]);
    }

    #[gpui::test]
    async fn test_create_scenario_project_equals_and_launch_profile() {
        let locator = DotnetLocator;
        let adapter = DebugAdapterName("netcoredbg".into());
        let task = run_task(vec![
            "run",
            "--project=src/app.csproj",
            "--launch-profile",
            "Production",
            "-f",
            "net8.0",
        ]);
        let scenario = locator
            .create_scenario(&task, "Debug", &adapter)
            .await
            .unwrap();
        let BuildTaskDefinition::Template { task_template, .. } = scenario.build.unwrap() else {
            panic!("expected template build task");
        };
        assert_eq!(
            task_template.args,
            vec![
                "build".to_string(),
                "src/app.csproj".to_string(),
                "-f".to_string(),
                "net8.0".to_string(),
            ]
        );
    }

    #[gpui::test]
    async fn test_create_scenario_rejects_non_dotnet_run() {
        let locator = DotnetLocator;
        let adapter = DebugAdapterName("netcoredbg".into());
        let task = run_task(vec!["build"]);
        assert!(
            locator
                .create_scenario(&task, "Debug", &adapter)
                .await
                .is_none()
        );

        let task = TaskTemplate {
            label: "other".to_owned(),
            command: "cargo".to_owned(),
            args: vec!["run".to_owned()],
            ..TaskTemplate::default()
        };
        assert!(
            locator
                .create_scenario(&task, "Debug", &adapter)
                .await
                .is_none()
        );
    }
}
