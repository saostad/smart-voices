//! Process memory setup so "Free Memory When Idle" actually returns memory.
//!
//! macOS malloc keeps freed large blocks in a per-process cache for reuse.
//! The voice engines allocate hundreds of MB in large blocks, so after an
//! idle unload the app still showed ~550 MB in Activity Monitor although only
//! ~50 MB was in use. Starting with `MallocLargeCache=0` hands those blocks
//! back to the system when they are freed (measured: ~550 MB → ~25 MB after
//! unload, ~400 MB lower peak, ~2% slower synthesis). libmalloc reads the
//! variable only at process start. The app bundle's Info.plist sets it
//! (`LSEnvironment`) for Finder / Dock / `open` launches; any other start
//! (shell, CLI, login item) is re-executed once by [`prepare_process`] with
//! it set. A LaunchServices launch is never re-executed: macOS then hides the
//! app's menu bar icon. Setting `MallocLargeCache` yourself (any value) skips
//! all of this.

use std::sync::OnceLock;

/// Env var read by macOS libmalloc at process start.
#[cfg(target_os = "macos")]
const LARGE_CACHE_VAR: &str = "MallocLargeCache";

static STARTUP_WARNING: OnceLock<String> = OnceLock::new();

/// Call first thing in `main`. On macOS without `MallocLargeCache` set, this
/// re-executes the current binary with `MallocLargeCache=0` and does not
/// return, except for a LaunchServices launch (missing Info.plist value) or a
/// failed re-exec: then it records a warning (see [`startup_warning`]) and
/// the process carries on with the default allocator. No-op elsewhere.
pub fn prepare_process() {
    #[cfg(target_os = "macos")]
    {
        if std::env::var_os(LARGE_CACHE_VAR).is_some() {
            return;
        }
        let launched_by_launch_services =
            std::env::var("XPC_SERVICE_NAME").is_ok_and(|name| is_launch_services_job(&name));
        let error = if launched_by_launch_services {
            // Re-executing would make macOS hide the menu bar icon.
            "LaunchServices launch without the Info.plist LSEnvironment value".to_string()
        } else {
            reexec_with_setting()
        };
        eprintln!(
            "warn: fallback: true, attempted=start_without_malloc_large_cache, reason={error}, taken=default_allocator"
        );
        let _ = STARTUP_WARNING.set(
            "Freeing memory when idle may not lower the app's memory use this session \
             (the memory setting didn't apply). Quit and reopen Smart Voices to retry."
                .to_string(),
        );
    }
}

/// Whether `XPC_SERVICE_NAME` marks a LaunchServices app launch
/// (`application.<bundle id>.<numbers>`), as opposed to a login item
/// (`com.smartvoices.rust`), a shell (`0`) or nothing.
#[cfg(any(target_os = "macos", test))]
fn is_launch_services_job(name: &str) -> bool {
    name.starts_with("application.")
}

/// Re-execute this binary with `MallocLargeCache=0`. Returns only on failure,
/// with the reason.
#[cfg(target_os = "macos")]
fn reexec_with_setting() -> String {
    use std::os::unix::process::CommandExt;

    match std::env::current_exe() {
        Ok(exe) => {
            let mut args = std::env::args_os();
            let arg0 = args.next().unwrap_or_else(|| exe.clone().into_os_string());
            // Only returns on failure.
            std::process::Command::new(&exe)
                .arg0(arg0)
                .args(args)
                .env(LARGE_CACHE_VAR, "0")
                .exec()
                .to_string()
        }
        Err(err) => err.to_string(),
    }
}

/// Warning from [`prepare_process`] when its setup fell back, for the app to
/// show at startup.
pub fn startup_warning() -> Option<&'static str> {
    STARTUP_WARNING.get().map(String::as_str)
}

#[cfg(test)]
mod tests {
    use super::is_launch_services_job;

    #[test]
    fn launch_services_jobs_are_recognized() {
        assert!(is_launch_services_job(
            "application.com.smartvoices.rust.167259523.167259528"
        ));
        assert!(!is_launch_services_job("com.smartvoices.rust"));
        assert!(!is_launch_services_job("0"));
        assert!(!is_launch_services_job(""));
    }
}
