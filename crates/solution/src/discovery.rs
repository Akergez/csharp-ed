//! Discovery of `.sln` and `.slnx` files in a worktree.
//!
//! The scan is deliberately shallow and skips build output: walking
//! `bin`/`obj`/`node_modules` on a large repository costs more than the feature
//! is worth, and generated solutions there are not what a user wants to open.

use std::path::{Path, PathBuf};

use crate::model::SolutionFormat;

const MAX_DEPTH: usize = 6;
const SKIPPED_DIRECTORIES: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    "bin",
    "obj",
    "node_modules",
    ".vs",
    ".idea",
    "packages",
    "target",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SolutionCandidate {
    pub path: PathBuf,
    pub name: String,
    pub format: SolutionFormat,
}

impl SolutionCandidate {
    pub fn is_slnx(&self) -> bool {
        matches!(self.format, SolutionFormat::Slnx)
    }
}

/// Returns every supported solution file below `root`, ordered by path.
pub fn discover_solutions(root: &Path) -> Vec<SolutionCandidate> {
    let mut candidates = Vec::new();
    collect(root, 0, &mut candidates);
    candidates.sort_by(|left, right| left.path.cmp(&right.path));
    candidates.dedup_by(|left, right| left.path == right.path);
    candidates
}

fn collect(directory: &Path, depth: usize, candidates: &mut Vec<SolutionCandidate>) {
    if depth > MAX_DEPTH {
        return;
    }

    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(_) => return,
    };

    for entry in entries.flatten() {
        let path = entry.path();
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(_) => continue,
        };

        if file_type.is_dir() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') && name != "." {
                continue;
            }
            if SKIPPED_DIRECTORIES.contains(&name.as_ref()) {
                continue;
            }
            collect(&path, depth + 1, candidates);
            continue;
        }

        if !file_type.is_file() {
            continue;
        }

        let extension = path
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let format = match extension.as_str() {
            "sln" => SolutionFormat::Sln,
            "slnx" => SolutionFormat::Slnx,
            _ => continue,
        };

        let name = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or_default()
            .to_string();
        candidates.push(SolutionCandidate { path, name, format });
    }
}

/// Chooses the active solution from a set of candidates when the choice is
/// unambiguous. Several solutions require an explicit selection.
pub fn auto_select(candidates: &[SolutionCandidate]) -> Option<&SolutionCandidate> {
    match candidates {
        [only] => Some(only),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch_dir(name: &str) -> PathBuf {
        let directory = std::env::temp_dir().join(format!(
            "zed-solution-discovery-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    #[test]
    fn finds_sln_and_slnx_and_skips_build_output() {
        let root = scratch_dir("formats");
        std::fs::write(root.join("App.sln"), "").unwrap();
        std::fs::write(root.join("Other.SLNX"), "").unwrap();
        std::fs::write(root.join("notes.txt"), "").unwrap();
        std::fs::create_dir_all(root.join("bin/Debug")).unwrap();
        std::fs::write(root.join("bin/Debug/Generated.sln"), "").unwrap();
        std::fs::create_dir_all(root.join("src/App")).unwrap();
        std::fs::write(root.join("src/App/App.csproj"), "").unwrap();

        let candidates = discover_solutions(&root);
        let names = candidates
            .iter()
            .map(|candidate| candidate.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(names, vec!["App", "Other"]);
        assert!(candidates[1].is_slnx());

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn auto_selects_only_a_single_candidate() {
        let only = SolutionCandidate {
            path: PathBuf::from("/repo/App.sln"),
            name: "App".to_string(),
            format: SolutionFormat::Sln,
        };
        assert_eq!(auto_select(std::slice::from_ref(&only)), Some(&only));
        assert_eq!(
            auto_select(&[
                only,
                SolutionCandidate {
                    path: PathBuf::from("/repo/Other.slnx"),
                    name: "Other".to_string(),
                    format: SolutionFormat::Slnx,
                },
            ]),
            None
        );
        assert_eq!(auto_select(&[]), None);
    }
}
