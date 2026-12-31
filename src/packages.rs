//! The packages: reading what the package managers print, and the local
//! pacman database.

use std::collections::HashMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// One package waiting for an update, or for a rebuild.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Package {
    /// Names it within its source: the package's name, or a Flatpak ref.
    pub id: String,
    pub name: String,
    pub old: Option<String>,
    pub new: Option<String>,
}

/// What one source has: the packages to update, those `IgnorePkg` keeps
/// back, and what stands in the way of the upgrade.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Found {
    pub packages: Vec<Package>,
    pub held: Vec<Package>,
    pub plan: Plan,
}

/// Whether the upgrade goes through. pacman refuses all of it when one new
/// package would leave an installed one without something it needs.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Plan {
    /// What breaks. Empty when nothing does.
    pub breaks: Vec<Break>,
    /// The packages to install along with the upgrade, with which it goes
    /// through. Empty with something in `breaks`, it's blocked.
    pub with: Vec<String>,
}

/// `name` needs `needs`, which `cause` takes away.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Break {
    pub name: String,
    pub needs: String,
    /// `dotnet-runtime 11.0.1-2` when its new version doesn't have it any
    /// more, or nothing when the upgrade removes it.
    pub cause: Option<String>,
}

/// Reads the lines pacman refuses an upgrade with:
/// `:: installing a (2-1) breaks dependency 'a-1' required by b`, and
/// `:: removing a breaks dependency 'a' required by b`.
pub fn breaks(output: &str) -> Vec<Break> {
    let mut found = Vec::new();
    for line in output.lines() {
        let read = || {
            let (cause, rest) = line
                .trim()
                .strip_prefix(":: ")?
                .split_once(" breaks dependency '")?;
            let (needs, name) = rest.split_once("' required by ")?;
            Some(Break {
                name: name.trim().to_owned(),
                needs: needs.to_owned(),
                cause: cause
                    .strip_prefix("installing ")
                    .map(|cause| cause.replace(['(', ')'], "")),
            })
        };
        if let Some(broken) = read()
            && !found.contains(&broken)
        {
            found.push(broken);
        }
    }
    found
}

/// Reads `name 1.0-1 -> 1.1-1` lines, as `checkupdates`, `pacman -Qu`,
/// `paru -Qua` and `yay -Qua` print them. pacman and the helpers add
/// `[ignored]` to what `IgnorePkg` keeps back; yay adds an age too.
pub fn updates(output: &str) -> Found {
    let mut found = Found::default();
    for line in output.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        let [name, old, "->", new, rest @ ..] = words.as_slice() else {
            continue;
        };
        let package = Package {
            id: (*name).to_owned(),
            name: (*name).to_owned(),
            old: Some((*old).to_owned()),
            new: Some((*new).to_owned()),
        };
        if rest.contains(&"[ignored]") {
            found.held.push(package);
        } else {
            found.packages.push(package);
        }
    }
    found
}

/// Whether `text` is a package's name and nothing else, so it can go in a
/// command as it is.
pub fn is_name(text: &str) -> bool {
    text.starts_with(|first: char| first.is_ascii_alphanumeric())
        && text
            .chars()
            .all(|letter| letter.is_ascii_alphanumeric() || "@._+-".contains(letter))
}

/// Reads `flatpak remote-ls --updates --columns=ref,name,version`, with the
/// versions installed from `flatpak list --columns=ref,version`. Runtimes
/// often have no version, or a new build of the same one.
pub fn flatpaks(updates: &str, installed: &str) -> Vec<Package> {
    let some = |text: Option<&str>| {
        text.map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    let versions: HashMap<&str, &str> = installed
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .collect();
    let mut packages: Vec<Package> = Vec::new();
    for line in updates.lines() {
        let mut columns = line.split('\t');
        let Some(id) = some(columns.next()) else {
            continue;
        };
        // The same ref from two installations is one line.
        if packages.iter().any(|package| package.id == id) {
            continue;
        }
        let name = some(columns.next()).unwrap_or_else(|| id.clone());
        let new = some(columns.next());
        // `flatpak list` leaves out the `app/` or `runtime/` in front.
        let bare = id
            .strip_prefix("app/")
            .or_else(|| id.strip_prefix("runtime/"))
            .unwrap_or(&id);
        packages.push(Package {
            old: some(versions.get(bare).copied()),
            id,
            name,
            new,
        });
    }
    packages
}

/// Reads `checkrebuild`: `<repo>\t<package>` lines.
pub fn rebuilds(output: &str) -> Vec<Package> {
    output
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .map(|(_, name)| name.trim())
        .filter(|name| !name.is_empty())
        .map(|name| Package {
            id: name.to_owned(),
            name: name.to_owned(),
            old: None,
            new: None,
        })
        .collect()
}

/// The installed packages and their versions, from the names of the
/// directories in pacman's local database: `linux-cachyos-7.3.1-1`.
pub fn installed(pacman: &Path) -> HashMap<String, String> {
    let Ok(entries) = std::fs::read_dir(pacman.join("local")) else {
        return HashMap::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let directory = entry.file_name().into_string().ok()?;
            let (rest, release) = directory.rsplit_once('-')?;
            let (name, version) = rest.rsplit_once('-')?;
            Some((name.to_owned(), format!("{version}-{release}")))
        })
        .collect()
}

