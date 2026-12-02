//! Immutable model of a C# solution as produced by the .NET backend.
//!
//! The backend serializes `SolutionSnapshot` verbatim, so the JSON property
//! names and shapes here are a contract shared with
//! `crates/solution/backend/Zed.SolutionService/Solutions/SolutionModel.cs`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context as _, Result, bail};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Protocol version understood by this crate. The backend rejects a handshake
/// with any other value.
pub const PROTOCOL_VERSION: u32 = 1;

/// Stable identifier of a node in a solution snapshot.
///
/// Ids are produced by the backend from the node kind plus a stable key (a
/// project GUID or a canonical physical path) and the full logical path. They
/// never depend on the position of a node in the tree, which is what lets the
/// UI keep selection and expansion across reloads and reordering.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct NodeId(Arc<str>);

impl NodeId {
    pub fn new(id: impl Into<Arc<str>>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for NodeId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "NodeId({:?})", self.as_str())
    }
}

impl std::fmt::Display for NodeId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Monotonic counter of model loads for a single solution.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Generation(u64);

impl Generation {
    pub const ZERO: Self = Self(0);

    pub fn new(value: u64) -> Self {
        Self(value)
    }

    pub fn value(self) -> u64 {
        self.0
    }

    /// Returns the next generation, saturating instead of wrapping.
    pub fn next(self) -> Self {
        Self(self.0.saturating_add(1))
    }
}

impl From<u64> for Generation {
    fn from(value: u64) -> Self {
        Self(value)
    }
}

impl std::fmt::Display for Generation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Hash over the solution and project files a snapshot was built from.
///
/// The backend recomputes it before applying an operation; a mismatch means the
/// model the UI is showing is stale and the operation must be rejected instead
/// of overwriting somebody else's change.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Fingerprint(String);

impl Fingerprint {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum NodeKind {
    Solution,
    SolutionFolder,
    Project,
    Folder,
    Document,
    ProjectReference,
    PackageReference,
    Unknown,
}

impl NodeKind {
    pub fn from_wire(value: &str) -> Self {
        match value {
            "solution" => Self::Solution,
            "solutionFolder" => Self::SolutionFolder,
            "project" => Self::Project,
            "folder" => Self::Folder,
            "document" => Self::Document,
            "projectReference" => Self::ProjectReference,
            "packageReference" => Self::PackageReference,
            _ => Self::Unknown,
        }
    }

    pub fn as_wire(self) -> &'static str {
        match self {
            Self::Solution => "solution",
            Self::SolutionFolder => "solutionFolder",
            Self::Project => "project",
            Self::Folder => "folder",
            Self::Document => "document",
            Self::ProjectReference => "projectReference",
            Self::PackageReference => "packageReference",
            Self::Unknown => "unknown",
        }
    }

    pub fn is_reference(self) -> bool {
        matches!(self, Self::ProjectReference | Self::PackageReference)
    }
}

impl Serialize for NodeKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for NodeKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// An action the backend is willing to perform on a node.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Capability {
    Open,
    Rename,
    Delete,
    Move,
    AddFile,
    AddFolder,
    AddProject,
    Remove,
    OpenProject,
    Update,
    Other(String),
}

impl Capability {
    pub fn from_wire(value: &str) -> Self {
        match value {
            "open" => Self::Open,
            "rename" => Self::Rename,
            "delete" => Self::Delete,
            "move" => Self::Move,
            "addFile" => Self::AddFile,
            "addFolder" => Self::AddFolder,
            "addProject" => Self::AddProject,
            "remove" => Self::Remove,
            "openProject" => Self::OpenProject,
            "update" => Self::Update,
            other => Self::Other(other.to_string()),
        }
    }

    pub fn as_wire(&self) -> &str {
        match self {
            Self::Open => "open",
            Self::Rename => "rename",
            Self::Delete => "delete",
            Self::Move => "move",
            Self::AddFile => "addFile",
            Self::AddFolder => "addFolder",
            Self::AddProject => "addProject",
            Self::Remove => "remove",
            Self::OpenProject => "openProject",
            Self::Update => "update",
            Self::Other(value) => value,
        }
    }
}

