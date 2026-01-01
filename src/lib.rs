//! Git hooks support for git2 via filesystem hook scripts.
//!
//! This crate provides utilities to execute git hooks from `.git/hooks/`
//! at the appropriate callback points in git2 operations.
//!
//! # Example
//!
//! ```no_run
//! use git2::Repository;
//! use git2_process_hooks::PrePushHook;
//!
//! let repo = Repository::open(".")?;
//!
//! // Create a pre-push hook runner for a specific remote
//! if let Some(hook) = PrePushHook::new(&repo, "origin") {
//!     // Use with push callbacks
//!     let mut callbacks = git2::RemoteCallbacks::new();
//!     callbacks.push_negotiation(move |updates| hook.run("origin", updates));
//! }
//! # Ok::<(), git2::Error>(())
//! ```

use git2::{Error, PushUpdate, Repository};
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

/// Hooks that are supported by this library.
const SUPPORTED_HOOKS: &[&str] = &["pre-push"];

/// Client-side hooks that exist in git but are NOT yet supported.
/// If any of these are found and executable, we fail loudly.
const UNSUPPORTED_CLIENT_HOOKS: &[&str] = &[
    "pre-commit",
    "prepare-commit-msg",
    "commit-msg",
    "post-commit",
    "pre-rebase",
    "post-checkout",
    "post-merge",
    "pre-auto-gc",
    "post-rewrite",
    "pre-applypatch",
    "applypatch-msg",
    "post-applypatch",
];

/// Information about an unsupported hook found in the repository.
#[derive(Debug, Clone)]
pub struct UnsupportedHook {
    pub name: String,
    pub path: PathBuf,
}

/// Check for unsupported hooks in the repository.
///
/// Returns a list of unsupported hooks that are present and executable.
/// If this returns a non-empty list, you should warn or fail before
/// proceeding with git2 operations that would normally trigger these hooks.
///
/// # Example
///
/// ```no_run
/// use git2::Repository;
/// use git2_process_hooks::check_unsupported_hooks;
///
/// let repo = Repository::open(".")?;
/// let unsupported = check_unsupported_hooks(&repo);
///
/// if !unsupported.is_empty() {
///     eprintln!("WARNING: Found unsupported hooks that won't be executed by git2:");
///     for hook in &unsupported {
///         eprintln!("  - {} ({})", hook.name, hook.path.display());
///     }
/// }
/// # Ok::<(), git2::Error>(())
/// ```
pub fn check_unsupported_hooks(repo: &Repository) -> Vec<UnsupportedHook> {
    let hooks_dir = repo.path().join("hooks");
    let mut unsupported = Vec::new();

    if !hooks_dir.exists() {
        return unsupported;
    }

    for hook_name in UNSUPPORTED_CLIENT_HOOKS {
        let hook_path = hooks_dir.join(hook_name);
        if is_executable_hook(&hook_path) {
            unsupported.push(UnsupportedHook {
                name: hook_name.to_string(),
                path: hook_path,
            });
        }
    }

    unsupported
}

/// Check for unsupported hooks and return an error if any are found.
///
/// This is a stricter version of `check_unsupported_hooks` that fails
/// immediately if any unsupported hooks are detected.
///
/// # Example
///
/// ```no_run
/// use git2::Repository;
/// use git2_process_hooks::require_no_unsupported_hooks;
///
/// let repo = Repository::open(".")?;
/// require_no_unsupported_hooks(&repo)?;
/// // Safe to proceed - no unsupported hooks found
/// # Ok::<(), git2::Error>(())
/// ```
pub fn require_no_unsupported_hooks(repo: &Repository) -> Result<(), Error> {
    let unsupported = check_unsupported_hooks(repo);

    if unsupported.is_empty() {
        return Ok(());
    }

    let hook_list: Vec<_> = unsupported.iter().map(|h| h.name.as_str()).collect();
    Err(Error::from_str(&format!(
        "Found {} unsupported git hook(s) that won't be executed by git2: {}. \
         Either remove these hooks, make them non-executable, or use native git instead. \
         Supported hooks: {}",
        unsupported.len(),
        hook_list.join(", "),
        SUPPORTED_HOOKS.join(", ")
    )))
}

/// Check if a path is an executable hook file.
fn is_executable_hook(path: &PathBuf) -> bool {
    if !path.exists() || !path.is_file() {
        return false;
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = std::fs::metadata(path) {
            return meta.permissions().mode() & 0o111 != 0;
        }
    }

    #[cfg(not(unix))]
    {
        // On non-Unix, assume any hook file is executable
        return true;
    }

    false
}

