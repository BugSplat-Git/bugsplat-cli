//! Upload symbol files to BugSplat, and delete a version's symbols.
//! See https://github.com/BugSplat-Git/bugsplat-cli/issues/7
//!
//! [`find_files`] turns a directory and a glob into paths, [`plan`] decides how each file is
//! uploaded (it takes the debug id reader as a parameter), and [`upload`] or [`copy_to_local`]
//! carries the plan out.
//!
//! [`ReportClient`] posts a report: User Feedback, a crash file, or an error from a stack trace.

mod client;
mod compress;
mod find;
mod local;
mod minidump;
mod plan;
mod report;
mod retry;
mod time;
mod upload;

pub use bugsplat_debugid::{DebugInfo, Slice};

pub use client::{Client, DiscardToken, Target, TokenProvider};
pub use find::find_files;
pub use local::{LocalCopy, LocalFile, copy_to_local};
pub use minidump::{Minidump, MinidumpOs, minidump};
pub use plan::{Route, SymbolFile, plan};
pub use report::{Content, CrashFileType, Report, ReportClient, ReportFile, Request};
pub use retry::RetryPolicy;
pub use upload::{
    Event, EventSink, FileResult, FileStatus, Options, Summary, default_workers, upload,
};
