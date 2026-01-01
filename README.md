# git2-process-hooks

Git hooks support for git2 via filesystem hook scripts.

## Overview

[libgit2](https://libgit2.org/) (and thus [git2-rs](https://github.com/rust-lang/git2-rs)) does **not** execute git hooks by design. This crate provides utilities to run git hooks from `.git/hooks/` at the appropriate callback points in git2 operations.

## Supported Hooks

| Hook | git2 Callback | Status |
|------|---------------|--------|
| `pre-push` | `push_negotiation` | Supported |
| `pre-commit` | - | Not supported (fails loudly) |
| `commit-msg` | - | Not supported (fails loudly) |
| `prepare-commit-msg` | - | Not supported (fails loudly) |
| `post-commit` | - | Not supported (fails loudly) |
| Other client hooks | - | Not supported (fails loudly) |

## Installation

```toml
[dependencies]
git2-process-hooks = { git = "https://github.com/ejc3/git2-process-hooks.git" }
```

## Usage

### Pre-push Hook

The pre-push hook is commonly used by Git LFS to upload large files before the push completes.

```rust
use git2::Repository;
use git2_process_hooks::PrePushHook;

let repo = Repository::open(".")?;

// Create a pre-push hook runner for a specific remote
if let Some(hook) = PrePushHook::new(&repo, "origin") {
    // Use with push callbacks
    let mut callbacks = git2::RemoteCallbacks::new();
    callbacks.push_negotiation(move |updates| hook.run("origin", updates));

    // Use callbacks with push
    let mut push_options = git2::PushOptions::new();
    push_options.remote_callbacks(callbacks);
}
```

Or use the convenience function:

```rust
use git2::Repository;
use git2_process_hooks::create_push_callbacks;

let repo = Repository::open(".")?;
let callbacks = create_push_callbacks(&repo, "origin");

let mut push_options = git2::PushOptions::new();
push_options.remote_callbacks(callbacks);
```

### Check for Unsupported Hooks (Optional)

You can optionally check if the repository has hooks that git2 won't execute:

```rust
use git2::Repository;
use git2_process_hooks::{check_unsupported_hooks, require_no_unsupported_hooks};

let repo = Repository::open(".")?;

// Option 1: Get list of unsupported hooks (for warnings)
let unsupported = check_unsupported_hooks(&repo);
if !unsupported.is_empty() {
    eprintln!("WARNING: Found hooks that won't be executed by git2:");
    for hook in &unsupported {
        eprintln!("  - {}", hook.name);
    }
}

// Option 2: Strict mode - fail if any unsupported hooks are found
require_no_unsupported_hooks(&repo)?;
```

Both functions are optional - you can use git2-process-hooks without checking for unsupported hooks if you prefer.

## Git LFS Integration

This crate is commonly used with [git2-process-filter](https://github.com/ejc3/git2-process-filter) to provide full Git LFS support in git2:

```rust
use git2::Repository;
use git2_process_filter::register_process_filter;
use git2_process_hooks::create_push_callbacks;

let repo = Repository::open(".")?;

// Register LFS filter for clean/smudge operations
let _lfs_filter = register_process_filter(&repo, "lfs")?;

// Create callbacks with pre-push hook support (uploads LFS objects)
let callbacks = create_push_callbacks(&repo, "origin");

// Now git2 operations will:
// 1. Use LFS filter when staging files (clean) and checking out (smudge)
// 2. Run pre-push hook before push (uploads LFS objects to server)
```

## How It Works

### Pre-push Hook Protocol

The pre-push hook follows the native git protocol:

1. **Arguments**: `<remote-name> <remote-url>`
2. **Stdin**: One line per ref being pushed: `<local-ref> <local-sha> <remote-ref> <remote-sha>`
3. **Exit code**: 0 = success, non-zero = abort push

### Hook Detection

- Hooks must be in `.git/hooks/` directory
- Hooks must be executable (on Unix, have `+x` permission)
- Non-executable hook files are ignored

## License

MIT OR Apache-2.0
