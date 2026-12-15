//! Logging to a rolling file in the data folder.
//!
//! Logs never contain clipboard contents; keep it that way when adding log lines.

use std::path::Path;

use tracing::level_filters::LevelFilter;
use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::filter::Targets;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

/// How many daily log files to keep.
const KEEP_DAYS: usize = 7;

/// Starts logging to `logs_dir/deskmate.YYYY-MM-DD.log`, keeping a week of files.
/// The level comes from the `DESKMATE_LOG` environment variable (`error`, `warn`,
/// `info`, `debug` or `trace`; default `info`). Dependencies only log warnings.
/// Debug builds also log to stderr. Keep the returned guard alive until exit,
/// or the last lines may be lost.
pub fn init(logs_dir: &Path) -> anyhow::Result<WorkerGuard> {
    let appender = RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix("deskmate")
        .filename_suffix("log")
        .max_log_files(KEEP_DAYS)
        .build(logs_dir)?;
    let (file_writer, guard) = tracing_appender::non_blocking(appender);
    let level = std::env::var("DESKMATE_LOG")
        .ok()
        .and_then(|v| v.parse::<LevelFilter>().ok())
        .unwrap_or(LevelFilter::INFO);
    // A plain target filter rather than `EnvFilter`, which would pull in a regex engine.
    let filter = Targets::new()
        .with_default(LevelFilter::WARN.min(level))
        .with_target("deskmate", level)
        .with_target("Deskmate", level);
    let file_layer = tracing_subscriber::fmt::layer()
        .with_writer(file_writer)
        .with_ansi(false);
    let stderr_layer = cfg!(debug_assertions)
        .then(|| tracing_subscriber::fmt::layer().with_writer(std::io::stderr));
    tracing_subscriber::registry()
        .with(filter)
        .with(file_layer)
        .with(stderr_layer)
        .try_init()?;
    Ok(guard)
}
