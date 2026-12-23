//! The last result: kept in a file across restarts, and shaped for the views.

use std::collections::{BTreeMap, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;

use mochi_sdk::{Value, json};
use serde::{Deserialize, Serialize};

use crate::check::{REBUILD, Results, SOURCES};
use crate::packages::{Package, mark};

/// What a source last had. A check that fails leaves the packages and their
/// time, and says why in `error`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Source {
    pub packages: Vec<Package>,
    pub held: Vec<Package>,
    pub checked_at: Option<u64>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Saved {
    /// When the last check ended, failed or not.
    pub attempted_at: u64,
    /// Checks in a row with a source that failed.
    pub failures: u32,
    /// `System::changed` when the check that gave these results started.
    pub changed: Option<u64>,
    /// By id, as in `SOURCES`.
    pub sources: BTreeMap<String, Source>,
}

impl Saved {
    /// The file's, or an empty one when it's missing or unreadable: the next
    /// check fills it again.
    pub fn load(path: &Path) -> Self {
        std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    /// Writes a new file and renames it over the old one.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(directory) = path.parent() {
            std::fs::create_dir_all(directory)?;
        }
        let new = path.with_extension("json.new");
        std::fs::write(&new, serde_json::to_vec(self)?)?;
        std::fs::rename(&new, path)
    }

    /// Takes in a check's results. A source it left out isn't installed any
    /// more.
    pub fn take(&mut self, results: Results, now: u64) {
        let mut before = std::mem::take(&mut self.sources);
        for (id, result) in results {
            let mut source = before.remove(id).unwrap_or_default();
            match result {
                Ok(found) => {
                    source = Source {
                        packages: found.packages,
                        held: found.held,
                        checked_at: Some(now),
                        error: None,
                    }
                }
                Err(error) => source.error = Some(error),
            }
            self.sources.insert(id.to_owned(), source);
        }
        self.attempted_at = now;
        self.failures = if self.errors().is_empty() {
            0
        } else {
            self.failures.saturating_add(1)
        };
    }

    /// Drops the pacman packages no longer at the version that waited, after
    /// pacman ran: right at once, before a new check or without a network.
    pub fn prune(&mut self, installed: &HashMap<String, String>) {
        for (id, source) in &mut self.sources {
            let waits = |package: &Package| match id.as_str() {
                "repos" | "aur" => installed.get(&package.name) == package.old.as_ref(),
                REBUILD => installed.contains_key(&package.name),
                _ => true,
            };
            source.packages.retain(waits);
            source.held.retain(waits);
        }
    }

    /// The sources there are, in the page's order: id, title and the rest.
    fn listed(&self) -> impl Iterator<Item = (&'static str, &'static str, &Source)> {
        SOURCES
            .into_iter()
            .filter_map(|(id, title)| Some((id, title, self.sources.get(id)?)))
    }

    /// The sources with updates, without the rebuilds.
    fn updates(&self) -> impl Iterator<Item = (&'static str, &'static str, &Source)> {
        self.listed().filter(|(id, ..)| *id != REBUILD)
    }

    pub fn count(&self) -> usize {
        self.updates()
            .map(|(.., source)| source.packages.len())
            .sum()
    }

    fn held(&self) -> impl Iterator<Item = &Package> {
        self.updates().flat_map(|(.., source)| &source.held)
    }

    fn rebuilds(&self) -> &[Package] {
        self.sources
            .get(REBUILD)
            .map_or(&[], |source| &source.packages)
    }

    /// The oldest of the results shown, or nothing before the first.
    fn checked_at(&self) -> Option<u64> {
        self.listed()
            .filter_map(|(.., source)| source.checked_at)
            .min()
    }

    /// `AUR: no answer from the server`, for each source that failed.
    pub fn errors(&self) -> Vec<String> {
        self.listed()
            .filter_map(|(_, title, source)| Some(format!("{title}: {}", source.error.as_ref()?)))
            .collect()
    }

    /// The part of the published state that follows from the results.
    pub fn view(&self, kernels: &[String]) -> Value {
        let mut rows = Vec::new();
        let mut list = |group: &str, marks: bool, packages: &mut dyn Iterator<Item = &Package>| {
            let mut packages: Vec<(Option<&str>, &Package)> = packages
                .map(|package| {
                    let mark = marks.then(|| mark(&package.name, kernels)).flatten();
                    (mark, package)
                })
                .collect();
            // The kernel, the driver and Mochi's own first, then by name.
            let rank = |mark: Option<&str>| match mark {
                Some("kernel") => 0,
                Some("graphics") => 1,
                Some(_) => 2,
                None => 3,
            };
            packages.sort_by(|(a, one), (b, other)| {
                (rank(*a), one.name.to_lowercase(), &one.id).cmp(&(
                    rank(*b),
                    other.name.to_lowercase(),
                    &other.id,
                ))
            });
            for (mark, package) in packages {
                rows.push(json!({
                    "key": format!("{group}/{}", package.id),
                    "group": group,
                    "name": package.name,
                    "old": package.old.as_deref().unwrap_or_default(),
                    "new": package.new.as_deref().unwrap_or_default(),
                    "mark": mark.unwrap_or_default(),
                }));
            }
        };
        list(REBUILD, false, &mut self.rebuilds().iter());
        for (id, _, source) in self.updates() {
            list(id, id != "flatpak", &mut source.packages.iter());
        }
        list("held", true, &mut self.held());

        let mut hasher = DefaultHasher::new();
        Value::from(rows.clone()).to_string().hash(&mut hasher);
        json!({
            "count": self.count(),
            "checked_at": self.checked_at(),
            "sources": self
                .updates()
                .map(|(id, title, source)| json!({
                    "id": id,
                    "title": title,
                    "count": source.packages.len(),
                }))
                .collect::<Vec<_>>(),
            "rebuild": self.rebuilds().len(),
            "held": self.held().count(),
            "errors": self.errors(),
            "rows": rows,
            // Changes with `rows` and only then, so the page knows when to
            // go through them.
            "list": format!("{:x}", hasher.finish()),
        })
    }

    /// What `mochi ipc system-updates status` prints.
    pub fn status(&self, reboot: &[String], checking: bool, now: u64) -> String {
        let names = |packages: &mut dyn Iterator<Item = &Package>| {
            packages
                .map(|package| package.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        };
        let mut lines = Vec::new();
        match self.checked_at() {
            None => lines.push("not checked yet".to_owned()),
            Some(at) => {
                let split: Vec<String> = self
                    .updates()
                    .filter(|(.., source)| !source.packages.is_empty())
                    .map(|(_, title, source)| format!("{title} {}", source.packages.len()))
                    .collect();
                lines.push(match self.count() {
                    0 => "up to date".to_owned(),
                    1 => format!("1 update: {}", split.join(", ")),
                    count => format!("{count} updates: {}", split.join(", ")),
                });
                lines.push(format!("checked {}", ago(now.saturating_sub(at))));
            }
        }
        if checking {
            lines.push("checking now".into());
        }
        for reason in reboot {
            lines.push(format!("reboot needed: {reason}"));
        }
        if !self.rebuilds().is_empty() {
            lines.push(format!(
                "need a rebuild: {}",
                names(&mut self.rebuilds().iter())
            ));
        }
        if self.held().next().is_some() {
            lines.push(format!(
                "held back by IgnorePkg: {}",
                names(&mut self.held())
            ));
        }
        lines.extend(self.errors());
        lines.join("\n")
    }
}

fn ago(seconds: u64) -> String {
    match seconds {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", seconds / 60),
        3600..86_400 => format!("{} h ago", seconds / 3600),
        _ => format!("{} d ago", seconds / 86_400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packages::{Found, updates};

    fn found(lines: &str) -> Result<Found, String> {
        Ok(updates(lines))
    }

    fn saved() -> Saved {
        let mut saved = Saved::default();
        saved.take(
            vec![
                (
                    "repos",
                    found(
                        "bash 5.2-1 -> 5.3-1\nqt6-base 6.12.1-2 -> 6.12.2-1\nmesa 1-1 -> 2-1\n\
                         linux-cachyos 7.3.1-1 -> 7.4.0-2 [ignored]",
                    ),
                ),
                ("aur", found("quickemu 4.9.9-2 -> 4.9.10-1")),
                (
                    REBUILD,
                    Ok(Found {
                        packages: crate::packages::rebuilds("foreign\twepapered-git"),
                        held: Vec::new(),
                    }),
                ),
            ],
            1000,
        );
        saved
    }

    #[test]
    fn a_failed_check_keeps_the_last_result() {
        let mut saved = saved();
        saved.take(
            vec![("repos", Err("offline".into())), ("aur", found(""))],
            5000,
        );
        assert_eq!(saved.count(), 3);
        assert_eq!(saved.sources["repos"].checked_at, Some(1000));
        assert_eq!(saved.checked_at(), Some(1000));
        assert_eq!(saved.errors(), ["Repositories: offline"]);
        assert_eq!((saved.failures, saved.attempted_at), (1, 5000));
        // checkrebuild was uninstalled.
        assert!(saved.rebuilds().is_empty());
        saved.take(vec![("repos", found(""))], 6000);
        assert_eq!((saved.failures, saved.count()), (0, 0));
        assert!(saved.errors().is_empty());
    }

    #[test]
    fn an_update_takes_its_packages_off() {
        let mut saved = saved();
        let versions = [
            ("bash", "5.3-1"),
            ("qt6-base", "6.12.1-2"),
            ("quickemu", "4.9.9-2"),
            ("linux-cachyos", "7.4.0-2"),
        ];
        saved.prune(
            &versions
                .map(|(name, version)| (name.to_owned(), version.to_owned()))
                .into(),
        );
        // bash is updated, mesa and wepapered-git are removed.
        assert_eq!(saved.count(), 2);
        assert_eq!(saved.held().count(), 0);
        assert!(saved.rebuilds().is_empty());
    }

    #[test]
    fn lists_what_matters_first() {
        let saved = saved();
        let view = saved.view(&["linux-cachyos".into()]);
        let rows: Vec<(&str, &str)> = view["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| (row["key"].as_str().unwrap(), row["mark"].as_str().unwrap()))
            .collect();
        assert_eq!(
            rows,
            [
                ("rebuild/wepapered-git", ""),
                ("repos/mesa", "graphics"),
                ("repos/qt6-base", "mochi"),
                ("repos/bash", ""),
                ("aur/quickemu", ""),
                ("held/linux-cachyos", "kernel"),
            ]
        );
        assert_eq!(view["count"], 4);
        assert_eq!(view["held"], 1);
        assert_eq!(view["list"], saved.view(&["linux-cachyos".into()])["list"]);
        assert_ne!(view["list"], Saved::default().view(&[])["list"]);
    }

    #[test]
    fn prints_the_status() {
        assert_eq!(Saved::default().status(&[], false, 0), "not checked yet");
        assert_eq!(
            saved().status(&["linux was updated".into()], false, 1300),
            "4 updates: Repositories 3, AUR 1\n\
             checked 5 min ago\n\
             reboot needed: linux was updated\n\
             need a rebuild: wepapered-git\n\
             held back by IgnorePkg: linux-cachyos"
        );
    }

    #[test]
    fn survives_a_restart_and_a_broken_file() {
        let fake = crate::system::fake::Fake::new();
        let path = &fake.system.saved;
        assert_eq!(Saved::load(path), Saved::default());
        saved().save(path).unwrap();
        assert_eq!(Saved::load(path), saved());
        std::fs::write(path, "{\"attempted_at\": 1").unwrap();
        assert_eq!(Saved::load(path), Saved::default());
    }
}
