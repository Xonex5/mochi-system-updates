//! Whether the system needs a reboot, from facts that a finished update
//! leaves behind. Each reason must hold on its own: a false alarm here is
//! worse than a missed one.
//!
//! The kernel. On Arch and CachyOS, updating the running kernel's package
//! deletes `/usr/lib/modules/<running release>`, as each release has a
//! directory of its own. A hook like kernel-modules-hook keeps the
//! directory, so pacman's log is read too: it says when the package that
//! owns the running kernel changed version since the boot. Updating another
//! kernel, or reinstalling the same version, asks for nothing.
//!
//! The NVIDIA driver. The programs' half, nvidia-utils, refuses to work with
//! a loaded module of another version. That needs a reboot only when
//! nvidia-utils came after the boot: a mismatch from before it is a broken
//! install, and a reboot doesn't help.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::packages::installed;
use crate::system::System;

/// How much of the end of pacman's log to read: weeks of it, usually.
const LOG_TAIL: u64 = 4 * 1024 * 1024;

/// The installed kernel packages, which name themselves in `pkgbase`.
pub fn kernels(system: &System) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(&system.modules) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| std::fs::read_to_string(entry.path().join("pkgbase")).ok())
        .map(|name| name.trim().to_owned())
        .collect()
}

/// Why a reboot is needed, one sentence each; empty when it isn't.
pub fn reasons(system: &System) -> Vec<String> {
    let Some(boot) = boot(system) else {
        return Vec::new();
    };
    [kernel(system, boot), nvidia(system, boot)]
        .into_iter()
        .flatten()
        .collect()
}

/// When the system booted, in seconds since 1970.
fn boot(system: &System) -> Option<i64> {
    std::fs::read_to_string(system.proc.join("stat"))
        .ok()?
        .lines()
        .find_map(|line| line.strip_prefix("btime "))?
        .trim()
        .parse()
        .ok()
}

fn kernel(system: &System, boot: i64) -> Option<String> {
    let release = std::fs::read_to_string(system.proc.join("sys/kernel/osrelease")).ok()?;
    let release = release.trim();
    let log = tail(&system.pacman_log);
    let changes = changes(&log, boot);
    let directory = system.modules.join(release);
    if let Ok(name) = std::fs::read_to_string(directory.join("pkgbase")) {
        let name = name.trim();
        let (old, new) = changes.get(name).filter(|(old, new)| old != new)?;
        return Some(format!("{name} was updated from {old} to {new}"));
    }
    // A kernel built by hand has modules and no pkgbase.
    if directory.join("kernel").is_dir() {
        return None;
    }
    // Without any packaged kernel, this one's modules never were here, as in
    // a container.
    let kernels = kernels(system);
    if kernels.is_empty() {
        return None;
    }
    let plain = |text: &str| text.replace('-', ".");
    let replaced = kernels.iter().find_map(|name| {
        let (old, new) = changes.get(name.as_str()).filter(|(old, new)| old != new)?;
        plain(release)
            .starts_with(&plain(old))
            .then(|| format!("{name} was updated from {old} to {new}"))
    });
    Some(replaced.unwrap_or_else(|| {
        format!("The modules of the running kernel, {release}, are no longer installed")
    }))
}

fn nvidia(system: &System, boot: i64) -> Option<String> {
    let version = std::fs::read_to_string(system.proc.join("driver/nvidia/version")).ok()?;
    let loaded = loaded_driver(&version)?;
    installed(&system.pacman)
        .into_iter()
        // nvidia-utils, or a legacy branch like nvidia-580xx-utils.
        .filter(|(name, _)| {
            name.strip_prefix("nvidia-")
                .and_then(|rest| rest.strip_suffix("utils"))
                .is_some_and(|branch| branch.is_empty() || branch.ends_with("xx-"))
        })
        .find_map(|(name, version)| {
            let now = upstream(&version);
            let desc = system
                .pacman
                .join("local")
                .join(format!("{name}-{version}"))
                .join("desc");
            (now != loaded && installed_at(&desc)? > boot)
                .then(|| format!("{name} is now {now}, and the driver {loaded} is still loaded"))
        })
}

/// The version in `/proc/driver/nvidia/version`: the first number with a dot
/// in `NVRM version: NVIDIA UNIX Open Kernel Module for x86_64  615.78.08`.
fn loaded_driver(text: &str) -> Option<&str> {
    text.lines()
        .find(|line| line.starts_with("NVRM version:"))?
        .split_whitespace()
        .find(|word| word.contains('.') && word.chars().all(|c| c.is_ascii_digit() || c == '.'))
}

