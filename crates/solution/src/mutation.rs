//! Single-writer file mutations with atomic replacement, backups and rollback.
//!
//! The solution UI never writes project or solution files directly. It builds a
//! list of steps, this module backs up every affected path, applies the steps in
//! order and reports each one. A failed step is never reported as success: the
//! report always says that the model has to be reloaded from disk.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::operations::is_within;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathKind {
    File,
    Directory,
}

pub trait MutationFs: Send + Sync + 'static {
    fn kind(&self, path: &Path) -> io::Result<Option<PathKind>>;
    fn read(&self, path: &Path) -> io::Result<Vec<u8>>;

    /// Writes a temporary file in the target directory and renames it over the
    /// destination, so a crash cannot leave a half-written project file.
    fn atomic_write(&self, path: &Path, contents: &[u8]) -> io::Result<()>;

    fn create_dir_all(&self, path: &Path) -> io::Result<()>;
    fn remove(&self, path: &Path) -> io::Result<()>;
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()>;

    /// Copies a file or a directory tree for backup and restore.
    fn copy(&self, from: &Path, to: &Path) -> io::Result<()>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MutationStep {
    WriteFile { path: PathBuf, contents: Vec<u8> },
    CreateDirectory { path: PathBuf },
    Remove { path: PathBuf },
    Rename { from: PathBuf, to: PathBuf },
}

impl MutationStep {
    fn touched_paths(&self) -> Vec<&Path> {
        match self {
            Self::WriteFile { path, .. } => vec![path.as_path()],
            Self::CreateDirectory { path } => vec![path.as_path()],
            Self::Remove { path } => vec![path.as_path()],
            Self::Rename { from, to } => vec![from.as_path(), to.as_path()],
        }
    }

