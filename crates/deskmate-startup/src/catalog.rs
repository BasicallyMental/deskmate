//! The curated catalogue: plain-English descriptions and categories for common
//! startup items, shipped in `data/catalog.json`.

use serde::Deserialize;

use crate::model::Category;

const CATALOG_JSON: &str = include_str!("../data/catalog.json");

#[derive(Debug, Clone, Deserialize)]
pub struct CatalogEntry {
    pub name: String,
    /// Lower-case executable file names.
    #[serde(default)]
    pub exe: Vec<String>,
    /// Package family-name prefixes.
    #[serde(default)]
    pub package: Vec<String>,
    /// Service names.
    #[serde(default)]
    pub service: Vec<String>,
    /// Text in a scheduled task's path.
    #[serde(default)]
    pub task: Vec<String>,
    pub category: Category,
    #[serde(default)]
    pub protected: bool,
    pub description: String,
}

#[derive(Debug, Deserialize)]
struct CatalogFile {
    entries: Vec<CatalogEntry>,
}

/// What an item is, for looking it up.
#[derive(Debug, Clone, Copy)]
pub enum Key<'a> {
    /// Executable file names (lower case) from the item's command, the
    /// program first.
    Exe(&'a [String]),
    Package(&'a str),
    Service(&'a str),
    Task(&'a str),
}

#[derive(Debug)]
pub struct Catalog {
    entries: Vec<CatalogEntry>,
}

impl Catalog {
    /// The built-in catalogue.
    pub fn builtin() -> Self {
        Self::parse(CATALOG_JSON).expect("built-in catalogue is valid")
    }

    pub fn parse(json: &str) -> Result<Self, serde_json::Error> {
        let file: CatalogFile = serde_json::from_str(json)?;
        Ok(Self {
            entries: file.entries,
        })
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn find(&self, key: Key<'_>) -> Option<&CatalogEntry> {
        match key {
            Key::Exe(names) => names
                .iter()
                .find_map(|n| self.entries.iter().find(|e| e.exe.iter().any(|x| x == n))),
            Key::Package(family) => {
                let family = family.to_ascii_lowercase();
                self.entries.iter().find(|e| {
                    e.package
                        .iter()
                        .any(|p| family.starts_with(&p.to_ascii_lowercase()))
                })
            }
            Key::Service(name) => self
                .entries
                .iter()
                .find(|e| e.service.iter().any(|s| s.eq_ignore_ascii_case(name))),
            Key::Task(path) => {
                let path = path.to_ascii_lowercase();
                self.entries.iter().find(|e| {
                    e.task
                        .iter()
                        .any(|t| path.contains(&t.to_ascii_lowercase()))
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_catalogue_is_sound() {
        let catalog = Catalog::builtin();
        assert!(catalog.len() >= 100, "{} entries", catalog.len());
        for e in &catalog.entries {
            assert!(!e.description.is_empty(), "{}", e.name);
            assert!(
                !(e.exe.is_empty()
                    && e.package.is_empty()
                    && e.service.is_empty()
                    && e.task.is_empty()),
                "{} matches nothing",
                e.name
            );
            for x in &e.exe {
                assert_eq!(
                    x,
                    &x.to_ascii_lowercase(),
                    "{}: exe names are lower case",
                    e.name
                );
                assert!(x.ends_with(".exe"), "{}: {x}", e.name);
            }
        }
    }

    #[test]
    fn lookups() {
        let c = Catalog::builtin();
        let names = vec!["update.exe".to_string(), "discord.exe".to_string()];
        assert_eq!(c.find(Key::Exe(&names)).unwrap().name, "Discord");
        assert_eq!(
            c.find(Key::Package("SpotifyAB.SpotifyMusic_zpdnekdrzrea0"))
                .unwrap()
                .name,
            "Spotify"
        );
        assert_eq!(
            c.find(Key::Service("windefend")).unwrap().name,
            "Windows Defender"
        );
        assert!(c.find(Key::Service("windefend")).unwrap().protected);
        assert_eq!(
            c.find(Key::Task(
                r"\GoogleSystem\GoogleUpdater\GoogleUpdaterTaskSystem"
            ))
            .unwrap()
            .category,
            Category::Updater
        );
        assert!(c.find(Key::Exe(&["nothing.exe".to_string()])).is_none());
    }
}
