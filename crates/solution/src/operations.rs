//! Typed operation plans and their preflight validation.
//!
//! The UI never sends free-form commands or shell strings to the backend: it
//! builds one of these plans, and the same validation runs on both sides before
//! anything touches the file system. A plan that references a stale model, a
//! path outside the solution, or a node without the required capability is
//! rejected instead of being applied to a different target.

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::model::{Capability, Fingerprint, Generation, NodeId, NodeKind, SolutionSnapshot};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Operation {
    CreateFile {
        parent: NodeId,
        path: PathBuf,
        name: String,
        project_path: String,
    },
    CreateFolder {
        parent: NodeId,
        path: PathBuf,
        name: String,
        project_path: String,
    },
    RenameNode {
        target: NodeId,
        from: PathBuf,
        to: PathBuf,
        project_path: String,
    },
    DeleteNode {
        target: NodeId,
        path: PathBuf,
        project_path: String,
    },
    RestoreNode {
        path: PathBuf,
        trash_path: PathBuf,
        project_path: String,
    },
    AddInclude {
        parent: NodeId,
        path: PathBuf,
        project_path: String,
        logical_path: Option<String>,
    },
    RemoveInclude {
        target: NodeId,
        path: PathBuf,
        project_path: String,
    },
    RenameInclude {
        target: NodeId,
        from: PathBuf,
        to: PathBuf,
        project_path: String,
        is_directory: bool,
    },
    MoveInclude {
        target: NodeId,
        destination: NodeId,
        from: PathBuf,
        to: PathBuf,
        source_project: String,
        target_project: String,
        logical_path: Option<String>,
    },
    MoveNode {
        target: NodeId,
        destination: NodeId,
        from: PathBuf,
        to: PathBuf,
        source_project: String,
        target_project: String,
        logical_path: Option<String>,
    },
    AddProjectReference {
        project: NodeId,
        referenced: NodeId,
        project_path: String,
        target_path: String,
    },
    RemoveProjectReference {
        project: NodeId,
        referenced: NodeId,
        project_path: String,
        target_path: String,
    },
    AddPackage {
        project: NodeId,
        project_path: String,
        package: String,
        version: Option<String>,
        source: Option<String>,
    },
    RemovePackage {
        project: NodeId,
        project_path: String,
        package: String,
    },
    CreateConfiguration {
        name: String,
        copy_from: Option<String>,
    },
    RenameConfiguration {
        from: String,
        name: String,
    },
    DeleteConfiguration {
        name: String,
    },
    CreatePlatform {
        name: String,
        copy_from: Option<String>,
    },
    RenamePlatform {
        from: String,
        name: String,
    },
    DeletePlatform {
        name: String,
    },
    CreateProject {
        template: String,
        name: String,
        location: PathBuf,
        logical_path: Option<String>,
    },
    RemoveProject {
        project_path: String,
    },
    AddProject {
        project_path: String,
        logical_path: Option<String>,
    },
    RenameProject {
        project_path: String,
        new_name: String,
    },
    CreateSolutionFolder {
        name: String,
        parent: Option<String>,
    },
    RenameSolutionFolder {
        logical_path: String,
        new_name: String,
    },
    DeleteSolutionFolder {
        logical_path: String,
        force: bool,
    },
    AddSolutionItem {
        logical_path: String,
        item_path: String,
    },
    RemoveSolutionItem {
        logical_path: String,
        item_path: String,
    },
    MoveProjectToFolder {
        project_path: String,
        logical_path: Option<String>,
    },
}

impl Operation {
    /// The capability a node must advertise for this operation.
    fn required_capability(&self) -> Option<Capability> {
        match self {
            Self::CreateFile { .. }
            | Self::CreateFolder { .. }
            | Self::RestoreNode { .. }
            | Self::AddInclude { .. } => Some(Capability::AddFile),
            Self::RenameNode { .. } | Self::RenameInclude { .. } => Some(Capability::Rename),
            Self::DeleteNode { .. } | Self::RemoveInclude { .. } => Some(Capability::Delete),
            Self::MoveNode { .. } | Self::MoveInclude { .. } => Some(Capability::Move),
            Self::AddProjectReference { .. }
            | Self::RemoveProjectReference { .. }
            | Self::AddPackage { .. }
            | Self::RemovePackage { .. } => Some(Capability::Update),
            Self::CreateProject { .. } => Some(Capability::AddProject),
            Self::RemoveProject { .. } => Some(Capability::Remove),
            Self::AddProject { .. } => Some(Capability::AddProject),
            Self::RenameProject { .. } => Some(Capability::Rename),
            Self::CreateSolutionFolder { .. }
            | Self::RenameSolutionFolder { .. }
            | Self::DeleteSolutionFolder { .. }
            | Self::AddSolutionItem { .. }
            | Self::RemoveSolutionItem { .. }
            | Self::MoveProjectToFolder { .. }
            | Self::CreateConfiguration { .. }
            | Self::RenameConfiguration { .. }
            | Self::DeleteConfiguration { .. }
            | Self::CreatePlatform { .. }
            | Self::RenamePlatform { .. }
            | Self::DeletePlatform { .. } => None,
        }
    }

