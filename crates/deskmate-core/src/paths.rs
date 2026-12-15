//! Where Deskmate keeps its files.

use std::io;
use std::path::{Path, PathBuf};

/// Locations of Deskmate's data. On Windows everything lives under
/// `%LOCALAPPDATA%\Deskmate`, which is per-user and not roamed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    root: PathBuf,
}

impl AppPaths {
    /// The standard location for the current user.
    ///
    /// Windows: `%LOCALAPPDATA%\Deskmate`. Elsewhere (development only):
    /// `$XDG_DATA_HOME/deskmate` or `~/.local/share/deskmate`.
    pub fn for_current_user() -> io::Result<Self> {
        let base = if cfg!(windows) {
            std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
        } else {
            std::env::var_os("XDG_DATA_HOME")
                .map(PathBuf::from)
                .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        }
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no per-user data folder"))?;
        let name = if cfg!(windows) {
            "Deskmate"
        } else {
            "deskmate"
        };
        Ok(Self::in_dir(base.join(name)))
    }

    /// Uses `root` as the data folder (for tests and portable setups).
    pub fn in_dir(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Creates the data folders if they don't exist.
    pub fn ensure(&self) -> io::Result<()> {
        std::fs::create_dir_all(self.logs_dir())?;
        std::fs::create_dir_all(self.layouts_dir())?;
        std::fs::create_dir_all(self.images_dir())?;
        Ok(())
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn settings_file(&self) -> PathBuf {
        self.root.join("settings.json")
    }
    /// The encrypted SQLite database (clipboard history, usage stats).
    pub fn database_file(&self) -> PathBuf {
        self.root.join("deskmate.db")
    }
    /// The database key, wrapped with DPAPI.
    pub fn key_file(&self) -> PathBuf {
        self.root.join("deskmate.key")
    }
    pub fn logs_dir(&self) -> PathBuf {
        self.root.join("logs")
    }
    pub fn layouts_dir(&self) -> PathBuf {
        self.root.join("layouts")
    }
    /// The Startup feature's delayed list, undo history and categories.
    pub fn startup_dir(&self) -> PathBuf {
        self.root.join("startup")
    }
    /// Crash reports (plain text, never sent anywhere by Deskmate itself).
    pub fn crashes_dir(&self) -> PathBuf {
        self.root.join("crashes")
    }
    /// Encrypted image files for large clipboard images.
    pub fn images_dir(&self) -> PathBuf {
        self.root.join("images")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ensure_creates_folders() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::in_dir(dir.path().join("Deskmate"));
        paths.ensure().unwrap();
        assert!(paths.logs_dir().is_dir());
        assert!(paths.layouts_dir().is_dir());
        assert!(paths.images_dir().is_dir());
        assert_eq!(
            paths.settings_file(),
            dir.path().join("Deskmate").join("settings.json")
        );
    }
}