/// `1:615.78.08-2` without its epoch and its package release.
fn upstream(version: &str) -> &str {
    let version = version.split_once(':').map_or(version, |(_, rest)| rest);
    version.rsplit_once('-').map_or(version, |(rest, _)| rest)
}

/// `%INSTALLDATE%` in a package's `desc`.
fn installed_at(desc: &Path) -> Option<i64> {
    let text = std::fs::read_to_string(desc).ok()?;
    let mut lines = text.lines();
    lines.find(|line| *line == "%INSTALLDATE%")?;
    lines.next()?.trim().parse().ok()
}

/// The end of a log, from a whole line on. Empty when it can't be read.
fn tail(path: &Path) -> String {
    let read = || -> std::io::Result<String> {
        let mut file = std::fs::File::open(path)?;
        let start = file.metadata()?.len().saturating_sub(LOG_TAIL);
        file.seek(SeekFrom::Start(start))?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        let text = String::from_utf8_lossy(&bytes);
        Ok(match text.split_once('\n') {
            Some((_, rest)) if start > 0 => rest.to_owned(),
            _ => text.into_owned(),
        })
    };
    read().unwrap_or_default()
}

/// Each package's version at `since` and now, for those pacman's log says
/// changed after it. The two are the same after an update taken back.
fn changes(log: &str, since: i64) -> HashMap<&str, (&str, &str)> {
    let mut changes: HashMap<&str, (&str, &str)> = HashMap::new();
    for line in log.lines() {
        // [2026-12-16T13:13:04+0100] [ALPM] upgraded linux (1-1 -> 2-1)
        let Some((stamp, event)) = line
            .strip_prefix('[')
            .and_then(|line| line.split_once("] [ALPM] "))
        else {
            continue;
        };
        let Some((name, versions)) = event
            .strip_prefix("upgraded ")
            .or_else(|| event.strip_prefix("downgraded "))
            .and_then(|event| event.split_once(" ("))
        else {
            continue;
        };
        let Some((old, new)) = versions.trim_end_matches(')').split_once(" -> ") else {
            continue;
        };
        if seconds(stamp).is_none_or(|at| at <= since) {
            continue;
        }
        changes.entry(name).or_insert((old, new)).1 = new;
    }
    changes
}

