//! Process-level hardening.

/// Stops other processes of the same user from reading this process's memory
/// and environment, or attaching a debugger to it.
///
/// The API key is in this process's memory while the agent works, and with
/// `tools: coding` the agent starts commands of its own. On Linux a process
/// can normally read `/proc/<pid>/mem` and `/proc/<pid>/environ` of every
/// other process of its user. Marking this process as not dumpable makes
/// those files root-only and refuses `ptrace` from unprivileged processes.
/// Programs this process starts are not affected.
///
/// This does not stop root, so it is no defence on a runner where commands
/// can use `sudo`. It is best effort: a failure is ignored, and platforms
/// other than Linux are left as they are.
///
/// Returns `true` when the restriction is in place.
pub fn restrict_access_to_this_process() -> bool {
    #[cfg(target_os = "linux")]
    {
        use rustix::process::{DumpableBehavior, set_dumpable_behavior};
        set_dumpable_behavior(DumpableBehavior::NotDumpable).is_ok()
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    #[cfg(target_os = "linux")]
    fn the_process_is_marked_not_dumpable() {
        use rustix::process::{DumpableBehavior, dumpable_behavior};
        assert!(restrict_access_to_this_process());
        assert_eq!(dumpable_behavior().unwrap(), DumpableBehavior::NotDumpable);
    }

    #[test]
    #[cfg(not(target_os = "linux"))]
    fn other_platforms_are_left_alone() {
        assert!(!restrict_access_to_this_process());
    }
}
