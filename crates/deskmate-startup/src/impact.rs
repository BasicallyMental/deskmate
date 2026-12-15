//! What each startup app costs at sign-in.
//!
//! When Windows starts Deskmate at sign-in, Deskmate waits a minute, then
//! looks at every process that started since the user signed in: how much
//! CPU time it has used and how much it has read and written, from when it
//! started. The totals per program are kept for the last few sign-ins in
//! `impact.json`, and the page shows their average.
//!
//! Deskmate starts from a Run entry itself, so "since the user signed in"
//! is taken from when Explorer started. Items Deskmate delays start after the
//! measurement and aren't counted: that's the point of delaying them.

use std::collections::{BTreeMap, HashSet};
use std::io;
use std::path::Path;

use deskmate_core::fsutil::write_atomic;
use deskmate_core::startup::ProcessSample;
use serde::{Deserialize, Serialize};

pub const IMPACT_FILE: &str = "impact.json";
const FORMAT_VERSION: u32 = 1;
/// Sign-ins remembered.
pub const KEEP_RUNS: usize = 5;
/// How long after Deskmate starts the measurement is taken.
pub const MEASURE_AFTER_SECS: u64 = 60;
/// Processes that started this long before Explorer still count as sign-in.
const SIGN_IN_SLACK: u64 = 5;

/// What a program cost, summed over its processes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Cost {
    pub cpu_ms: u64,
    pub io_bytes: u64,
    /// Memory in use at the time of measuring.
    pub memory: u64,
}

impl Cost {
    fn add(&mut self, other: &Cost) {
        self.cpu_ms += other.cpu_ms;
        self.io_bytes += other.io_bytes;
        self.memory += other.memory;
    }

    /// Task Manager's thresholds: high is over 1 s of CPU or 3 MB of disk,
    /// medium over 300 ms or 300 KB.
    pub fn level(&self) -> Level {
        if self.cpu_ms > 1000 || self.io_bytes > 3_000_000 {
            Level::High
        } else if self.cpu_ms > 300 || self.io_bytes > 300_000 {
            Level::Medium
        } else {
            Level::Low
        }
    }

