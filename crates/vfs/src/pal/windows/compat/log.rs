// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - include/usvfs/logging.h
// - src/shared/shmlogger.cpp

//! Logging.
//!
//! With the `log` feature (default) the crate logs through the [`log`] facade
//! into a [`RingLogger`] backed by the shared ring that `usvfsGetLogMessages`
//! drains (so MO2's log window keeps working). The level set through the usvfs
//! API maps onto `log::set_max_level`, so a disabled record costs one relaxed
//! atomic load.
//!
//! Without the feature every macro expands to dead code (arguments are still
//! type checked, nothing is evaluated) and the `log` crate is not linked:
//! a zero-cost build for users that never read the log.

use crate::pal::windows::compat::params::LogLevel;

#[cfg(feature = "log")]
mod imp {
    use std::sync::OnceLock;

    use crate::pal::windows::compat::params::LogLevel;
    use crate::pal::windows::compat::shared::LogRing;

    static RING: OnceLock<Option<LogRing>> = OnceLock::new();
    static LOGGER: RingLogger = RingLogger;

    /// The shared log ring, created on first use.
    pub fn ring() -> Option<&'static LogRing> {
        RING.get_or_init(LogRing::open_or_create).as_ref()
    }

    /// `log::Log` implementation writing `[L] <pid> message` lines into the
    /// shared ring.
    pub struct RingLogger;

    impl log::Log for RingLogger {
        fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
            metadata.level() <= log::max_level()
        }

        fn log(&self, record: &log::Record<'_>) {
            if !self.enabled(record.metadata()) {
                return;
            }
            let Some(r) = ring() else { return };
            let tag = match record.level() {
                log::Level::Error => 'E',
                log::Level::Warn => 'W',
                log::Level::Info => 'I',
                log::Level::Debug | log::Level::Trace => 'D',
            };
            // SAFETY: trivial FFI.
            let pid = unsafe { windows_sys::Win32::System::Threading::GetCurrentProcessId() };
            let msg = format!("[{tag}] <{pid}> {}", record.args());
            r.push(msg.as_bytes());
        }

        fn flush(&self) {}
    }

    /// Install [`RingLogger`] as the global logger unless one is installed
    /// already (only possible when linked as an rlib into another program).
    pub fn install() {
        let _ = log::set_logger(&LOGGER);
    }

    pub fn set_level(l: LogLevel) {
        install();
        log::set_max_level(match l {
            LogLevel::Debug => log::LevelFilter::Debug,
            LogLevel::Info => log::LevelFilter::Info,
            LogLevel::Warning => log::LevelFilter::Warn,
            LogLevel::Error => log::LevelFilter::Error,
        });
    }
}

#[cfg(feature = "log")]
pub use imp::{RingLogger, install, ring};

/// Apply the usvfs log level (installs the logger on first call).
#[inline]
pub fn set_level(l: LogLevel) {
    #[cfg(feature = "log")]
    imp::set_level(l);
    #[cfg(not(feature = "log"))]
    let _ = l;
}

/// Re-export for the macros below; not public API.
#[cfg(feature = "log")]
#[doc(hidden)]
pub use ::log as __log;

#[cfg(feature = "log")]
#[macro_export]
#[doc(hidden)]
macro_rules! __vfs_log {
    ($lvl:ident, $($t:tt)*) => { $crate::os::windows::compat::log::__log::$lvl!(target: "vfs", $($t)*) };
}

#[cfg(not(feature = "log"))]
#[macro_export]
#[doc(hidden)]
macro_rules! __vfs_log {
    ($lvl:ident, $($t:tt)*) => {
        if false {
            let _ = ::core::format_args!($($t)*);
        }
    };
}

#[macro_export]
#[doc(hidden)]
macro_rules! __vfs_debug { ($($t:tt)*) => { $crate::__vfs_log!(debug, $($t)*) }; }
#[macro_export]
#[doc(hidden)]
macro_rules! __vfs_info { ($($t:tt)*) => { $crate::__vfs_log!(info, $($t)*) }; }
#[macro_export]
#[doc(hidden)]
macro_rules! __vfs_warning { ($($t:tt)*) => { $crate::__vfs_log!(warn, $($t)*) }; }
#[macro_export]
#[doc(hidden)]
macro_rules! __vfs_error { ($($t:tt)*) => { $crate::__vfs_log!(error, $($t)*) }; }

pub use {
    __vfs_debug as debug, __vfs_error as error, __vfs_info as info, __vfs_warning as warning,
};