    fn describe(&self) -> String {
        match self {
            Self::WriteFile { path, .. } => format!("write {}", path.display()),
            Self::CreateDirectory { path } => format!("create directory {}", path.display()),
            Self::Remove { path } => format!("remove {}", path.display()),
            Self::Rename { from, to } => {
                format!("rename {} to {}", from.display(), to.display())
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepOutcome {
    Applied,
    Failed { message: String },
    RolledBack { message: String },
    RollbackFailed { message: String },
    NotApplied,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MutationReport {
    pub steps: Vec<StepOutcome>,
    pub backup_directory: Option<PathBuf>,
    /// Always true: the caller must reload the model from the files on disk
    /// instead of assuming the previous snapshot is still accurate.
    pub reload_required: bool,
}

impl MutationReport {
    pub fn succeeded(&self) -> bool {
        self.steps
            .iter()
            .all(|outcome| outcome == &StepOutcome::Applied)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MutationError {
    PathEscapesSolution(PathBuf),
    NoSteps,
}

impl std::fmt::Display for MutationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PathEscapesSolution(path) => {
                write!(f, "path {} is outside the solution", path.display())
            }
            Self::NoSteps => f.write_str("the operation has no steps"),
        }
    }
}

impl std::error::Error for MutationError {}

/// What a path looked like before the mutation, used to restore it.
#[derive(Debug, Clone)]
enum Backup {
    Missing,
    File(PathBuf),
    Directory(PathBuf),
}

pub struct MutationQueue {
    fs: Arc<dyn MutationFs>,
    backups_root: PathBuf,
    writer: Mutex<()>,
    counter: AtomicU64,
}

impl MutationQueue {
    pub fn new(fs: Arc<dyn MutationFs>, backups_root: PathBuf) -> Self {
        Self {
            fs,
            backups_root,
            writer: Mutex::new(()),
            counter: AtomicU64::new(0),
        }
    }

    pub fn local(backups_root: PathBuf) -> Self {
        Self::new(Arc::new(LocalFs), backups_root)
    }

    /// Applies `steps` one at a time. Only one writer runs at a time per queue,
    /// and a failed step triggers a reverse rollback of the applied prefix.
    pub fn apply(
        &self,
        root: &Path,
        steps: &[MutationStep],
    ) -> Result<MutationReport, MutationError> {
        if steps.is_empty() {
            return Err(MutationError::NoSteps);
        }

        for step in steps {
            for path in step.touched_paths() {
                if !is_within(root, path) {
                    return Err(MutationError::PathEscapesSolution(path.to_path_buf()));
                }
            }
        }

        let _writer = self
            .writer
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let backup_directory = self.backup_directory();
        let backups = self.backup(steps, &backup_directory);

        let mut outcomes = vec![StepOutcome::NotApplied; steps.len()];
        let mut applied = Vec::new();

        for (index, step) in steps.iter().enumerate() {
            match self.apply_step(step) {
                Ok(()) => {
                    outcomes[index] = StepOutcome::Applied;
                    applied.push(index);
                }
                Err(error) => {
                    outcomes[index] = StepOutcome::Failed {
                        message: format!("{}: {error}", step.describe()),
                    };
                    self.rollback(&applied, steps, &backups, &mut outcomes);
                    return Ok(MutationReport {
                        steps: outcomes,
                        backup_directory: Some(backup_directory),
                        reload_required: true,
                    });
                }
            }
        }

        Ok(MutationReport {
            steps: outcomes,
            backup_directory: Some(backup_directory),
            reload_required: true,
        })
    }

    fn apply_step(&self, step: &MutationStep) -> io::Result<()> {
        match step {
            MutationStep::WriteFile { path, contents } => self.fs.atomic_write(path, contents),
            MutationStep::CreateDirectory { path } => self.fs.create_dir_all(path),
            MutationStep::Remove { path } => self.fs.remove(path),
            MutationStep::Rename { from, to } => self.fs.rename(from, to),
        }
    }

    fn backup(
        &self,
        steps: &[MutationStep],
        backup_directory: &Path,
    ) -> Vec<Vec<(PathBuf, Backup)>> {
        let mut backups = Vec::with_capacity(steps.len());
        let mut counter = 0u64;

        for step in steps {
            let mut step_backups = Vec::new();
            for path in step.touched_paths() {
                let backup = match self.fs.kind(path) {
                    Ok(Some(kind)) => {
                        counter += 1;
                        let target = backup_directory.join(counter.to_string());
                        match self.fs.copy(path, &target) {
                            Ok(()) => match kind {
                                PathKind::File => Backup::File(target),
                                PathKind::Directory => Backup::Directory(target),
                            },
                            Err(error) => {
                                log::warn!(
                                    "failed to back up {} before mutation: {error}",
                                    path.display()
                                );
                                Backup::Missing
                            }
                        }
                    }
                    Ok(None) => Backup::Missing,
                    Err(error) => {
                        log::warn!(
                            "failed to inspect {} before mutation: {error}",
                            path.display()
                        );
                        Backup::Missing
                    }
                };
                step_backups.push((path.to_path_buf(), backup));
            }
            backups.push(step_backups);
        }

        backups
    }

    fn rollback(
        &self,
        applied: &[usize],
        steps: &[MutationStep],
        backups: &[Vec<(PathBuf, Backup)>],
        outcomes: &mut [StepOutcome],
    ) {
        for index in applied.iter().rev() {
            let step = &steps[*index];
            let restore_result = self.restore_step(step, &backups[*index]);

            outcomes[*index] = match restore_result {
                Ok(()) => StepOutcome::RolledBack {
                    message: format!("{} was rolled back", step.describe()),
                },
                Err(error) => StepOutcome::RollbackFailed {
                    message: format!("{}: {error}", step.describe()),
                },
            };
        }
    }

    fn restore_step(&self, step: &MutationStep, backups: &[(PathBuf, Backup)]) -> io::Result<()> {
        match step {
            MutationStep::Rename { from, to } => self.fs.rename(to, from),
            MutationStep::WriteFile { .. } | MutationStep::CreateDirectory { .. } => {
                for (path, backup) in backups {
                    match backup {
                        Backup::Missing => {
                            if self.fs.kind(path)?.is_some() {
                                self.fs.remove(path)?;
                            }
                        }
                        Backup::File(source) => {
                            self.fs.atomic_write(path, &self.fs.read(source)?)?;
                        }
                        Backup::Directory(source) => {
                            self.fs.copy(source, path)?;
                        }
                    }
                }
                Ok(())
            }
            MutationStep::Remove { path } => {
                let Some((_, backup)) = backups.iter().find(|(candidate, _)| candidate == path)
                else {
                    return Ok(());
                };
                match backup {
                    Backup::Missing => Ok(()),
                    Backup::File(source) => self.fs.atomic_write(path, &self.fs.read(source)?),
                    Backup::Directory(source) => self.fs.copy(source, path),
                }
            }
        }
    }

    fn backup_directory(&self) -> PathBuf {
        let unique = format!(
            "{}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or_default(),
            self.counter.fetch_add(1, Ordering::Relaxed)
        );
        let directory = self.backups_root.join(unique);
        if let Err(error) = self.fs.create_dir_all(&directory) {
            log::warn!(
                "failed to create backup directory {}: {error}",
                directory.display()
            );
        }
        directory
    }
}

/// File system backed by the real disk, used outside tests.
pub struct LocalFs;

impl MutationFs for LocalFs {
    fn kind(&self, path: &Path) -> io::Result<Option<PathKind>> {
        match std::fs::symlink_metadata(path) {
            Ok(metadata) if metadata.is_dir() => Ok(Some(PathKind::Directory)),
            Ok(_) => Ok(Some(PathKind::File)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        std::fs::read(path)
    }

    fn atomic_write(&self, path: &Path, contents: &[u8]) -> io::Result<()> {
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(parent)?;
        let temporary = parent.join(format!(
            ".{}.zed-tmp-{}",
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| "file".to_string()),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or_default()
        ));
        std::fs::write(&temporary, contents)?;
        match std::fs::rename(&temporary, path) {
            Ok(()) => Ok(()),
            Err(error) => {
                if let Err(cleanup_error) = std::fs::remove_file(&temporary) {
                    log::debug!(
                        "failed to remove temporary file {}: {cleanup_error}",
                        temporary.display()
                    );
                }
                Err(error)
            }
        }
    }

    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        std::fs::create_dir_all(path)
    }

    fn remove(&self, path: &Path) -> io::Result<()> {
        match std::fs::symlink_metadata(path) {
            Ok(metadata) if metadata.is_dir() => std::fs::remove_dir(path),
            Ok(_) => std::fs::remove_file(path),
            Err(error) => Err(error),
        }
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::rename(from, to)
    }

    fn copy(&self, from: &Path, to: &Path) -> io::Result<()> {
        copy_path(from, to)
    }
}

fn copy_path(from: &Path, to: &Path) -> io::Result<()> {
    let metadata = std::fs::symlink_metadata(from)?;
    if metadata.is_dir() {
        std::fs::create_dir_all(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            copy_path(&entry.path(), &to.join(entry.file_name()))?;
        }
        Ok(())
    } else {
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(from, to).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    #[derive(Default)]
    struct MemoryFs {
        files: Mutex<BTreeMap<PathBuf, Vec<u8>>>,
        directories: Mutex<BTreeMap<PathBuf, ()>>,
        fail_writes: Mutex<Vec<PathBuf>>,
        fail_renames: Mutex<Vec<PathBuf>>,
    }

    impl MemoryFs {
        fn with_file(self, path: &str, contents: &str) -> Self {
            self.files
                .lock()
                .unwrap()
                .insert(PathBuf::from(path), contents.as_bytes().to_vec());
            self
        }

        fn contents(&self, path: &str) -> Option<String> {
            self.files
                .lock()
                .unwrap()
                .get(Path::new(path))
                .map(|contents| String::from_utf8(contents.clone()).unwrap())
        }

        fn fail_next_write(&self, path: &str) {
            self.fail_writes.lock().unwrap().push(PathBuf::from(path));
        }

        fn fail_next_rename(&self, from: &str) {
            self.fail_renames.lock().unwrap().push(PathBuf::from(from));
        }
    }

    impl MutationFs for MemoryFs {
        fn kind(&self, path: &Path) -> io::Result<Option<PathKind>> {
            if self.files.lock().unwrap().contains_key(path) {
                return Ok(Some(PathKind::File));
            }
            if self.directories.lock().unwrap().contains_key(path) {
                return Ok(Some(PathKind::Directory));
            }
            Ok(None)
        }

        fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
            self.files
                .lock()
                .unwrap()
                .get(path)
                .cloned()
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "missing file"))
        }

        fn atomic_write(&self, path: &Path, contents: &[u8]) -> io::Result<()> {
            let should_fail = {
                let mut failures = self.fail_writes.lock().unwrap();
                match failures.iter().position(|candidate| candidate == path) {
                    Some(index) => {
                        failures.remove(index);
                        true
                    }
                    None => false,
                }
            };
            if should_fail {
                return Err(io::Error::other("injected write failure"));
            }
            self.files
                .lock()
                .unwrap()
                .insert(path.to_path_buf(), contents.to_vec());
            Ok(())
        }

        fn create_dir_all(&self, path: &Path) -> io::Result<()> {
            self.directories
                .lock()
                .unwrap()
                .insert(path.to_path_buf(), ());
            Ok(())
        }

        fn remove(&self, path: &Path) -> io::Result<()> {
            let mut files = self.files.lock().unwrap();
            if files.remove(path).is_some() {
                return Ok(());
            }
            self.directories.lock().unwrap().remove(path);
            Ok(())
        }

        fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
            let should_fail = {
                let mut failures = self.fail_renames.lock().unwrap();
                match failures.iter().position(|candidate| candidate == from) {
                    Some(index) => {
                        failures.remove(index);
                        true
                    }
                    None => false,
                }
            };
            if should_fail {
                return Err(io::Error::other("injected rename failure"));
            }

            let mut files = self.files.lock().unwrap();
            let contents = files
                .remove(from)
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "missing file"))?;
            files.insert(to.to_path_buf(), contents);
            Ok(())
        }