    fn targets(&self) -> Vec<&NodeId> {
        match self {
            Self::CreateFile { parent, .. }
            | Self::CreateFolder { parent, .. }
            | Self::AddInclude { parent, .. } => vec![parent],
            Self::RenameNode { target, .. }
            | Self::DeleteNode { target, .. }
            | Self::RemoveInclude { target, .. }
            | Self::RenameInclude { target, .. } => vec![target],
            Self::RestoreNode { .. } => Vec::new(),
            Self::MoveNode {
                target,
                destination,
                ..
            }
            | Self::MoveInclude {
                target,
                destination,
                ..
            } => vec![target, destination],
            Self::AddProjectReference {
                project,
                referenced,
                ..
            }
            | Self::RemoveProjectReference {
                project,
                referenced,
                ..
            } => vec![project, referenced],
            Self::AddPackage { project, .. } | Self::RemovePackage { project, .. } => vec![project],
            Self::CreateProject { .. } => Vec::new(),
            Self::CreateSolutionFolder { .. }
            | Self::RenameSolutionFolder { .. }
            | Self::DeleteSolutionFolder { .. }
            | Self::AddSolutionItem { .. }
            | Self::RemoveSolutionItem { .. }
            | Self::MoveProjectToFolder { .. }
            | Self::RemoveProject { .. }
            | Self::AddProject { .. }
            | Self::RenameProject { .. }
            | Self::CreateConfiguration { .. }
            | Self::RenameConfiguration { .. }
            | Self::DeleteConfiguration { .. }
            | Self::CreatePlatform { .. }
            | Self::RenamePlatform { .. }
            | Self::DeletePlatform { .. } => Vec::new(),
        }
    }