/// Pre-push hook executor.
///
/// Runs the `.git/hooks/pre-push` script with the same protocol as native git:
/// - Receives remote name and URL as arguments
/// - Receives list of refs to push via stdin
pub struct PrePushHook {
    hook_path: PathBuf,
    repo_workdir: PathBuf,
    remote_url: String,
}

impl PrePushHook {
    /// Create a new pre-push hook for the given repository and remote.
    ///
    /// Returns `None` if the hook doesn't exist or isn't executable.
    pub fn new(repo: &Repository, remote_name: &str) -> Option<Self> {
        let hook_path = repo.path().join("hooks").join("pre-push");

        // Check if hook exists and is executable
        if !hook_path.exists() {
            return None;
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Ok(meta) = std::fs::metadata(&hook_path) {
                if meta.permissions().mode() & 0o111 == 0 {
                    return None; // Not executable
                }
            }
        }

        let workdir = repo.workdir()?.to_path_buf();

        let remote_url = repo.find_remote(remote_name).ok()?.url()?.to_string();

        Some(Self {
            hook_path,
            repo_workdir: workdir,
            remote_url,
        })
    }

    /// Run the pre-push hook with the given updates.
    ///
    /// This follows the git pre-push protocol:
    /// - Arguments: `<remote-name> <remote-url>`
    /// - Stdin: `<local-ref> <local-sha> <remote-ref> <remote-sha>\n` per ref
    ///
    /// Returns `Ok(())` if hook succeeds or doesn't exist.
    /// Returns `Err` if hook fails (non-zero exit).
    pub fn run(&self, remote_name: &str, updates: &[PushUpdate<'_>]) -> Result<(), Error> {
        // Build stdin content per git protocol
        let mut stdin_content = String::new();
        for update in updates {
            let local_ref = update.src_refname().unwrap_or("");
            let local_sha = update.src();
            let remote_ref = update.dst_refname().unwrap_or("");
            let remote_sha = update.dst();

            stdin_content.push_str(&format!(
                "{} {} {} {}\n",
                local_ref, local_sha, remote_ref, remote_sha
            ));
        }

        let mut child = Command::new(&self.hook_path)
            .args([remote_name, &self.remote_url])
            .current_dir(&self.repo_workdir)
            .stdin(Stdio::piped())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| Error::from_str(&format!("failed to spawn pre-push hook: {}", e)))?;

        // Write refs to stdin
        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(stdin_content.as_bytes())
                .map_err(|e| Error::from_str(&format!("failed to write to hook stdin: {}", e)))?;
        }

        let status = child
            .wait()
            .map_err(|e| Error::from_str(&format!("failed to wait for hook: {}", e)))?;

        if status.success() {
            Ok(())
        } else {
            Err(Error::from_str(&format!(
                "pre-push hook failed with exit code: {}",
                status.code().unwrap_or(-1)
            )))
        }
    }
}