/// `2026-12-16T13:13:04+0100` in seconds since 1970. pacman has written the
/// offset since 2019; a stamp without one is too old to matter.
fn seconds(stamp: &str) -> Option<i64> {
    let number = |range: std::ops::Range<usize>| stamp.get(range)?.parse::<i64>().ok();
    let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let (hour, minute, second) = (number(11..13)?, number(14..16)?, number(17..19)?);
    let sign = match stamp.get(19..20)? {
        "+" => 1,
        "-" => -1,
        _ => return None,
    };
    let offset = sign * (number(20..22)? * 60 + number(22..24)?) * 60;
    // Days since 1970, with the year counted from March so that the leap day
    // comes last.
    let (year, month) = if month > 2 {
        (year, month - 3)
    } else {
        (year - 1, month + 9)
    };
    let days =
        365 * year + year / 4 - year / 100 + year / 400 + (153 * month + 2) / 5 + day - 1 - 719_468;
    Some(days * 86_400 + hour * 3600 + minute * 60 + second - offset)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::fake::Fake;

    /// 2026-12-16T13:00:00+0100
    const BOOT: i64 = 1_797_422_400;

    #[test]
    fn reads_the_logs_times() {
        assert_eq!(seconds("1970-01-01T00:00:00+0000"), Some(0));
        assert_eq!(seconds("2026-12-16T13:00:00+0100"), Some(BOOT));
        assert_eq!(seconds("2024-02-29T23:59:59-0530"), Some(1_709_270_999));
        assert_eq!(seconds("2019-01-01 12:00"), None);
        assert_eq!(seconds(""), None);
    }

    #[test]
    fn follows_a_package_through_the_log() {
        let log = "\
[2026-12-16T12:59:00+0100] [ALPM] upgraded early (1-1 -> 2-1)
[2026-12-16T13:01:00+0100] [PACMAN] Running 'pacman -Syu'
[2026-12-16T13:02:00+0100] [ALPM] upgraded back (1-1 -> 2-1)
[2026-12-16T13:03:00+0100] [ALPM] downgraded back (2-1 -> 1-1)
[2026-12-16T13:04:00+0100] [ALPM] reinstalled same (1-1)
[2026-12-16T13:05:00+0100] [ALPM] upgraded twice (1-1 -> 2-1)
[2026-12-16T13:06:00+0100] [ALPM] upgraded twice (2-1 -> 3-1)
";
        let changes = changes(log, BOOT);
        assert_eq!(changes.len(), 2);
        assert_eq!(changes["back"], ("1-1", "1-1"));
        assert_eq!(changes["twice"], ("1-1", "3-1"));
    }

    fn cachyos() -> Fake {
        let fake = Fake::new();
        fake.boot(BOOT, "7.3.1-1-cachyos");
        fake.file("modules/7.3.1-1-cachyos/pkgbase", "linux-cachyos\n");
        fake.file(
            "modules/6.18.55-2-cachyos-lts/pkgbase",
            "linux-cachyos-lts\n",
        );
        // Headers of a kernel that isn't installed leave a directory too.
        fake.file("modules/7.3.8-arch1-1/build/Makefile", "");
        fake
    }

    #[test]
    fn a_fresh_boot_asks_for_nothing() {
        let fake = cachyos();
        assert!(reasons(&fake.system).is_empty());
        // The other kernel, and the running one reinstalled.
        fake.file(
            "pacman.log",
            "[2026-12-16T14:00:00+0100] [ALPM] upgraded linux-cachyos-lts (6.18.54-1 -> 6.18.55-2)\n\
             [2026-12-16T14:00:00+0100] [ALPM] reinstalled linux-cachyos (7.3.1-1)\n\
             [2026-12-16T12:00:00+0100] [ALPM] upgraded linux-cachyos (7.3.0-1 -> 7.3.1-1)\n",
        );
        assert!(reasons(&fake.system).is_empty());
    }

    #[test]
    fn the_running_kernel_replaced() {
        let fake = cachyos();
        std::fs::remove_dir_all(fake.system.modules.join("7.3.1-1-cachyos")).unwrap();
        assert_eq!(
            reasons(&fake.system),
            ["The modules of the running kernel, 7.3.1-1-cachyos, are no longer installed"]
        );
        fake.file("modules/7.4.0-2-cachyos/pkgbase", "linux-cachyos\n");
        fake.file(
            "pacman.log",
            "[2026-12-16T14:00:00+0100] [ALPM] upgraded linux-cachyos (7.3.1-1 -> 7.4.0-2)\n",
        );
        let updated = ["linux-cachyos was updated from 7.3.1-1 to 7.4.0-2"];
        assert_eq!(reasons(&fake.system), updated);
        // DKMS or the headers can leave the directory without the kernel.
        fake.file("modules/7.3.1-1-cachyos/updates/dkms/a.ko", "");
        assert_eq!(reasons(&fake.system), updated);
        // A hook that keeps the modules.
        fake.file("modules/7.3.1-1-cachyos/pkgbase", "linux-cachyos\n");
        assert_eq!(reasons(&fake.system), updated);
    }

    #[test]
    fn a_kernel_pacman_doesnt_know_asks_for_nothing() {
        let fake = cachyos();
        fake.boot(BOOT, "7.5.0-mine");
        fake.file("modules/7.5.0-mine/kernel/fs/a.ko", "");
        assert!(reasons(&fake.system).is_empty());
        // No packaged kernel at all, as in a container.
        let container = Fake::new();
        container.boot(BOOT, "7.3.1-1-cachyos");
        assert!(reasons(&container.system).is_empty());
    }

    #[test]
    fn a_driver_update_since_the_boot() {
        let fake = cachyos();
        fake.file(
            "proc/driver/nvidia/version",
            "NVRM version: NVIDIA UNIX Open Kernel Module for x86_64  615.78.08  Release Build  (notroot@)  Sat Oct 31\nGCC version:\n",
        );
        let desc = |version: &str, at: i64| {
            let _ = std::fs::remove_dir_all(fake.system.pacman.join("local"));
            fake.file(
                &format!("pacman/local/nvidia-utils-{version}/desc"),
                &format!("%NAME%\nnvidia-utils\n\n%INSTALLDATE%\n{at}\n"),
            );
        };
        // The same version, reinstalled or as a new package release.
        desc("615.78.08-3", BOOT + 60);
        assert!(reasons(&fake.system).is_empty());
        // Another version from before the boot: rebooting changes nothing.
        desc("620.85.02-2", BOOT - 60);
        assert!(reasons(&fake.system).is_empty());
        desc("620.85.02-2", BOOT + 60);
        assert_eq!(
            reasons(&fake.system),
            ["nvidia-utils is now 620.85.02, and the driver 615.78.08 is still loaded"]
        );
    }

    #[test]
    fn reads_the_loaded_driver() {
        assert_eq!(
            loaded_driver("NVRM version: NVIDIA UNIX x86_64 Kernel Module  550.54.14  Thu Feb 22"),
            Some("550.54.14")
        );
        assert_eq!(loaded_driver("something else"), None);
        assert_eq!(upstream("1:615.78.08-2"), "615.78.08");
    }
}