impl Serialize for Capability {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for Capability {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DiagnosticSeverity {
    Error,
    Warning,
    Info,
}

impl DiagnosticSeverity {
    fn from_wire(value: &str) -> Self {
        match value {
            "error" => Self::Error,
            "warning" => Self::Warning,
            _ => Self::Info,
        }
    }
}

impl Serialize for DiagnosticSeverity {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(match self {
            Self::Error => "error",
            Self::Warning => "warning",
            Self::Info => "info",
        })
    }
}

impl<'de> Deserialize<'de> for DiagnosticSeverity {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Diagnostic {
    pub severity: DiagnosticSeverity,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<NodeId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SolutionNode {
    pub id: NodeId,
    #[serde(deserialize_with = "deserialize_kind")]
    pub kind: NodeKind,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logical_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub physical_path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<NodeId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_id: Option<NodeId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declared_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_framework: Option<String>,
    /// Hash of the project file this node was built from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<Fingerprint>,
    #[serde(default)]
    pub is_virtual: bool,
    #[serde(default)]
    pub is_linked: bool,
    #[serde(default)]
    pub capabilities: Vec<Capability>,
    #[serde(default)]
    pub children: Vec<SolutionNode>,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

fn deserialize_kind<'de, D: Deserializer<'de>>(deserializer: D) -> Result<NodeKind, D::Error> {
    Ok(NodeKind::from_wire(&String::deserialize(deserializer)?))
}

impl SolutionNode {
    pub fn can(&self, capability: Capability) -> bool {
        self.capabilities.contains(&capability)
    }

    pub fn has_error(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|diagnostic| diagnostic.severity == DiagnosticSeverity::Error)
    }

    /// Walks this subtree depth-first, including this node.
    pub fn descendants(&self) -> impl Iterator<Item = &SolutionNode> {
        struct Walk<'a> {
            stack: Vec<&'a SolutionNode>,
        }

        impl<'a> Iterator for Walk<'a> {
            type Item = &'a SolutionNode;

            fn next(&mut self) -> Option<Self::Item> {
                let node = self.stack.pop()?;
                // Push in reverse so children are visited in document order.
                self.stack.extend(node.children.iter().rev());
                Some(node)
            }
        }

        Walk { stack: vec![self] }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SolutionFormat {
    Sln,
    Slnx,
    Other(String),
}

impl SolutionFormat {
    pub fn from_wire(value: &str) -> Self {
        match value {
            "sln" => Self::Sln,
            "slnx" => Self::Slnx,
            other => Self::Other(other.to_string()),
        }
    }

    pub fn as_wire(&self) -> &str {
        match self {
            Self::Sln => "sln",
            Self::Slnx => "slnx",
            Self::Other(value) => value,
        }
    }
}

impl Serialize for SolutionFormat {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for SolutionFormat {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self::from_wire(&String::deserialize(deserializer)?))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchTarget {
    pub project_id: NodeId,
    pub project_path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_framework: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configuration: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
    /// Hash of the project file this node was built from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<Fingerprint>,
    pub command: String,
    #[serde(default)]
    pub arguments: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_directory: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_command: Option<String>,
    #[serde(default)]
    pub is_runnable: bool,
}

/// A complete, immutable view of one loaded solution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SolutionSnapshot {
    pub protocol_version: u32,
    pub generation: u64,
    pub solution_path: PathBuf,
    pub name: String,
    pub format: SolutionFormat,
    pub root_directory: PathBuf,
    pub fingerprint: Fingerprint,
    #[serde(default)]
    pub configurations: Vec<String>,
    #[serde(default)]
    pub platforms: Vec<String>,
    #[serde(default)]
    pub solution_folders: Vec<SolutionNode>,
    #[serde(default)]
    pub projects: Vec<SolutionNode>,
    #[serde(default)]
    pub launch_targets: Vec<LaunchTarget>,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

impl SolutionSnapshot {
    pub fn parse(json: &[u8]) -> Result<Self> {
        let snapshot: Self =
            serde_json::from_slice(json).context("solution snapshot is not valid JSON")?;
        if snapshot.protocol_version != PROTOCOL_VERSION {
            bail!(
                "solution snapshot uses protocol version {}, expected {}",
                snapshot.protocol_version,
                PROTOCOL_VERSION
            );
        }
        Ok(snapshot)
    }

    pub fn generation(&self) -> Generation {
        Generation::new(self.generation)
    }

    /// Depth-first iterator over solution folders and projects, including the
    /// containers themselves. Solution folders come first, matching the order
    /// the backend emits them in.
    pub fn nodes(&self) -> impl Iterator<Item = &SolutionNode> {
        self.solution_folders
            .iter()
            .chain(self.projects.iter())
            .flat_map(SolutionNode::descendants)
    }

    pub fn node(&self, id: &NodeId) -> Option<&SolutionNode> {
        self.nodes().find(|node| &node.id == id)
    }

    pub fn project_fingerprint(&self, id: &NodeId) -> Option<&Fingerprint> {
        self.project(id)?.fingerprint.as_ref()
    }

    /// Project ids whose project file changed or that are new compared to
    /// `previous`. Unchanged projects keep their stable ids and are not
    /// reported, so the UI does not treat them as updated.
    pub fn changed_project_ids(&self, previous: &SolutionSnapshot) -> Vec<NodeId> {
        self.all_projects()
            .filter(|project| {
                previous
                    .project(&project.id)
                    .map(|old| old.fingerprint != project.fingerprint)
                    .unwrap_or(true)
            })
            .map(|project| project.id.clone())
            .collect()
    }

    /// Every project in the solution, including projects nested inside solution
    /// folders. Solution folders are logical containers, so a project is not
    /// less of a project when it is not directly under the solution root.
    pub fn all_projects(&self) -> impl Iterator<Item = &SolutionNode> {
        self.solution_folders
            .iter()
            .flat_map(SolutionNode::descendants)
            .chain(self.projects.iter())
            .filter(|node| node.kind == NodeKind::Project)
    }

    pub fn project(&self, id: &NodeId) -> Option<&SolutionNode> {
        self.all_projects().find(|project| &project.id == id)
    }

    /// Finds the document node whose canonical physical path equals `path`.
    ///
    /// Paths are compared canonically rather than by file name, so a request to
    /// reveal `src/App/Program.cs` never selects `src/Lib/Program.cs`.
    pub fn document_at_path(&self, path: &Path) -> Option<&SolutionNode> {
        let path = normalize_for_comparison(path);
        self.nodes()
            .filter(|node| node.kind == NodeKind::Document)
            .find(|node| {
                node.physical_path
                    .as_deref()
                    .is_some_and(|candidate| normalize_for_comparison(candidate) == path)
            })
    }

    /// Returns the ancestors of `id`, outermost first, excluding the node
    /// itself. Used to reveal a document by expanding its parents only.
    pub fn ancestors_of(&self, id: &NodeId) -> Option<Vec<NodeId>> {
        fn walk<'a>(
            node: &'a SolutionNode,
            id: &NodeId,
            trail: &mut Vec<&'a NodeId>,
        ) -> Option<Vec<NodeId>> {
            if &node.id == id {
                return Some(trail.iter().map(|id| (*id).clone()).collect());
            }
            trail.push(&node.id);
            for child in &node.children {
                if let Some(ancestors) = walk(child, id, trail) {
                    return Some(ancestors);
                }
            }
            trail.pop();
            None
        }

        for root in self.solution_folders.iter().chain(self.projects.iter()) {
            if &root.id == id {
                return Some(Vec::new());
            }
            let mut trail = vec![&root.id];
            for child in &root.children {
                if let Some(ancestors) = walk(child, id, &mut trail) {
                    return Some(ancestors);
                }
            }
        }
        None
    }

    /// Rejects a snapshot that would make id-based selection ambiguous.
    pub fn validate(&self) -> Result<()> {
        let mut seen = HashSet::new();
        for node in self.nodes() {
            if node.id.as_str().is_empty() {
                bail!("solution node '{}' has an empty id", node.name);
            }
            if !seen.insert(&node.id) {
                bail!("solution contains duplicate node id '{}'", node.id);
            }
        }
        Ok(())
    }
}

fn normalize_for_comparison(path: &Path) -> String {
    let path = path.to_string_lossy().replace('\\', "/");
    let path = path.trim_end_matches('/').to_string();
    if cfg!(windows) {
        path.to_lowercase()
    } else {
        path
    }
}

/// Returns the canonical solution path key used for per-workspace persistence.
pub fn solution_key(path: &Path) -> String {
    normalize_for_comparison(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document(project: &str, logical_path: &str, physical_path: &str) -> serde_json::Value {
        serde_json::json!({
            "id": format!("doc:{project}:{logical_path}"),
            "kind": "document",
            "name": logical_path.rsplit('/').next().unwrap(),
            "logicalPath": logical_path,
            "physicalPath": physical_path,
            "projectId": project,
            "capabilities": ["open", "rename", "delete", "move"]
        })
    }

    fn project(id: &str, name: &str, documents: Vec<serde_json::Value>) -> serde_json::Value {
        serde_json::json!({
            "id": id,
            "kind": "project",
            "name": name,
            "physicalPath": format!("/repo/{name}/{name}.csproj"),
            "capabilities": ["remove", "openProject"],
            "children": documents
        })
    }

    fn snapshot(projects: Vec<serde_json::Value>) -> serde_json::Value {
        serde_json::json!({
            "protocolVersion": PROTOCOL_VERSION,
            "generation": 7,
            "solutionPath": "/repo/App.sln",
            "name": "App",
            "format": "sln",
            "rootDirectory": "/repo",
            "fingerprint": "abc123",
            "configurations": ["Debug", "Release"],
            "platforms": ["Any CPU"],
            "projects": projects,
            "launchTargets": []
        })
    }

    fn parse(value: serde_json::Value) -> SolutionSnapshot {
        let snapshot = SolutionSnapshot::parse(&serde_json::to_vec(&value).unwrap()).unwrap();
        snapshot.validate().unwrap();
        snapshot
    }

    #[test]
    fn ids_survive_reordering() {
        let first = parse(snapshot(vec![
            project(
                "proj:a",
                "A",
                vec![document("proj:a", "Program.cs", "/repo/A/Program.cs")],
            ),
            project(
                "proj:b",
                "B",
                vec![document("proj:b", "Program.cs", "/repo/B/Program.cs")],
            ),
        ]));
        let second = parse(snapshot(vec![
            project(
                "proj:b",
                "B",
                vec![document("proj:b", "Program.cs", "/repo/B/Program.cs")],
            ),
            project(
                "proj:a",
                "A",
                vec![document("proj:a", "Program.cs", "/repo/A/Program.cs")],
            ),
        ]));

        let first_ids = first
            .nodes()
            .map(|node| node.id.clone())
            .collect::<Vec<_>>();
        let second_ids = second
            .nodes()
            .map(|node| node.id.clone())
            .collect::<Vec<_>>();
        assert_eq!(first_ids.len(), second_ids.len());
        assert_eq!(
            first_ids.iter().cloned().collect::<HashSet<_>>(),
            second_ids.iter().cloned().collect::<HashSet<_>>()
        );
    }

    #[test]
    fn same_file_name_in_different_logical_paths_gets_distinct_ids() {
        let snapshot = parse(snapshot(vec![
            project(
                "proj:a",
                "A",
                vec![document("proj:a", "Program.cs", "/repo/A/Program.cs")],
            ),
            project(
                "proj:b",
                "B",
                vec![document("proj:b", "Program.cs", "/repo/B/Program.cs")],
            ),
        ]));

        let documents = snapshot
            .nodes()
            .filter(|node| node.kind == NodeKind::Document)
            .collect::<Vec<_>>();
        assert_eq!(documents.len(), 2);
        assert_ne!(documents[0].id, documents[1].id);
        assert_eq!(
            snapshot
                .document_at_path(Path::new("/repo/B/Program.cs"))
                .unwrap()
                .id
                .as_str(),
            "doc:proj:b:Program.cs"
        );
    }

    #[test]
    fn projects_nested_in_solution_folders_are_real_projects() {
        let mut value = snapshot(vec![]);
        value["solutionFolders"] = serde_json::json!([{
            "id": "folder:src",
            "kind": "solutionFolder",
            "name": "src",
            "logicalPath": "/src/",
            "children": [project("proj:a", "A", vec![])]
        }]);
        let snapshot = parse(value);

        assert_eq!(snapshot.all_projects().count(), 1);
        assert_eq!(
            snapshot
                .project(&NodeId::new("proj:a"))
                .map(|node| node.name.as_str()),
            Some("A")
        );
        assert!(
            snapshot
                .project_fingerprint(&NodeId::new("proj:a"))
                .is_none()
        );
    }

    #[test]
    fn unknown_kinds_and_capabilities_do_not_fail_parsing() {
        let snapshot = parse(snapshot(vec![serde_json::json!({
            "id": "proj:a",
            "kind": "futureKind",
            "name": "A",
            "capabilities": ["futureCapability"]
        })]));

        let project = &snapshot.projects[0];
        assert_eq!(project.kind, NodeKind::Unknown);
        assert!(project.can(Capability::Other("futureCapability".into())));
        assert!(!project.can(Capability::Open));
    }

    #[test]
    fn rejects_incompatible_protocol_version() {
        let mut value = snapshot(vec![]);
        value["protocolVersion"] = serde_json::json!(PROTOCOL_VERSION + 1);
        let error = SolutionSnapshot::parse(&serde_json::to_vec(&value).unwrap()).unwrap_err();
        assert!(error.to_string().contains("protocol version"));
    }

    #[test]
    fn unchanged_projects_are_not_reported_as_changed() {
        let first = parse(snapshot(vec![
            project("proj:a", "A", vec![]),
            project("proj:b", "B", vec![]),
        ]));
        let mut second_value = snapshot(vec![
            project("proj:a", "A", vec![]),
            project("proj:b", "B", vec![]),
        ]);
        second_value["projects"][0]["fingerprint"] = serde_json::json!("hash-a");
        second_value["projects"][1]["fingerprint"] = serde_json::json!("hash-b");
        let second = parse(second_value);

        // The first snapshot has no fingerprints, so both projects count as
        // newly fingerprinted; only the ones that really differ are reported on
        // subsequent reloads.
        let mut third_value = snapshot(vec![
            project("proj:a", "A", vec![]),
            project("proj:b", "B", vec![]),
        ]);
        third_value["projects"][0]["fingerprint"] = serde_json::json!("hash-a");
        third_value["projects"][1]["fingerprint"] = serde_json::json!("hash-b-changed");
        let third = parse(third_value);

        assert_eq!(
            third.changed_project_ids(&second),
            vec![NodeId::new("proj:b")]
        );
        assert!(second.changed_project_ids(&second).is_empty());
        assert_eq!(first.changed_project_ids(&second).len(), 2);
    }

    #[test]
    fn ancestors_are_returned_outermost_first() {
        let snapshot = parse(snapshot(vec![project(
            "proj:a",
            "A",
            vec![document(
                "proj:a",
                "src/Program.cs",
                "/repo/A/src/Program.cs",
            )],
        )]));
        let id = NodeId::new("doc:proj:a:src/Program.cs");
        assert_eq!(
            snapshot.ancestors_of(&id),
            Some(vec![NodeId::new("proj:a")])
        );
        assert_eq!(
            snapshot.ancestors_of(&NodeId::new("proj:a")),
            Some(Vec::new())
        );
        assert_eq!(snapshot.ancestors_of(&NodeId::new("missing")), None);
    }

    #[test]
    fn duplicate_ids_are_rejected() {
        let snapshot = SolutionSnapshot::parse(
            &serde_json::to_vec(&snapshot(vec![
                project("proj:a", "A", vec![]),
                project("proj:a", "A copy", vec![]),
            ]))
            .unwrap(),
        )
        .unwrap();
        assert!(snapshot.validate().is_err());
    }

    #[test]
    fn generations_are_ordered_and_saturate() {
        assert!(Generation::new(2) > Generation::new(1));
        assert_eq!(Generation::new(1).next(), Generation::new(2));
        assert_eq!(Generation::new(u64::MAX).next(), Generation::new(u64::MAX));
    }
}
