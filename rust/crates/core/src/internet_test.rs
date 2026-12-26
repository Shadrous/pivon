//! Tests that depend on the app-wide internet switch hold this, so they never
//! see it flipped by one another.

use pivon_tools::ToolExecutionPolicy;
use tokio::sync::{Mutex, MutexGuard};

static SWITCH: Mutex<()> = Mutex::const_new(());

pub(crate) struct Internet {
    before: bool,
    _held: MutexGuard<'static, ()>,
}

impl Internet {
    fn set(held: MutexGuard<'static, ()>, enabled: bool) -> Self {
        let before = ToolExecutionPolicy::current().internet_enabled();
        ToolExecutionPolicy::set_current_internet_enabled(enabled);
        Self {
            before,
            _held: held,
        }
    }
}

impl Drop for Internet {
    fn drop(&mut self) {
        ToolExecutionPolicy::set_current_internet_enabled(self.before);
    }
}

/// Set the switch until the guard is dropped.
pub(crate) async fn internet(enabled: bool) -> Internet {
    Internet::set(SWITCH.lock().await, enabled)
}

/// The same for a test without a runtime.
pub(crate) fn internet_blocking(enabled: bool) -> Internet {
    Internet::set(SWITCH.blocking_lock(), enabled)
}