/// Create push callbacks with pre-push hook support.
///
/// This is a convenience function that sets up `push_negotiation` to run
/// the pre-push hook automatically.
///
/// # Example
///
/// ```no_run
/// use git2::Repository;
/// use git2_process_hooks::create_push_callbacks;
///
/// let repo = Repository::open(".")?;
/// let callbacks = create_push_callbacks(&repo, "origin");
///
/// let mut push_options = git2::PushOptions::new();
/// push_options.remote_callbacks(callbacks);
/// # Ok::<(), git2::Error>(())
/// ```
pub fn create_push_callbacks<'a>(
    repo: &Repository,
    remote_name: &'a str,
) -> git2::RemoteCallbacks<'a> {
    let mut callbacks = git2::RemoteCallbacks::new();

    if let Some(hook) = PrePushHook::new(repo, remote_name) {
        let remote_name = remote_name.to_string();
        callbacks.push_negotiation(move |updates| hook.run(&remote_name, updates));
    }

    callbacks
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    fn init_repo() -> (TempDir, Repository) {
        let td = TempDir::new().unwrap();
        let repo = Repository::init(td.path()).unwrap();
        {
            let mut config = repo.config().unwrap();
            config.set_str("user.name", "test").unwrap();
            config.set_str("user.email", "test@test.com").unwrap();
        }
        (td, repo)
    }

    #[test]
    fn test_no_hook_returns_none() {
        let (_td, repo) = init_repo();
        repo.remote("origin", "https://example.com/repo.git")
            .unwrap();

        let hook = PrePushHook::new(&repo, "origin");
        assert!(hook.is_none());
    }

    #[test]
    #[cfg(unix)]
    fn test_hook_exists_but_not_executable() {
        let (_td, repo) = init_repo();
        repo.remote("origin", "https://example.com/repo.git")
            .unwrap();

        let hooks_dir = repo.path().join("hooks");
        fs::create_dir_all(&hooks_dir).unwrap();
        fs::write(hooks_dir.join("pre-push"), "#!/bin/sh\nexit 0\n").unwrap();
        // Don't make it executable

        let hook = PrePushHook::new(&repo, "origin");
        assert!(hook.is_none());
    }

    #[test]
    #[cfg(unix)]
    fn test_hook_executable_returns_some() {
        use std::os::unix::fs::PermissionsExt;

        let (_td, repo) = init_repo();
        repo.remote("origin", "https://example.com/repo.git")
            .unwrap();

        let hooks_dir = repo.path().join("hooks");
        fs::create_dir_all(&hooks_dir).unwrap();
        let hook_path = hooks_dir.join("pre-push");
        fs::write(&hook_path, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&hook_path, fs::Permissions::from_mode(0o755)).unwrap();

        let hook = PrePushHook::new(&repo, "origin");
        assert!(hook.is_some());
    }

    #[test]
    #[cfg(unix)]
    fn test_hook_success() {
        use std::os::unix::fs::PermissionsExt;

        let (_td, repo) = init_repo();
        repo.remote("origin", "https://example.com/repo.git")
            .unwrap();

        let hooks_dir = repo.path().join("hooks");
        fs::create_dir_all(&hooks_dir).unwrap();
        let hook_path = hooks_dir.join("pre-push");
        fs::write(&hook_path, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&hook_path, fs::Permissions::from_mode(0o755)).unwrap();

        let hook = PrePushHook::new(&repo, "origin").unwrap();
        let result = hook.run("origin", &[]);
        assert!(result.is_ok());
    }

    #[test]
    #[cfg(unix)]
    fn test_hook_failure() {
        use std::os::unix::fs::PermissionsExt;

        let (_td, repo) = init_repo();
        repo.remote("origin", "https://example.com/repo.git")
            .unwrap();

        let hooks_dir = repo.path().join("hooks");
        fs::create_dir_all(&hooks_dir).unwrap();
        let hook_path = hooks_dir.join("pre-push");
        fs::write(&hook_path, "#!/bin/sh\nexit 1\n").unwrap();
        fs::set_permissions(&hook_path, fs::Permissions::from_mode(0o755)).unwrap();

        let hook = PrePushHook::new(&repo, "origin").unwrap();
        let result = hook.run("origin", &[]);
        assert!(result.is_err());
    }

    #[test]
    fn test_no_unsupported_hooks_in_empty_repo() {
        let (_td, repo) = init_repo();
        let unsupported = super::check_unsupported_hooks(&repo);
        assert!(unsupported.is_empty());
    }

    #[test]
    #[cfg(unix)]
    fn test_detects_unsupported_executable_hook() {
        use std::os::unix::fs::PermissionsExt;

        let (_td, repo) = init_repo();
        let hooks_dir = repo.path().join("hooks");
        fs::create_dir_all(&hooks_dir).unwrap();

        // Create an unsupported pre-commit hook
        let hook_path = hooks_dir.join("pre-commit");
        fs::write(&hook_path, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&hook_path, fs::Permissions::from_mode(0o755)).unwrap();

        let unsupported = super::check_unsupported_hooks(&repo);
        assert_eq!(unsupported.len(), 1);
        assert_eq!(unsupported[0].name, "pre-commit");
    }

    #[test]
    #[cfg(unix)]
    fn test_ignores_non_executable_hook() {
        let (_td, repo) = init_repo();
        let hooks_dir = repo.path().join("hooks");
        fs::create_dir_all(&hooks_dir).unwrap();

        // Create an unsupported hook but don't make it executable
        let hook_path = hooks_dir.join("pre-commit");
        fs::write(&hook_path, "#!/bin/sh\nexit 0\n").unwrap();
        // Not executable

        let unsupported = super::check_unsupported_hooks(&repo);
        assert!(unsupported.is_empty());
    }

    #[test]
    #[cfg(unix)]
    fn test_require_no_unsupported_hooks_fails() {
        use std::os::unix::fs::PermissionsExt;

        let (_td, repo) = init_repo();
        let hooks_dir = repo.path().join("hooks");
        fs::create_dir_all(&hooks_dir).unwrap();

        // Create unsupported hooks
        for hook_name in &["pre-commit", "commit-msg"] {
            let hook_path = hooks_dir.join(hook_name);
            fs::write(&hook_path, "#!/bin/sh\nexit 0\n").unwrap();
            fs::set_permissions(&hook_path, fs::Permissions::from_mode(0o755)).unwrap();
        }

        let result = super::require_no_unsupported_hooks(&repo);
        assert!(result.is_err());
        let err = result.unwrap_err();
        let msg = err.message();
        assert!(msg.contains("pre-commit"));
        assert!(msg.contains("commit-msg"));
        assert!(msg.contains("Supported hooks: pre-push"));
    }
}
