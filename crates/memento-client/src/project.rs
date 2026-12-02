use std::ffi::OsStr;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

const GIT_PROGRAM: &str = "git";
const GIT_COMMON_DIR_ARGUMENTS: [&str; 3] =
    ["rev-parse", "--path-format=absolute", "--git-common-dir"];

#[derive(Debug)]
pub enum ProjectKeyError {
    Canonicalize { path: PathBuf, source: io::Error },
    CanonicalizeProjectRoot { path: PathBuf, source: io::Error },
    CommonDirWithoutParent { common: PathBuf },
    NonUtf8GitOutput,
    NonUtf8Project,
}

impl fmt::Display for ProjectKeyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Canonicalize { path, source } => {
                write!(
                    formatter,
                    "cannot canonicalize {}: {source}",
                    path.display()
                )
            }
            Self::CanonicalizeProjectRoot { path, source } => {
                write!(
                    formatter,
                    "cannot canonicalize git project {}: {source}",
                    path.display()
                )
            }
            Self::CommonDirWithoutParent { common } => {
                write!(
                    formatter,
                    "git common directory has no parent: {}",
                    common.display()
                )
            }
            Self::NonUtf8GitOutput => formatter.write_str("git returned invalid UTF-8"),
            Self::NonUtf8Project => formatter.write_str("project path is not UTF-8"),
        }
    }
}

impl std::error::Error for ProjectKeyError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Canonicalize { source, .. } | Self::CanonicalizeProjectRoot { source, .. } => {
                Some(source)
            }
            Self::CommonDirWithoutParent { .. } | Self::NonUtf8GitOutput | Self::NonUtf8Project => {
                None
            }
        }
    }
}

pub fn project_key(directory: &Path) -> Result<String, ProjectKeyError> {
    project_key_with_git(directory, OsStr::new(GIT_PROGRAM))
}

fn project_key_with_git(directory: &Path, git: &OsStr) -> Result<String, ProjectKeyError> {
    let canonical = directory
        .canonicalize()
        .map_err(|source| ProjectKeyError::Canonicalize {
            path: directory.to_path_buf(),
            source,
        })?;
    let project = match git_common_dir_output(git, &canonical) {
        Some(stdout) => project_root_from_common_dir(&stdout)?,
        None => canonical,
    };
    project
        .into_os_string()
        .into_string()
        .map_err(|_| ProjectKeyError::NonUtf8Project)
}

fn git_common_dir_output(git: &OsStr, directory: &Path) -> Option<Vec<u8>> {
    let output = Command::new(git)
        .args(GIT_COMMON_DIR_ARGUMENTS)
        .current_dir(directory)
        .output()
        .ok()?;
    output.status.success().then_some(output.stdout)
}

fn project_root_from_common_dir(stdout: &[u8]) -> Result<PathBuf, ProjectKeyError> {
    let common = std::str::from_utf8(stdout)
        .map_err(|_| ProjectKeyError::NonUtf8GitOutput)?
        .trim_end_matches(['\r', '\n']);
    let parent =
        Path::new(common)
            .parent()
            .ok_or_else(|| ProjectKeyError::CommonDirWithoutParent {
                common: PathBuf::from(common),
            })?;
    parent
        .canonicalize()
        .map_err(|source| ProjectKeyError::CanonicalizeProjectRoot {
            path: parent.to_path_buf(),
            source,
        })
}

#[cfg(test)]
mod tests {
    use super::{ProjectKeyError, project_key, project_key_with_git, project_root_from_common_dir};
    use std::ffi::OsStr;
    use std::fs;
    use std::path::Path;
    use std::process::Command;

    const MISSING_GIT_PROGRAM: &str = "memento-missing-git-program-for-tests";

    fn run_git(directory: &Path, arguments: &[&str]) {
        let status = Command::new("git")
            .args(arguments)
            .current_dir(directory)
            .status()
            .unwrap();
        assert!(status.success(), "git {arguments:?} failed");
    }

    fn init_repository_with_linked_worktree(
        root: &Path,
    ) -> (std::path::PathBuf, std::path::PathBuf) {
        let repo = root.join("repo");
        let linked = root.join("linked");
        fs::create_dir(&repo).unwrap();
        run_git(&repo, &["init", "-q"]);
        run_git(
            &repo,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.test",
                "commit",
                "--allow-empty",
                "-qm",
                "init",
            ],
        );
        run_git(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "linked",
                linked.to_str().unwrap(),
            ],
        );
        (repo, linked)
    }

    #[test]
    fn main_and_linked_worktrees_share_the_repository_key() {
        let temp = tempfile::tempdir().unwrap();
        let (repo, linked) = init_repository_with_linked_worktree(temp.path());
        let expected = repo.canonicalize().unwrap().to_str().unwrap().to_owned();
        assert_eq!(project_key(&repo).unwrap(), expected);
        assert_eq!(project_key(&linked).unwrap(), expected);
    }

    #[test]
    fn non_git_directory_keys_to_its_canonical_path() {
        let temp = tempfile::tempdir().unwrap();
        let expected = temp.path().canonicalize().unwrap();
        assert_eq!(
            project_key(temp.path()).unwrap(),
            expected.to_str().unwrap()
        );
    }

    #[test]
    fn missing_git_program_falls_back_to_canonical_directory() {
        let temp = tempfile::tempdir().unwrap();
        let expected = temp.path().canonicalize().unwrap();
        assert_eq!(
            project_key_with_git(temp.path(), OsStr::new(MISSING_GIT_PROGRAM)).unwrap(),
            expected.to_str().unwrap()
        );
    }

    #[test]
    fn missing_directory_is_a_canonicalize_error() {
        let temp = tempfile::tempdir().unwrap();
        let missing = temp.path().join("missing");
        assert!(matches!(
            project_key(&missing),
            Err(ProjectKeyError::Canonicalize { .. })
        ));
    }

    #[test]
    fn trailing_carriage_return_and_newline_are_trimmed() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        fs::create_dir(&repo).unwrap();
        let common = format!("{}\r\n", repo.join(".git").display());
        assert_eq!(
            project_root_from_common_dir(common.as_bytes()).unwrap(),
            repo.canonicalize().unwrap()
        );
    }

    #[test]
    fn non_utf8_git_output_is_rejected() {
        assert!(matches!(
            project_root_from_common_dir(&[0xff, 0xfe]),
            Err(ProjectKeyError::NonUtf8GitOutput)
        ));
    }

    #[test]
    fn root_common_dir_without_parent_is_rejected() {
        assert!(matches!(
            project_root_from_common_dir(b"/\n"),
            Err(ProjectKeyError::CommonDirWithoutParent { .. })
        ));
    }
}