        fn copy(&self, from: &Path, to: &Path) -> io::Result<()> {
            let contents = self.files.lock().unwrap().get(from).cloned();
            if let Some(contents) = contents {
                self.files
                    .lock()
                    .unwrap()
                    .insert(to.to_path_buf(), contents);
                return Ok(());
            }
            self.directories
                .lock()
                .unwrap()
                .insert(to.to_path_buf(), ());
            Ok(())
        }
    }

    fn queue(fs: Arc<MemoryFs>) -> MutationQueue {
        MutationQueue::new(fs, PathBuf::from("/backups"))
    }

    #[test]
    fn applies_steps_and_reports_backup_directory() {
        let fs = Arc::new(MemoryFs::default().with_file("/repo/App/App.csproj", "old"));
        let report = queue(fs.clone())
            .apply(
                Path::new("/repo"),
                &[
                    MutationStep::WriteFile {
                        path: PathBuf::from("/repo/App/App.csproj"),
                        contents: b"new".to_vec(),
                    },
                    MutationStep::WriteFile {
                        path: PathBuf::from("/repo/App/Main.cs"),
                        contents: b"class Main {}".to_vec(),
                    },
                ],
            )
            .unwrap();

        assert!(report.succeeded());
        assert!(report.reload_required);
        assert!(report.backup_directory.is_some());
        assert_eq!(fs.contents("/repo/App/App.csproj").as_deref(), Some("new"));
        assert_eq!(
            fs.contents("/repo/App/Main.cs").as_deref(),
            Some("class Main {}")
        );
    }

    #[test]
    fn failed_step_rolls_back_the_applied_prefix() {
        let fs = Arc::new(MemoryFs::default().with_file("/repo/App/App.csproj", "old"));
        fs.fail_next_write("/repo/App/App.csproj");

        let report = queue(fs.clone())
            .apply(
                Path::new("/repo"),
                &[
                    MutationStep::WriteFile {
                        path: PathBuf::from("/repo/App/App.csproj"),
                        contents: b"new".to_vec(),
                    },
                    MutationStep::WriteFile {
                        path: PathBuf::from("/repo/App/Main.cs"),
                        contents: b"class Main {}".to_vec(),
                    },
                ],
            )
            .unwrap();

        assert!(!report.succeeded());
        assert!(report.reload_required);
        assert_eq!(
            report.steps,
            vec![
                StepOutcome::Failed {
                    message: "write /repo/App/App.csproj: injected write failure".to_string()
                },
                StepOutcome::NotApplied,
            ]
        );
        assert_eq!(fs.contents("/repo/App/App.csproj").as_deref(), Some("old"));
        assert_eq!(fs.contents("/repo/App/Main.cs"), None);
    }

    #[test]
    fn rollback_restores_modified_files_and_removes_new_ones() {
        let fs = Arc::new(MemoryFs::default().with_file("/repo/App/App.csproj", "old"));
        let queue = queue(fs.clone());

        // First step succeeds, second fails, so the first must be restored.
        fs.fail_next_write("/repo/App/Main.cs");
        let report = queue
            .apply(
                Path::new("/repo"),
                &[
                    MutationStep::WriteFile {
                        path: PathBuf::from("/repo/App/App.csproj"),
                        contents: b"changed".to_vec(),
                    },
                    MutationStep::WriteFile {
                        path: PathBuf::from("/repo/App/Main.cs"),
                        contents: b"class Main {}".to_vec(),
                    },
                ],
            )
            .unwrap();

        assert_eq!(
            report.steps,
            vec![
                StepOutcome::RolledBack {
                    message: "write /repo/App/App.csproj was rolled back".to_string()
                },
                StepOutcome::Failed {
                    message: "write /repo/App/Main.cs: injected write failure".to_string()
                },
            ]
        );
        assert_eq!(fs.contents("/repo/App/App.csproj").as_deref(), Some("old"));
    }

    #[test]
    fn failed_rename_rolls_back_and_reports_the_step() {
        let fs = Arc::new(MemoryFs::default().with_file("/repo/App/App.csproj", "old"));
        let queue = queue(fs.clone());
        fs.fail_next_rename("/repo/App/App.csproj");

        let report = queue
            .apply(
                Path::new("/repo"),
                &[
                    MutationStep::Rename {
                        from: PathBuf::from("/repo/App/App.csproj"),
                        to: PathBuf::from("/repo/App/App2.csproj"),
                    },
                    MutationStep::WriteFile {
                        path: PathBuf::from("/repo/App/Main.cs"),
                        contents: b"class Main {}".to_vec(),
                    },
                ],
            )
            .unwrap();

        assert_eq!(
            report.steps[0],
            StepOutcome::Failed {
                message:
                    "rename /repo/App/App.csproj to /repo/App/App2.csproj: injected rename failure"
                        .to_string()
            }
        );
        assert_eq!(report.steps[1], StepOutcome::NotApplied);
        assert_eq!(fs.contents("/repo/App/App.csproj").as_deref(), Some("old"));
        assert_eq!(fs.contents("/repo/App/App2.csproj"), None);
    }

    #[test]
    fn refuses_paths_outside_the_solution_before_writing() {
        let fs = Arc::new(MemoryFs::default());
        let error = queue(fs)
            .apply(
                Path::new("/repo"),
                &[MutationStep::WriteFile {
                    path: PathBuf::from("/etc/passwd"),
                    contents: b"x".to_vec(),
                }],
            )
            .unwrap_err();

        assert_eq!(
            error,
            MutationError::PathEscapesSolution(PathBuf::from("/etc/passwd"))
        );
    }

    #[test]
    fn empty_operations_are_rejected() {
        let fs = Arc::new(MemoryFs::default());
        assert_eq!(
            queue(fs).apply(Path::new("/repo"), &[]).unwrap_err(),
            MutationError::NoSteps
        );
    }
}