/// What makes a package worth looking at before updating: `kernel`,
/// `graphics` or `mochi`. `kernels` are the installed kernel packages.
pub fn mark(name: &str, kernels: &[String]) -> Option<&'static str> {
    let bare = name.strip_prefix("lib32-").unwrap_or(name);
    if kernels
        .iter()
        .any(|kernel| name == kernel || name.strip_suffix("-headers") == Some(kernel))
    {
        return Some("kernel");
    }
    if bare.starts_with("linux-firmware") {
        return None;
    }
    let driver = ["mesa", "vulkan-", "amdvlk", "egl-wayland", "xf86-video-"]
        .iter()
        .any(|driver| bare.starts_with(driver));
    if (driver && !bare.starts_with("vulkan-tools") && !bare.starts_with("vulkan-headers"))
        || bare.contains("nvidia")
    {
        return Some("graphics");
    }
    ["mochi", "mochi-git", "mochi-bin"]
        .contains(&bare)
        .then_some("mochi")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_updates_and_sets_ignored_ones_apart() {
        let found = updates(
            "android-tools 37.0.1-1.1 -> 37.0.1-3.1\n\
             quickemu 4.9.9-2 -> 4.9.10-1 [6d5h]\n\
             linux-cachyos 7.3.1-1 -> 7.4.0-2 [ignored]\n\
             :: a line that isn't one\n\n",
        );
        assert_eq!(found.packages.len(), 2);
        assert_eq!(found.packages[1].name, "quickemu");
        assert_eq!(found.packages[1].new.as_deref(), Some("4.9.10-1"));
        assert_eq!(found.held.len(), 1);
        assert_eq!(found.held[0].old.as_deref(), Some("7.3.1-1"));
        assert_eq!(updates(""), Found::default());
    }

    #[test]
    fn reads_what_an_upgrade_breaks() {
        let line = ":: installing dotnet-runtime (11.0.1.sdk101-2) breaks dependency \
                    'dotnet-runtime-10.0' required by pinta";
        let found = breaks(&format!(
            "{line}\n{line}\n:: removing old breaks dependency 'old>=2' required by b\n\
             error: failed to prepare transaction (could not satisfy dependencies)\n"
        ));
        let broken = |name: &str, needs: &str, cause: Option<&str>| Break {
            name: name.into(),
            needs: needs.into(),
            cause: cause.map(str::to_owned),
        };
        assert_eq!(
            found,
            [
                broken(
                    "pinta",
                    "dotnet-runtime-10.0",
                    Some("dotnet-runtime 11.0.1.sdk101-2")
                ),
                broken("b", "old>=2", None),
            ]
        );
        assert_eq!(breaks(":: Replace a with extra/b? [Y/n]\n"), []);
        assert!(is_name("dotnet-runtime-10.0") && is_name("libc++"));
        for text in ["", "-Rdd", "a=1", "a>=2", "a b", "a;b", "$(a)"] {
            assert!(!is_name(text), "{text}");
        }
    }

    #[test]
    fn reads_flatpaks_with_the_installed_version() {
        let packages = flatpaks(
            "app/org.vinegarhq.Sober/x86_64/stable\tSober\t1.8.0\n\
             app/org.vinegarhq.Sober/x86_64/stable\tSober\t1.8.0\n\
             runtime/org.kde.Platform/x86_64/6.11\tKDE Application Platform\t\n",
            "org.vinegarhq.Sober/x86_64/stable\t1.7.0\norg.kde.Platform/x86_64/6.11\t\n",
        );
        assert_eq!(packages.len(), 2);
        assert_eq!(packages[0].old.as_deref(), Some("1.7.0"));
        assert_eq!(packages[0].new.as_deref(), Some("1.8.0"));
        assert_eq!(packages[1].name, "KDE Application Platform");
        assert_eq!((&packages[1].old, &packages[1].new), (&None, &None));
    }

    #[test]
    fn reads_rebuilds() {
        let packages = rebuilds("foreign\twepapered-git\nnoise\n");
        assert_eq!(packages.len(), 1);
        assert_eq!(packages[0].name, "wepapered-git");
    }

    #[test]
    fn marks_the_kernel_the_driver_and_mochi() {
        let kernels = ["linux-cachyos".to_owned(), "linux-cachyos-lts".to_owned()];
        let marked = |name| mark(name, &kernels);
        assert_eq!(marked("linux-cachyos"), Some("kernel"));
        assert_eq!(marked("linux-cachyos-lts-headers"), Some("kernel"));
        assert_eq!(marked("linux-cachyos-nvidia-open"), Some("graphics"));
        assert_eq!(marked("lib32-nvidia-utils"), Some("graphics"));
        assert_eq!(marked("vulkan-radeon"), Some("graphics"));
        assert_eq!(marked("vulkan-tools"), None);
        assert_eq!(marked("mochi"), Some("mochi"));
        assert_eq!(marked("mochi-git"), Some("mochi"));
        assert_eq!(marked("mochi-theme-other"), None);
        // Mochi ran on Quickshell and Qt up to 0.4.8.
        for name in [
            "quickshell",
            "qt6-base",
            "linux-headers",
            "linux-firmware-nvidia",
            "bash",
        ] {
            assert_eq!(marked(name), None, "{name}");
        }
    }
}