    /// "1.2 s CPU, 45 MB disk".
    pub fn describe(&self) -> String {
        format!(
            "{:.1} s CPU, {} disk",
            self.cpu_ms as f64 / 1000.0,
            bytes(self.io_bytes)
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Low,
    Medium,
    High,
}

impl Level {
    pub fn label(self) -> &'static str {
        match self {
            Self::Low => "Low",
            Self::Medium => "Medium",
            Self::High => "High",
        }
    }
}

/// "850 KB", "45 MB", "1.2 GB".
pub fn bytes(n: u64) -> String {
    const K: f64 = 1000.0;
    let n = n as f64;
    if n < K * K {
        format!("{:.0} KB", n / K)
    } else if n < K * K * K {
        format!("{:.0} MB", n / (K * K))
    } else {
        format!("{:.1} GB", n / (K * K * K))
    }
}

/// One sign-in's measurement.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImpactRun {
    /// When Windows started (identifies the boot).
    pub boot: u64,
    /// When it was measured.
    pub at: u64,
    /// By program file name, lower case.
    pub costs: BTreeMap<String, Cost>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImpactFile {
    #[serde(default)]
    pub version: u32,
    /// Oldest first.
    #[serde(default)]
    pub runs: Vec<ImpactRun>,
}

impl ImpactFile {
    pub fn load(dir: &Path) -> Self {
        std::fs::read(dir.join(IMPACT_FILE))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    /// Adds a run (replacing one from the same boot) and saves.
    pub fn add_and_save(&mut self, dir: &Path, run: ImpactRun) -> io::Result<()> {
        self.runs.retain(|r| r.boot.abs_diff(run.boot) > 60);
        self.runs.push(run);
        let excess = self.runs.len().saturating_sub(KEEP_RUNS);
        self.runs.drain(..excess);
        self.version = FORMAT_VERSION;
        let mut json = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        json.push(b'\n');
        write_atomic(&dir.join(IMPACT_FILE), &json)
    }

    /// The average cost of `exe` over the sign-ins it was measured in, and
    /// how many that was.
    pub fn average(&self, exe: &str) -> Option<(Cost, usize)> {
        let exe = exe.to_ascii_lowercase();
        let found: Vec<&Cost> = self.runs.iter().filter_map(|r| r.costs.get(&exe)).collect();
        if found.is_empty() {
            return None;
        }
        let mut sum = Cost::default();
        for c in &found {
            sum.add(c);
        }
        let n = found.len() as u64;
        Some((
            Cost {
                cpu_ms: sum.cpu_ms / n,
                io_bytes: sum.io_bytes / n,
                memory: sum.memory / n,
            },
            found.len(),
        ))
    }
}

/// When the user signed in, judged by the earliest Explorer that started
/// after Windows did; `fallback` if there's none.
pub fn signed_in_at(samples: &[ProcessSample], boot: u64, fallback: u64) -> u64 {
    samples
        .iter()
        .filter(|p| p.exe == "explorer.exe" && p.started >= boot)
        .map(|p| p.started)
        .min()
        .unwrap_or(fallback)
}

/// Sums the cost of every process that started between sign-in and `until`,
/// by program, leaving out `skip` (Deskmate itself and what it delayed).
pub fn measure(
    samples: &[ProcessSample],
    signed_in: u64,
    until: u64,
    skip: &HashSet<String>,
) -> BTreeMap<String, Cost> {
    let mut costs: BTreeMap<String, Cost> = BTreeMap::new();
    for p in samples {
        if p.exe.is_empty()
            || p.started == 0
            || p.started + SIGN_IN_SLACK < signed_in
            || p.started > until
            || skip.contains(&p.exe)
        {
            continue;
        }
        costs.entry(p.exe.clone()).or_default().add(&Cost {
            cpu_ms: p.cpu_ms,
            io_bytes: p.io_bytes,
            memory: p.memory,
        });
    }
    costs.retain(|_, c| c.cpu_ms > 0 || c.io_bytes > 0);
    costs
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn sample(exe: &str, started: u64, cpu_ms: u64, io_bytes: u64) -> ProcessSample {
        ProcessSample {
            pid: started as u32,
            exe: exe.into(),
            cpu_ms,
            io_bytes,
            memory: 10_000_000,
            started,
        }
    }

    #[test]
    fn measures_what_started_at_sign_in() {
        let boot = 1000;
        let samples = vec![
            sample("svchost.exe", 1001, 9000, 9_000_000), // before sign-in
            sample("explorer.exe", 1300, 2000, 5_000_000),
            sample("onedrive.exe", 1302, 800, 2_000_000),
            sample("teams.exe", 1310, 1500, 1_000_000),
            sample("teams.exe", 1311, 500, 0),
            sample("deskmate.exe", 1305, 300, 100),
            sample("idle.exe", 1320, 0, 0),
            sample("later.exe", 1500, 100, 100), // after the measurement
        ];
        assert_eq!(signed_in_at(&samples, boot, 0), 1300);
        let skip = HashSet::from(["deskmate.exe".to_string()]);
        let costs = measure(&samples, 1300, 1400, &skip);
        assert_eq!(
            costs.keys().collect::<Vec<_>>(),
            ["explorer.exe", "onedrive.exe", "teams.exe"]
        );
        assert_eq!(costs["teams.exe"].cpu_ms, 2000);
        assert_eq!(costs["teams.exe"].memory, 20_000_000);
        assert_eq!(costs["teams.exe"].level(), Level::High);
        assert_eq!(costs["onedrive.exe"].level(), Level::Medium);
        assert_eq!(costs["onedrive.exe"].describe(), "0.8 s CPU, 2 MB disk");
    }

    #[test]
    fn keeps_a_few_runs_and_averages() {
        let dir = tempfile::tempdir().unwrap();
        let mut file = ImpactFile::load(dir.path());
        for i in 0..7u64 {
            let mut costs = BTreeMap::new();
            costs.insert(
                "app.exe".to_string(),
                Cost {
                    cpu_ms: 100 * (i + 1),
                    io_bytes: 0,
                    memory: 0,
                },
            );
            file.add_and_save(
                dir.path(),
                ImpactRun {
                    boot: i * 1000,
                    at: i * 1000 + 100,
                    costs,
                },
            )
            .unwrap();
        }
        // Same boot again replaces rather than adds.
        let last = file.runs.last().unwrap().clone();
        file.add_and_save(dir.path(), last).unwrap();

        let file = ImpactFile::load(dir.path());
        assert_eq!(file.runs.len(), KEEP_RUNS);
        // Runs 3..=7 → 300..700 ms, average 500.
        assert_eq!(file.average("App.exe").unwrap().0.cpu_ms, 500);
        assert_eq!(file.average("App.exe").unwrap().1, 5);
        assert_eq!(file.average("other.exe"), None);
        assert_eq!(bytes(850_000), "850 KB");
        assert_eq!(bytes(1_200_000_000), "1.2 GB");
    }
}
