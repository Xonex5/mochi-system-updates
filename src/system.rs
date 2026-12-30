//! Where everything is on this machine, in one place so the tests can point
//! it at a directory of their own.

use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct System {
    /// The directories programs are looked up in.
    pub path: Vec<PathBuf>,
    /// pacman's database, `/var/lib/pacman`.
    pub pacman: PathBuf,
    pub pacman_log: PathBuf,
    /// `/usr/lib/modules`.
    pub modules: PathBuf,
    pub proc: PathBuf,
    /// The last result, kept across restarts.
    pub saved: PathBuf,
    /// The copy of the repositories' databases `checkupdates` refreshes.
    pub databases: PathBuf,
    /// `$TERMINAL`.
    pub terminal: Option<String>,
    /// How long after the start the first check runs, once the session has
    /// settled and the network is up.
    pub first: Duration,
    /// How long pacman must be done before its changes are read: a helper
    /// runs it several times.
    pub settle: Duration,
    /// How often to see whether the page's "Checked 5 min ago" still holds.
    pub tick: Duration,
}

impl System {
    pub fn here() -> Self {
        let variable = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
        let home = PathBuf::from(variable("HOME").unwrap_or_else(|| "/nonexistent".into()));
        let base = |name: &str, default: &str| {
            variable(name).map_or_else(|| home.join(default), PathBuf::from)
        };
        Self {
            path: variable("PATH")
                .map(|path| std::env::split_paths(&path).collect())
                .unwrap_or_default(),
            pacman: "/var/lib/pacman".into(),
            pacman_log: "/var/log/pacman.log".into(),
            modules: "/usr/lib/modules".into(),
            proc: "/proc".into(),
            saved: base("XDG_STATE_HOME", ".local/state").join("mochi/system-updates.json"),
            databases: base("XDG_CACHE_HOME", ".cache").join("mochi/system-updates"),
            terminal: variable("TERMINAL").and_then(|value| value.into_string().ok()),
            first: Duration::from_secs(3 * 60),
            settle: Duration::from_secs(10),
            tick: Duration::from_secs(60),
        }
    }

    /// The program's file, when it's installed.
    pub fn find(&self, program: &str) -> Option<PathBuf> {
        if program.contains('/') {
            return Some(PathBuf::from(program)).filter(|path| path.is_file());
        }
        self.path
            .iter()
            .map(|directory| directory.join(program))
            .find(|path| path.is_file())
    }

    /// pacman's lock, there while it runs.
    pub fn lock(&self) -> PathBuf {
        self.pacman.join("db.lck")
    }

    /// When a package was last installed or removed, in nanoseconds since
    /// 1970: each one adds or removes a directory of the local database.
    pub fn changed(&self) -> Option<u64> {
        nanoseconds(&self.pacman.join("local"))
    }
}

/// When `path` was last modified, in nanoseconds since 1970.
fn nanoseconds(path: &Path) -> Option<u64> {
    let modified = std::fs::metadata(path).ok()?.modified().ok()?;
    let since = modified.duration_since(std::time::UNIX_EPOCH).ok()?;
    u64::try_from(since.as_nanos()).ok()
}

/// Now, in seconds since 1970.
pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

#[cfg(test)]
pub mod fake {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    /// A machine in a temporary directory, removed with it.
    pub struct Fake {
        pub root: PathBuf,
        pub system: System,
    }

    impl Fake {
        pub fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let root = std::env::temp_dir().join(format!(
                "system-updates-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            for directory in ["bin", "pacman/local", "modules", "proc"] {
                std::fs::create_dir_all(root.join(directory)).unwrap();
            }
            let system = System {
                path: vec![root.join("bin")],
                pacman: root.join("pacman"),
                pacman_log: root.join("pacman.log"),
                modules: root.join("modules"),
                proc: root.join("proc"),
                saved: root.join("state/mochi/system-updates.json"),
                databases: root.join("cache/system-updates"),
                terminal: None,
                first: Duration::ZERO,
                settle: Duration::from_millis(50),
                tick: Duration::from_millis(100),
            };
            Self { root, system }
        }

        pub fn file(&self, path: &str, text: &str) {
            let path = self.root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }

        /// A program that runs `script`. Another process writes the file: a
        /// test running beside this one could fork while it's open here, and
        /// starting it would fail with "text file busy".
        pub fn program(&self, name: &str, script: &str) {
            let status = std::process::Command::new("/bin/sh")
                .args([
                    "-c",
                    r#"printf '#!/bin/sh\n%s\n' "$1" > "$2" && chmod +x "$2""#,
                ])
                .args(["sh", script])
                .arg(self.root.join("bin").join(name))
                .status()
                .unwrap();
            assert!(status.success());
        }

        pub fn boot(&self, at: i64, release: &str) {
            self.file("proc/stat", &format!("cpu 1 2 3\nbtime {at}\n"));
            self.file("proc/sys/kernel/osrelease", &format!("{release}\n"));
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }
}
