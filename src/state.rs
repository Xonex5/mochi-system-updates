//! The last result: kept in a file across restarts, and shaped for the views.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use mochi_sdk::{Value, json};
use serde::{Deserialize, Serialize};

use crate::check::{REBUILD, Results, SOURCES};
use crate::packages::{Break, Package, Plan, mark};

/// What a source last had. A check that fails leaves the packages and their
/// time, and says why in `error`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Source {
    pub packages: Vec<Package>,
    pub held: Vec<Package>,
    /// For the repositories: whether their upgrade goes through.
    pub plan: Plan,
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
                        plan: found.plan,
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
            let before = source.packages.len();
            source.packages.retain(waits);
            source.held.retain(waits);
            // It was about another upgrade.
            if source.packages.len() < before {
                source.plan = Plan::default();
            }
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

    /// The packages to install along with the upgrade, so it goes through.
    pub fn with(&self) -> &[String] {
        self.sources
            .get("repos")
            .map_or(&[], |repos| &repos.plan.with)
    }

    /// Why the upgrade needs those, or why it's blocked: a sentence for each
    /// package it would break.
    fn breaks(&self) -> Vec<String> {
        self.sources
            .get("repos")
            .into_iter()
            .flat_map(|repos| &repos.plan.breaks)
            .map(reason)
            .collect()
    }

    /// What the page says of the packages the upgrade would break, or nothing.
    /// `own` is for an upgrade command of the user's, which stays as it is.
    pub fn plan(&self, own: bool) -> Value {
        let mut reasons = self.breaks();
        if reasons.is_empty() {
            return Value::Null;
        }
        let with = self.with().join(", ");
        let blocked = with.is_empty();
        let title = if blocked {
            let name = self.sources["repos"].plan.breaks[0].name.as_str();
            reasons.push(match reasons.len() {
                1 => format!("It goes through once {name} is updated or removed"),
                _ => "It goes through once these packages are updated or removed".to_owned(),
            });
            "The upgrade is blocked for now".to_owned()
        } else if own {
            format!("Add {with} to your upgrade command")
        } else {
            format!("Update also installs {with}")
        };
        json!({
            "title": title,
            // Whether the button runs into it.
            "stops": blocked || own,
            "reasons": reasons,
        })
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

    /// When the results are from, in a few words, or nothing before the
    /// first.
    pub fn checked(&self, now: u64) -> Option<String> {
        Some(ago(now.saturating_sub(self.checked_at()?)))
    }

    /// `Repositories 372 · AUR 5`, or why there is nothing to count: the
    /// card's second line.
    fn summary(&self) -> String {
        let split: Vec<String> = self
            .updates()
            .filter(|(.., source)| !source.packages.is_empty())
            .map(|(_, title, source)| format!("{title} {}", source.packages.len()))
            .collect();
        let text = if split.is_empty() {
            self.errors().into_iter().next().unwrap_or_default()
        } else {
            split.join(" · ")
        };
        head(&text, SUMMARY)
    }

    /// The part of the published state that follows from the results.
    pub fn view(&self, kernels: &[String], now: u64) -> Value {
        let mut groups = Vec::new();
        let mut lines = 0;
        let mut list = |id: &str, title: &str, marks: bool, packages: Vec<&Package>| {
            if packages.is_empty() {
                return;
            }
            lines += packages.len() + 1;
            let title = format!("{title} · {}", packages.len());
            groups.push(group(id, &title, packages, |package| {
                marks.then(|| mark(&package.name, kernels)).flatten()
            }));
        };
        list(
            REBUILD,
            "Need a rebuild",
            false,
            self.rebuilds().iter().collect(),
        );
        for (id, title, source) in self.updates() {
            let flatpak = id == "flatpak";
            let title = if flatpak {
                "Flatpak · updated by flatpak update"
            } else {
                title
            };
            list(id, title, !flatpak, source.packages.iter().collect());
        }
        list(
            "held",
            "Held back by IgnorePkg, not counted",
            true,
            self.held().collect(),
        );
        json!({
            "count": self.count(),
            "checked_at": self.checked_at(),
            "checked": self.checked(now),
            "sources": self
                .updates()
                .map(|(id, title, source)| json!({
                    "id": id,
                    "title": title,
                    "count": source.packages.len(),
                }))
                .collect::<Vec<_>>(),
            "summary": self.summary(),
            "rebuild": self.rebuilds().len(),
            "held": self.held().count(),
            "errors": self.errors(),
            "groups": groups,
            // The packages and the groups' titles: how tall the list is.
            "lines": lines,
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
        let breaks = self.breaks().join("; ");
        if !self.with().is_empty() {
            let with = self.with().join(", ");
            lines.push(format!("the upgrade also installs {with}: {breaks}"));
        } else if !breaks.is_empty() {
            lines.push(format!("the upgrade is blocked: {breaks}"));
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

/// The longest name, versions and second line of the card, in characters.
/// The views can't cut a text themselves.
const NAME: usize = 48;
const VERSIONS: usize = 60;
const SUMMARY: usize = 42;

/// The packages of one title, the kernel, the driver and Mochi first,
/// then by name.
///
/// Those with a mark are a row each. The others are two texts, the names and
/// the versions, a line each with an empty one in between. A view draws
/// every row it has on every frame, and copies the state for each value it
/// reads: 400 packages as rows take 16 ms a frame, and as texts 2 ms.
fn group<'a>(
    id: &str,
    title: &str,
    packages: Vec<&'a Package>,
    mark: impl Fn(&Package) -> Option<&'a str>,
) -> Value {
    let mut packages: Vec<(Option<&str>, &Package)> = packages
        .into_iter()
        .map(|package| (mark(package), package))
        .collect();
    packages.sort_by_cached_key(|(mark, package)| {
        let rank = match mark {
            Some("kernel") => 0,
            Some("graphics") => 1,
            Some(_) => 2,
            None => 3,
        };
        (rank, package.name.to_lowercase(), package.id.clone())
    });
    let mut marked = Vec::new();
    let (mut names, mut changes) = (Vec::new(), Vec::new());
    for (mark, package) in packages {
        let name = head(&package.name, NAME);
        // A rebuild has no version to change to.
        let change = if id == REBUILD {
            String::new()
        } else {
            tail(&change(package), VERSIONS)
        };
        match mark {
            Some(mark) => marked.push(json!({ "name": name, "change": change, "mark": mark })),
            None => {
                names.push(name);
                changes.push(change);
            }
        }
    }
    json!({
        "id": id,
        "title": title,
        "marked": marked,
        "names": names.join("\n\n"),
        "changes": changes.join("\n\n"),
    })
}

/// `pinta needs dotnet-runtime-10.0, which dotnet-runtime 11.0.1-2 doesn't
/// have`.
fn reason(broken: &Break) -> String {
    let Break { name, needs, cause } = broken;
    match cause {
        Some(cause) => format!("{name} needs {needs}, which {cause} doesn't have"),
        None => format!("{name} needs {needs}, which the upgrade removes"),
    }
}

/// `1.0-1 → 1.1-1`. Flatpak runtimes often have no version, or get a new
/// build of the same one.
fn change(package: &Package) -> String {
    match (package.old.as_deref(), package.new.as_deref()) {
        (_, None | Some("")) => "new build".to_owned(),
        (Some(old), Some(new)) if old == new => format!("{new}, new build"),
        (None | Some(""), Some(new)) => new.to_owned(),
        (Some(old), Some(new)) => format!("{old} → {new}"),
    }
}

/// `text` in at most `longest` characters, its end cut off.
fn head(text: &str, longest: usize) -> String {
    if text.chars().count() <= longest {
        return text.to_owned();
    }
    let cut: String = text.chars().take(longest - 1).collect();
    format!("{}…", cut.trim_end())
}

/// `text` in at most `longest` characters, its start cut off.
fn tail(text: &str, longest: usize) -> String {
    match text.chars().count().checked_sub(longest) {
        None | Some(0) => text.to_owned(),
        Some(over) => format!("…{}", text.chars().skip(over + 1).collect::<String>()),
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
                        "bash 5.2-1 -> 5.3-1\nmochi 0.5.0-1 -> 0.5.1-1\nmesa 1-1 -> 2-1\n\
                         linux-cachyos 7.3.1-1 -> 7.4.0-2 [ignored]",
                    ),
                ),
                ("aur", found("quickemu 4.9.9-2 -> 4.9.10-1")),
                (
                    REBUILD,
                    Ok(Found {
                        packages: crate::packages::rebuilds("foreign\twepapered-git"),
                        ..Found::default()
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
            ("mochi", "0.5.0-1"),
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
        let view = saved.view(&["linux-cachyos".into()], 1300);
        assert_eq!(
            view["groups"],
            json!([
                {
                    "id": "rebuild",
                    "title": "Need a rebuild · 1",
                    "marked": [],
                    "names": "wepapered-git",
                    "changes": "",
                },
                {
                    "id": "repos",
                    "title": "Repositories · 3",
                    "marked": [
                        { "name": "mesa", "change": "1-1 → 2-1", "mark": "graphics" },
                        { "name": "mochi", "change": "0.5.0-1 → 0.5.1-1", "mark": "mochi" },
                    ],
                    "names": "bash",
                    "changes": "5.2-1 → 5.3-1",
                },
                {
                    "id": "aur",
                    "title": "AUR · 1",
                    "marked": [],
                    "names": "quickemu",
                    "changes": "4.9.9-2 → 4.9.10-1",
                },
                {
                    "id": "held",
                    "title": "Held back by IgnorePkg, not counted · 1",
                    "marked": [
                        { "name": "linux-cachyos", "change": "7.3.1-1 → 7.4.0-2", "mark": "kernel" },
                    ],
                    "names": "",
                    "changes": "",
                },
            ])
        );
        assert_eq!(view["lines"], 6 + 4);
        assert_eq!(view["count"], 4);
        assert_eq!(view["held"], 1);
        assert_eq!(view["checked"], "5 min ago");
        assert_eq!(view["summary"], "Repositories 3 · AUR 1");
        let nothing = Saved::default().view(&[], 1300);
        assert_eq!(
            (&nothing["checked"], &nothing["lines"], &nothing["summary"]),
            (&Value::Null, &json!(0), &json!(""))
        );
    }

    #[test]
    fn a_name_and_its_versions_are_on_the_same_line() {
        let names: Vec<String> = (0..400).map(|number| format!("p{number:03}")).collect();
        let lines: String = names
            .iter()
            .map(|name| format!("{name} 1-1 -> {name}-1\n"))
            .collect();
        let mut saved = Saved::default();
        saved.take(vec![("repos", found(&lines))], 1000);
        let view = saved.view(&[], 1000);
        let text = |key: &str| view["groups"][0][key].as_str().unwrap().to_owned();
        assert_eq!(text("names"), names.join("\n\n"));
        assert_eq!(
            text("changes"),
            names
                .iter()
                .map(|name| format!("1-1 → {name}-1"))
                .collect::<Vec<_>>()
                .join("\n\n")
        );
        assert_eq!(view["lines"], 401);
    }

    #[test]
    fn says_what_changes() {
        let text = |old: Option<&str>, new: Option<&str>| {
            change(&Package {
                id: "a".into(),
                name: "a".into(),
                old: old.map(str::to_owned),
                new: new.map(str::to_owned),
            })
        };
        assert_eq!(text(Some("1-1"), Some("2-1")), "1-1 → 2-1");
        assert_eq!(text(None, Some("2-1")), "2-1");
        assert_eq!(text(Some("2-1"), Some("2-1")), "2-1, new build");
        assert_eq!(text(Some("2-1"), None), "new build");
        assert_eq!(text(None, None), "new build");
    }

    #[test]
    fn cuts_long_texts() {
        assert_eq!(
            (head("abcd", 4), tail("abcd", 4)),
            ("abcd".into(), "abcd".into())
        );
        assert_eq!(
            (head("abc de", 5), tail("abcdé", 4)),
            ("abc…".into(), "…cdé".into())
        );
        let mut saved = Saved::default();
        saved.take(
            vec![(
                "repos",
                Err("couldn't fetch the databases, offline or a mirror is down".into()),
            )],
            1000,
        );
        assert_eq!(
            saved.view(&[], 1000)["summary"],
            "Repositories: couldn't fetch the database…"
        );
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
    fn says_what_the_upgrade_breaks_until_it_ran() {
        let broken = |name: &str, cause: Option<&str>| Break {
            name: name.into(),
            needs: "runtime-10".into(),
            cause: cause.map(str::to_owned),
        };
        let mut repos = found("runtime 10-1 -> 11-1\nbash 5.2-1 -> 5.3-1").unwrap();
        repos.plan = Plan {
            breaks: vec![broken("paint", Some("runtime 11-1")), broken("b", None)],
            with: vec!["runtime-10".into()],
        };
        let mut saved = Saved::default();
        saved.take(vec![("repos", Ok(repos))], 1000);
        let plan = saved.plan(false);
        assert_eq!(plan["title"], "Update also installs runtime-10");
        assert_eq!(
            (&plan["stops"], plan["reasons"].as_array().unwrap().len()),
            (&json!(false), 2)
        );
        let plan = saved.plan(true);
        assert_eq!(plan["title"], "Add runtime-10 to your upgrade command");
        assert_eq!(plan["stops"], true);
        let reasons = "paint needs runtime-10, which runtime 11-1 doesn't have; \
                       b needs runtime-10, which the upgrade removes";
        let line = |saved: &Saved| {
            let status = saved.status(&[], false, 1000);
            status.lines().nth(2).map(str::to_owned)
        };
        assert_eq!(
            line(&saved),
            Some(format!("the upgrade also installs runtime-10: {reasons}"))
        );
        saved.sources.get_mut("repos").unwrap().plan.with.clear();
        assert_eq!(
            line(&saved),
            Some(format!("the upgrade is blocked: {reasons}"))
        );
        // A check that fails leaves it, like the packages.
        saved.take(vec![("repos", Err("offline".into()))], 2000);
        let plan = saved.plan(false);
        assert_eq!(plan["title"], "The upgrade is blocked for now");
        assert_eq!(
            plan["reasons"][2],
            "It goes through once these packages are updated or removed"
        );
        saved.prune(&HashMap::from([
            ("runtime".to_owned(), "11-1".to_owned()),
            ("bash".to_owned(), "5.2-1".to_owned()),
        ]));
        assert_eq!(saved.plan(false), Value::Null);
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