    pub fn wire_name(&self) -> &'static str {
        match self {
            Self::CreateFile { .. } => "createFile",
            Self::CreateFolder { .. } => "createFolder",
            Self::RenameNode { .. } => "rename",
            Self::DeleteNode { .. } => "delete",
            Self::RestoreNode { .. } => "restoreFile",
            Self::AddInclude { .. } => "addInclude",
            Self::RemoveInclude { .. } => "removeInclude",
            Self::RenameInclude { .. } => "renameInclude",
            Self::MoveInclude { .. } => "moveInclude",
            Self::MoveNode { .. } => "move",
            Self::AddProjectReference { .. } => "addProjectReference",
            Self::RemoveProjectReference { .. } => "removeProjectReference",
            Self::AddPackage { .. } => "addPackage",
            Self::RemovePackage { .. } => "removePackage",
            Self::CreateProject { .. } => "createProject",
            Self::RemoveProject { .. } => "removeProject",
            Self::AddProject { .. } => "addProject",
            Self::RenameProject { .. } => "renameProject",
            Self::CreateConfiguration { .. } => "createConfiguration",
            Self::RenameConfiguration { .. } => "renameConfiguration",
            Self::DeleteConfiguration { .. } => "deleteConfiguration",
            Self::CreatePlatform { .. } => "createPlatform",
            Self::RenamePlatform { .. } => "renamePlatform",
            Self::DeletePlatform { .. } => "deletePlatform",
            Self::CreateSolutionFolder { .. } => "createSolutionFolder",
            Self::RenameSolutionFolder { .. } => "renameSolutionFolder",
            Self::DeleteSolutionFolder { .. } => "deleteSolutionFolder",
            Self::AddSolutionItem { .. } => "addSolutionItem",
            Self::RemoveSolutionItem { .. } => "removeSolutionItem",
            Self::MoveProjectToFolder { .. } => "moveProjectToFolder",
        }
    }

    /// Project files this operation may rewrite. They are fingerprinted before
    /// the plan is sent so an external edit is detected instead of overwritten.
    pub fn project_paths(&self) -> Vec<&str> {
        match self {
            Self::CreateFile { project_path, .. }
            | Self::CreateFolder { project_path, .. }
            | Self::RenameNode { project_path, .. }
            | Self::DeleteNode { project_path, .. }
            | Self::RestoreNode { project_path, .. }
            | Self::AddInclude { project_path, .. }
            | Self::RemoveInclude { project_path, .. }
            | Self::RenameInclude { project_path, .. }
            | Self::AddPackage { project_path, .. }
            | Self::RemovePackage { project_path, .. } => vec![project_path.as_str()],
            Self::MoveInclude {
                source_project,
                target_project,
                ..
            } => vec![source_project.as_str(), target_project.as_str()],
            Self::MoveNode {
                source_project,
                target_project,
                ..
            }
            | Self::AddProjectReference {
                project_path: source_project,
                target_path: target_project,
                ..
            }
            | Self::RemoveProjectReference {
                project_path: source_project,
                target_path: target_project,
                ..
            } => vec![source_project.as_str(), target_project.as_str()],
            Self::CreateProject { .. }
            | Self::RemoveProject { .. }
            | Self::AddProject { .. }
            | Self::RenameProject { .. }
            | Self::CreateSolutionFolder { .. }
            | Self::RenameSolutionFolder { .. }
            | Self::DeleteSolutionFolder { .. }
            | Self::AddSolutionItem { .. }
            | Self::RemoveSolutionItem { .. }
            | Self::MoveProjectToFolder { .. }
            | Self::CreateConfiguration { .. }
            | Self::RenameConfiguration { .. }
            | Self::DeleteConfiguration { .. }
            | Self::CreatePlatform { .. }
            | Self::RenamePlatform { .. }
            | Self::DeletePlatform { .. } => Vec::new(),
        }
    }

    fn physical_paths(&self) -> Vec<&Path> {
        match self {
            Self::CreateFile { path, .. }
            | Self::CreateFolder { path, .. }
            | Self::DeleteNode { path, .. }
            | Self::RestoreNode { path, .. }
            | Self::AddInclude { path, .. }
            | Self::RemoveInclude { path, .. } => vec![path.as_path()],
            Self::RenameNode { from, to, .. }
            | Self::RenameInclude { from, to, .. }
            | Self::MoveNode { from, to, .. }
            | Self::MoveInclude { from, to, .. } => vec![from.as_path(), to.as_path()],
            _ => Vec::new(),
        }
    }

    fn names(&self) -> Vec<&str> {
        match self {
            Self::CreateFile { name, .. } | Self::CreateFolder { name, .. } => {
                vec![name.as_str()]
            }
            Self::RenameNode { to, .. }
            | Self::RenameInclude { to, .. }
            | Self::MoveNode { to, .. }
            | Self::MoveInclude { to, .. } => to
                .file_name()
                .and_then(|name| name.to_str())
                .map(|name| vec![name])
                .unwrap_or_default(),
            Self::CreateProject { name, template, .. } => {
                vec![name.as_str(), template.as_str()]
            }
            Self::AddPackage { package, .. } | Self::RemovePackage { package, .. } => {
                vec![package.as_str()]
            }
            Self::CreateConfiguration { name, .. }
            | Self::RenameConfiguration { name, .. }
            | Self::DeleteConfiguration { name }
            | Self::CreatePlatform { name, .. }
            | Self::RenamePlatform { name, .. }
            | Self::DeletePlatform { name } => vec![name.as_str()],
            Self::CreateSolutionFolder { name, .. } => vec![name.as_str()],
            Self::RenameSolutionFolder { new_name, .. } | Self::RenameProject { new_name, .. } => {
                vec![new_name.as_str()]
            }
            _ => Vec::new(),
        }
    }

    fn extra_json(&self) -> serde_json::Value {
        match self {
            Self::CreateSolutionFolder { name, parent } => {
                serde_json::json!({ "name": name, "parent": parent })
            }
            Self::RenameSolutionFolder {
                logical_path,
                new_name,
            } => serde_json::json!({ "logicalPath": logical_path, "name": new_name }),
            Self::DeleteSolutionFolder {
                logical_path,
                force,
            } => serde_json::json!({ "logicalPath": logical_path, "force": force }),
            Self::AddSolutionItem {
                logical_path,
                item_path,
            }
            | Self::RemoveSolutionItem {
                logical_path,
                item_path,
            } => serde_json::json!({
                "logicalPath": logical_path,
                "itemPath": item_path,
            }),
            Self::MoveProjectToFolder {
                project_path,
                logical_path,
            } => serde_json::json!({
                "projectPath": project_path,
                "logicalPath": logical_path,
            }),
            Self::CreateProject {
                template,
                name,
                location,
                logical_path,
            } => serde_json::json!({
                "template": template,
                "name": name,
                "location": location.to_string_lossy(),
                "logicalPath": logical_path,
            }),
            Self::RemoveProject { project_path } => {
                serde_json::json!({ "projectPath": project_path })
            }
            Self::AddProject {
                project_path,
                logical_path,
            } => serde_json::json!({
                "projectPath": project_path,
                "logicalPath": logical_path,
            }),
            Self::RenameProject {
                project_path,
                new_name,
            } => serde_json::json!({
                "projectPath": project_path,
                "name": new_name,
            }),
            Self::AddInclude {
                path,
                project_path,
                logical_path,
                ..
            } => serde_json::json!({
                "path": path.to_string_lossy(),
                "projectPath": project_path,
                "logicalPath": logical_path,
            }),
            Self::RemoveInclude {
                path, project_path, ..
            } => serde_json::json!({
                "path": path.to_string_lossy(),
                "projectPath": project_path,
            }),
            Self::RenameInclude {
                from,
                to,
                project_path,
                is_directory,
                ..
            } => serde_json::json!({
                "from": from.to_string_lossy(),
                "to": to.to_string_lossy(),
                "projectPath": project_path,
                "isDirectory": is_directory,
            }),
            Self::MoveInclude {
                from,
                to,
                source_project,
                target_project,
                logical_path,
                ..
            } => serde_json::json!({
                "from": from.to_string_lossy(),
                "to": to.to_string_lossy(),
                "sourceProjectPath": source_project,
                "targetProjectPath": target_project,
                "logicalPath": logical_path,
            }),
            Self::CreateFile {
                path, project_path, ..
            }
            | Self::CreateFolder {
                path, project_path, ..
            } => serde_json::json!({
                "path": path.to_string_lossy(),
                "isDirectory": matches!(self, Self::CreateFolder { .. }),
                "projectPaths": [project_path],
            }),
            Self::RenameNode {
                from,
                to,
                project_path,
                ..
            } => serde_json::json!({
                "from": from.to_string_lossy(),
                "to": to.to_string_lossy(),
                "projectPaths": [project_path],
            }),
            Self::DeleteNode {
                path, project_path, ..
            } => serde_json::json!({
                "path": path.to_string_lossy(),
                "projectPaths": [project_path],
            }),
            Self::RestoreNode {
                path,
                trash_path,
                project_path,
            } => serde_json::json!({
                "path": path.to_string_lossy(),
                "trashPath": trash_path.to_string_lossy(),
                "projectPaths": [project_path],
            }),
            Self::MoveNode {
                from,
                to,
                source_project,
                target_project,
                logical_path,
                ..
            } => serde_json::json!({
                "from": from.to_string_lossy(),
                "to": to.to_string_lossy(),
                "sourceProjectPath": source_project,
                "targetProjectPath": target_project,
                "logicalPath": logical_path,
            }),
            Self::AddProjectReference {
                project_path,
                target_path,
                ..
            }
            | Self::RemoveProjectReference {
                project_path,
                target_path,
                ..
            } => serde_json::json!({
                "projectPath": project_path,
                "targetPath": target_path,
            }),
            Self::AddPackage {
                project_path,
                package,
                version,
                source,
                ..
            } => serde_json::json!({
                "projectPath": project_path,
                "package": package,
                "version": version,
                "source": source,
            }),
            Self::RemovePackage {
                project_path,
                package,
                ..
            } => serde_json::json!({
                "projectPath": project_path,
                "package": package,
            }),
            Self::CreateConfiguration { name, copy_from } => serde_json::json!({
                "name": name,
                "copyFrom": copy_from,
            }),
            Self::RenameConfiguration { from, name } => serde_json::json!({
                "from": from,
                "name": name,
            }),
            Self::DeleteConfiguration { name } => serde_json::json!({ "name": name }),
            Self::CreatePlatform { name, copy_from } => serde_json::json!({
                "name": name,
                "copyFrom": copy_from,
            }),
            Self::RenamePlatform { from, name } => serde_json::json!({
                "from": from,
                "name": name,
            }),
            Self::DeletePlatform { name } => serde_json::json!({ "name": name }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperationPlan {
    pub generation: Generation,
    /// Fingerprints of the files the operation will modify, as observed when
    /// the UI built the plan.
    pub fingerprints: Vec<(PathBuf, Fingerprint)>,
    pub operation: Operation,
}

impl OperationPlan {
    /// Wire form shared with the backend's `validateOperation` handler.
    pub fn to_json(&self) -> serde_json::Value {
        let target_ids = self
            .operation
            .targets()
            .into_iter()
            .map(|id| serde_json::Value::String(id.to_string()))
            .collect::<Vec<_>>();
        let names = self
            .operation
            .names()
            .into_iter()
            .map(|name| serde_json::Value::String(name.to_string()))
            .collect::<Vec<_>>();
        let paths = self
            .fingerprints
            .iter()
            .map(|(path, fingerprint)| {
                serde_json::json!({
                    "path": path.to_string_lossy(),
                    "fingerprint": fingerprint.as_str(),
                })
            })
            .collect::<Vec<_>>();

        let mut value = serde_json::json!({
            "generation": self.generation.value(),
            "operation": self.operation.wire_name(),
            "targetIds": target_ids,
            "names": names,
            "paths": paths,
        });
        if let (Some(target), Some(extra)) = (
            value.as_object_mut(),
            self.operation.extra_json().as_object(),
        ) {
            for (key, value) in extra {
                target.insert(key.clone(), value.clone());
            }
        }
        value
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreflightError {
    StaleGeneration {
        expected: Generation,
        actual: Generation,
    },
    UnknownNode(NodeId),
    MissingCapability {
        node: NodeId,
        capability: Capability,
    },
    UnsupportedNode {
        node: NodeId,
        kind: NodeKind,
    },
    PathEscapesSolution(PathBuf),
    UnexpectedPath {
        node: NodeId,
        path: PathBuf,
    },
    UnknownProject(PathBuf),
    InvalidName(String),
    FingerprintMismatch(PathBuf),
}

impl std::fmt::Display for PreflightError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::StaleGeneration { expected, actual } => write!(
                f,
                "the solution changed since generation {expected} (current {actual})"
            ),
            Self::UnknownNode(node) => write!(f, "node {node} is not part of the solution"),
            Self::MissingCapability { node, capability } => {
                write!(f, "node {node} does not support '{}'", capability.as_wire())
            }
            Self::UnsupportedNode { node, kind } => {
                write!(
                    f,
                    "node {node} of kind '{}' is not supported",
                    kind.as_wire()
                )
            }
            Self::PathEscapesSolution(path) => {
                write!(f, "path {} is outside the solution", path.display())
            }
            Self::UnexpectedPath { node, path } => {
                write!(f, "path {} does not belong to node {node}", path.display())
            }
            Self::UnknownProject(path) => {
                write!(f, "project {} is not part of the solution", path.display())
            }
            Self::InvalidName(name) => write!(f, "name {name:?} is not valid"),
            Self::FingerprintMismatch(path) => {
                write!(
                    f,
                    "{} changed outside Zed; reload before retrying",
                    path.display()
                )
            }
        }
    }
}

impl std::error::Error for PreflightError {}

impl SolutionSnapshot {
    /// Validates a plan against this snapshot and the current files on disk.
    pub fn preflight(&self, root: &Path, plan: &OperationPlan) -> Result<(), PreflightError> {
        let actual = self.generation();
        if plan.generation != actual {
            return Err(PreflightError::StaleGeneration {
                expected: plan.generation,
                actual,
            });
        }

        for name in plan.operation.names() {
            validate_name(name)?;
        }
        for path in plan.operation.physical_paths() {
            if !is_within(root, path) {
                return Err(PreflightError::PathEscapesSolution(path.to_path_buf()));
            }
        }
        let capability = plan.operation.required_capability();
        for target in plan.operation.targets() {
            let node = self
                .node(target)
                .ok_or_else(|| PreflightError::UnknownNode(target.clone()))?;

            let is_move_destination = matches!(
                &plan.operation,
                Operation::MoveNode { destination, .. } | Operation::MoveInclude { destination, .. }
                if destination == target
            );
            let required = if is_move_destination {
                Some(Capability::AddFile)
            } else {
                capability.clone()
            };
            if let Some(capability) = required {
                if !node.can(capability.clone()) {
                    return Err(PreflightError::MissingCapability {
                        node: target.clone(),
                        capability,
                    });
                }
            }

            if let Some(path) = &node.physical_path {
                if !is_within(root, path) {
                    return Err(PreflightError::PathEscapesSolution(path.clone()));
                }
            }
        }

        for project_path in plan.operation.project_paths() {
            let project_path = PathBuf::from(project_path);
            let belongs_to_solution = self.all_projects().any(|project| {
                project.physical_path.as_ref().is_some_and(|candidate| {
                    normalize(root, candidate) == normalize(root, &project_path)
                })
            });
            if !belongs_to_solution {
                return Err(PreflightError::UnknownProject(project_path));
            }
        }

        match &plan.operation {
            Operation::CreateFile {
                parent, path, name, ..
            }
            | Operation::CreateFolder {
                parent, path, name, ..
            } => {
                let node = self
                    .node(parent)
                    .ok_or_else(|| PreflightError::UnknownNode(parent.clone()))?;
                let base = match node.kind {
                    NodeKind::Project => node.physical_path.as_deref().and_then(Path::parent),
                    NodeKind::Folder | NodeKind::SolutionFolder => node.physical_path.as_deref(),
                    _ => None,
                };
                let expected = base.map(|base| normalize(root, &base.join(name)));
                if expected.as_ref() != Some(&normalize(root, path)) {
                    return Err(PreflightError::UnexpectedPath {
                        node: parent.clone(),
                        path: path.clone(),
                    });
                }
            }
            Operation::AddInclude { .. } => {}
            Operation::RenameNode { target, from, .. }
            | Operation::DeleteNode {
                target, path: from, ..
            }
            | Operation::RemoveInclude {
                target, path: from, ..
            }
            | Operation::RenameInclude { target, from, .. }
            | Operation::MoveNode { target, from, .. }
            | Operation::MoveInclude { target, from, .. } => {
                let node = self
                    .node(target)
                    .ok_or_else(|| PreflightError::UnknownNode(target.clone()))?;
                if node
                    .physical_path
                    .as_ref()
                    .map(|path| normalize(root, path))
                    != Some(normalize(root, from))
                {
                    return Err(PreflightError::UnexpectedPath {
                        node: target.clone(),
                        path: from.clone(),
                    });
                }
            }
            _ => {}
        }

        if let Operation::MoveNode { destination, .. }
        | Operation::MoveInclude { destination, .. } = &plan.operation
        {
            let node = self
                .node(destination)
                .ok_or_else(|| PreflightError::UnknownNode(destination.clone()))?;
            if !matches!(
                node.kind,
                NodeKind::Folder | NodeKind::Project | NodeKind::SolutionFolder
            ) {
                return Err(PreflightError::UnsupportedNode {
                    node: destination.clone(),
                    kind: node.kind,
                });
            }
        }

        for (path, expected) in &plan.fingerprints {
            if !is_within(root, path) {
                return Err(PreflightError::PathEscapesSolution(path.clone()));
            }
            let actual = fingerprint_files([path.as_path()]);
            if &actual != expected {
                return Err(PreflightError::FingerprintMismatch(path.clone()));
            }
        }

        Ok(())
    }
}

/// Names never enter a command line or a path unchecked.
fn validate_name(name: &str) -> Result<(), PreflightError> {
    let mut components = Path::new(name).components();
    let single_component = matches!(
        (components.next(), components.next()),
        (Some(std::path::Component::Normal(_)), None)
    );
    let invalid_characters = [
        '/', '\\', '\0', ';', '&', '|', '`', '$', '<', '>', '"', '\'',
    ];
    if name.is_empty()
        || name == ".."
        || !single_component
        || name
            .chars()
            .any(|character| invalid_characters.contains(&character))
    {
        return Err(PreflightError::InvalidName(name.to_string()));
    }
    Ok(())
}

/// Lexical check that `path` stays below `root`. The solution root is
/// canonicalized by the caller; the child is normalized without touching disk so
/// that a file that is about to be created can be validated too.
pub fn is_within(root: &Path, path: &Path) -> bool {
    let path = normalize(root, path);
    let root = normalize(root, root);
    path.starts_with(&root)
}

fn normalize(root: &Path, path: &Path) -> PathBuf {
    let combined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    };
    let mut result = PathBuf::new();
    for component in combined.components() {
        match component {
            std::path::Component::ParentDir => {
                result.pop();
            }
            std::path::Component::CurDir => {}
            other => result.push(other.as_os_str()),
        }
    }
    result
}

/// Same algorithm as the backend: sorted paths and contents, separated by NUL.
pub fn fingerprint_files<'a>(paths: impl IntoIterator<Item = &'a Path>) -> Fingerprint {
    let mut paths = paths.into_iter().map(Path::to_path_buf).collect::<Vec<_>>();
    paths.sort();
    paths.dedup();

    let mut hash = Sha256::new();
    for path in paths {
        hash.update(path.to_string_lossy().replace('\\', "/").as_bytes());
        hash.update([0]);
        match std::fs::read(&path) {
            Ok(contents) => hash.update(contents),
            Err(_) => hash.update(b"<missing>"),
        }
        hash.update([0]);
    }

    Fingerprint::new(hex::encode(hash.finalize()))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::model::PROTOCOL_VERSION;

    fn scratch(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "zed-solution-operations-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn snapshot(root: &Path) -> SolutionSnapshot {
        SolutionSnapshot::parse(
            &serde_json::to_vec(&json!({
                "protocolVersion": PROTOCOL_VERSION,
                "generation": 4,
                "solutionPath": root.join("App.sln"),
                "name": "App",
                "format": "sln",
                "rootDirectory": root,
                "fingerprint": "abc",
                "configurations": ["Debug"],
                "platforms": ["Any CPU"],
                "projects": [{
                    "id": "proj:app",
                    "kind": "project",
                    "name": "App",
                    "physicalPath": root.join("App/App.csproj"),
                    "capabilities": ["rename", "delete", "update", "remove", "addFile"],
                    "children": [{
                        "id": "doc:app:Program.cs",
                        "kind": "document",
                        "name": "Program.cs",
                        "logicalPath": "Program.cs",
                        "physicalPath": root.join("App/Program.cs"),
                        "capabilities": ["open", "rename", "delete"]
                    }]
                }]
            }))
            .unwrap(),
        )
        .unwrap()
    }

    fn plan(generation: u64, operation: Operation) -> OperationPlan {
        OperationPlan {
            generation: Generation::new(generation),
            fingerprints: Vec::new(),
            operation,
        }
    }

    #[test]
    fn rejects_path_traversal_in_names_and_out_of_tree_nodes() {
        let root = scratch("traversal");
        let model = snapshot(&root);

        let error = model
            .preflight(
                &root,
                &plan(
                    4,
                    Operation::CreateFile {
                        parent: NodeId::new("proj:app"),
                        path: root.join("App/outside.cs"),
                        name: "../../outside".into(),
                        project_path: root.join("App/App.csproj").to_string_lossy().into(),
                    },
                ),
            )
            .unwrap_err();
        assert_eq!(error, PreflightError::InvalidName("../../outside".into()));

        let error = model
            .preflight(
                &root,
                &plan(
                    4,
                    Operation::CreateFile {
                        parent: NodeId::new("proj:app"),
                        path: root.join("App/file.cs"),
                        name: "file; rm -rf /".into(),
                        project_path: root.join("App/App.csproj").to_string_lossy().into(),
                    },
                ),
            )
            .unwrap_err();
        assert!(matches!(error, PreflightError::InvalidName(_)));

        let outside = std::env::temp_dir().join("outside.csproj");
        std::fs::write(&outside, "<Project />").unwrap();
        let mut escaped = snapshot(&root);
        escaped.projects[0].physical_path = Some(outside.clone());
        let error = escaped
            .preflight(
                &root,
                &plan(
                    4,
                    Operation::DeleteNode {
                        target: NodeId::new("proj:app"),
                        path: root.join("App/App.csproj"),
                        project_path: root.join("App/App.csproj").to_string_lossy().into(),
                    },
                ),
            )
            .unwrap_err();
        assert_eq!(error, PreflightError::PathEscapesSolution(outside));

        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn plan_serializes_to_the_backend_contract() {
        let root = scratch("wire");
        let path = root.join("App/App.csproj");
        let plan = OperationPlan {
            generation: Generation::new(9),
            fingerprints: vec![(path.clone(), Fingerprint::new("abc"))],
            operation: Operation::RenameNode {
                target: NodeId::new("proj:app"),
                from: root.join("App/App.csproj"),
                to: root.join("App/App2.csproj"),
                project_path: root.join("App/App.csproj").to_string_lossy().into(),
            },
        };

        let value = plan.to_json();
        assert_eq!(value["generation"], 9);
        assert_eq!(value["operation"], "rename");
        assert_eq!(value["targetIds"], serde_json::json!(["proj:app"]));
        assert_eq!(value["names"], serde_json::json!(["App2.csproj"]));
        assert_eq!(value["paths"][0]["path"], path.to_string_lossy().as_ref());
        assert_eq!(value["paths"][0]["fingerprint"], "abc");

        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn solution_folder_operations_serialize_backend_parameters() {
        let plan = |operation| OperationPlan {
            generation: Generation::new(1),
            fingerprints: Vec::new(),
            operation,
        };

        let value = plan(Operation::CreateSolutionFolder {
            name: "Tools".into(),
            parent: Some("src".into()),
        })
        .to_json();
        assert_eq!(value["operation"], "createSolutionFolder");
        assert_eq!(value["name"], "Tools");
        assert_eq!(value["parent"], "src");

        let value = plan(Operation::DeleteSolutionFolder {
            logical_path: "/Tools/".into(),
            force: true,
        })
        .to_json();
        assert_eq!(value["logicalPath"], "/Tools/");
        assert_eq!(value["force"], true);

        let value = plan(Operation::MoveProjectToFolder {
            project_path: "App/App.csproj".into(),
            logical_path: Some("/Tools/".into()),
        })
        .to_json();
        assert_eq!(value["projectPath"], "App/App.csproj");
        assert_eq!(value["logicalPath"], "/Tools/");
    }

    #[test]
    fn rejects_stale_generation_and_missing_capabilities() {
        let root = scratch("stale");
        let snapshot = snapshot(&root);

        let error = snapshot
            .preflight(
                &root,
                &plan(
                    3,
                    Operation::RenameNode {
                        target: NodeId::new("doc:app:Program.cs"),
                        from: root.join("App/Program.cs"),
                        to: root.join("App/Main.cs"),
                        project_path: root.join("App/App.csproj").to_string_lossy().into(),
                    },
                ),
            )
            .unwrap_err();
        assert_eq!(
            error,
            PreflightError::StaleGeneration {
                expected: Generation::new(3),
                actual: Generation::new(4),
            }
        );

        let error = snapshot
            .preflight(
                &root,
                &plan(
                    4,
                    Operation::AddPackage {
                        project: NodeId::new("doc:app:Program.cs"),
                        project_path: root.join("App/App.csproj").to_string_lossy().into(),
                        package: "Newtonsoft.Json".into(),
                        version: None,
                        source: None,
                    },
                ),
            )
            .unwrap_err();
        assert_eq!(
            error,
            PreflightError::MissingCapability {
                node: NodeId::new("doc:app:Program.cs"),
                capability: Capability::Update,
            }
        );

        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn rejects_target_files_changed_outside_zed() {
        let root = scratch("fingerprint");
        std::fs::create_dir_all(root.join("App")).unwrap();
        let project = root.join("App/App.csproj");
        std::fs::write(&project, "<Project />").unwrap();
        let snapshot = snapshot(&root);
        let fingerprint = fingerprint_files([project.as_path()]);

        let valid = OperationPlan {
            generation: Generation::new(4),
            fingerprints: vec![(project.clone(), fingerprint)],
            operation: Operation::RenameNode {
                target: NodeId::new("proj:app"),
                from: root.join("App/App.csproj"),
                to: root.join("App/App2.csproj"),
                project_path: root.join("App/App.csproj").to_string_lossy().into(),
            },
        };
        snapshot.preflight(&root, &valid).unwrap();

        std::fs::write(&project, "<Project><PropertyGroup /></Project>").unwrap();
        let error = snapshot.preflight(&root, &valid).unwrap_err();
        assert_eq!(error, PreflightError::FingerprintMismatch(project));

        std::fs::remove_dir_all(&root).ok();
    }
}
