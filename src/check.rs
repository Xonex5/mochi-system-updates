//! One check: every source asked once, all read-only and none of them as
//! root. `checkupdates` refreshes a copy of the databases of its own, so
//! `/var/lib/pacman` never holds newer databases than the packages.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::process::Command;

use crate::packages::{self, Found};
use crate::system::System;

/// Where packages come from, in the order the page lists them: an id and
/// what it's called.
pub const SOURCES: [(&str, &str); 4] = [
    ("repos", "Repositories"),
    ("aur", "AUR"),
    ("flatpak", "Flatpak"),
    (REBUILD, "Need a rebuild"),
];
/// The source whose packages aren't updates.
pub const REBUILD: &str = "rebuild";

/// How long a download may take, over a slow line.
const NETWORK: Duration = Duration::from_secs(3 * 60);
/// `checkrebuild` runs `ldd` on every program of the AUR packages.
const SCAN: Duration = Duration::from_secs(5 * 60);

/// What each source gave, by id. A source whose program isn't installed is
/// left out.
pub type Results = Vec<(&'static str, Result<Found, String>)>;

pub async fn check(system: &System) -> Results {
    let (repos, aur, flatpak) = tokio::join!(repos(system), aur(system), flatpak(system));
    // After the network ones: it keeps every core busy for a moment.
    let rebuild = rebuild(system).await;
    [Some(repos), aur, flatpak, rebuild]
        .into_iter()
        .zip(SOURCES)
        .filter_map(|(result, (id, _))| Some((id, result?)))
        .collect()
}

async fn repos(system: &System) -> Result<Found, String> {
    let Some(program) = system.find("checkupdates") else {
        return Err("checkupdates isn't installed: install pacman-contrib".into());
    };
    // A check that was killed leaves its lock on this copy, and no other
    // program uses it. This isn't pacman's own lock.
    let _ = std::fs::remove_file(system.databases.join("db.lck"));
    let mut command = Command::new(program);
    command
        .arg("--nocolor")
        .env("CHECKUPDATES_DB", &system.databases);
    let output = run(command, NETWORK).await?;
    let mut found = match output.code {
        Some(0) => packages::updates(&output.printed),
        // Nothing to update.
        Some(2) => Found::default(),
        _ => return Err(explain(&output)),
    };
    // checkupdates leaves out what IgnorePkg keeps back. Its databases are
    // fresh now, so pacman says it without a download.
    if let Some(pacman) = system.find("pacman") {
        let mut command = Command::new(pacman);
        command
            .args(["-Qu", "--color", "never", "--dbpath"])
            .arg(&system.databases);
        if let Ok(output) = run(command, NETWORK).await {
            found.held = packages::updates(&output.printed).held;
        }
    }
    Ok(found)
}

async fn aur(system: &System) -> Option<Result<Found, String>> {
    let program = helper(system)?.1;
    let mut command = Command::new(program);
    command.args(["-Qua", "--color", "never"]);
    Some(run(command, NETWORK).await.and_then(|output| {
        // Both exit with 1 when there's nothing to update, and when the AUR
        // doesn't answer. Only then do they say why.
        if output.code == Some(0) || (output.code == Some(1) && output.complaint.trim().is_empty())
        {
            Ok(packages::updates(&output.printed))
        } else {
            Err(explain(&output))
        }
    }))
}

/// The AUR helper: paru, or yay without it.
pub fn helper(system: &System) -> Option<(&'static str, std::path::PathBuf)> {
    ["paru", "yay"]
        .into_iter()
        .find_map(|name| Some((name, system.find(name)?)))
}

async fn flatpak(system: &System) -> Option<Result<Found, String>> {
    let program = system.find("flatpak")?;
    let ask = |args: &[&str]| {
        let mut command = Command::new(&program);
        command.args(args);
        run(command, NETWORK)
    };
    let result = async {
        let installed = ask(&["list", "--columns=ref,version"]).await?;
        if installed.code == Some(0) && installed.printed.trim().is_empty() {
            return Ok(Found::default());
        }
        let updates = ask(&["remote-ls", "--updates", "--columns=ref,name,version"]).await?;
        if updates.code != Some(0) {
            return Err(explain(&updates));
        }
        Ok(Found {
            packages: packages::flatpaks(&updates.printed, &installed.printed),
            held: Vec::new(),
        })
    };
    Some(result.await)
}

async fn rebuild(system: &System) -> Option<Result<Found, String>> {
    let output = run(Command::new(system.find("checkrebuild")?), SCAN).await;
    Some(output.and_then(|output| match output.code {
        Some(0) => Ok(Found {
            packages: packages::rebuilds(&output.printed),
            held: Vec::new(),
        }),
        _ => Err(explain(&output)),
    }))
}

struct Output {
    code: Option<i32>,
    printed: String,
    complaint: String,
}

/// Runs a program that asks nothing, for at most `limit`. It and everything
/// it starts end with the check.
async fn run(mut command: Command, limit: Duration) -> Result<Output, String> {
    let program = Path::new(command.as_std().get_program())
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    command
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    let parent = std::process::id();
    // SAFETY: the closure runs in the forked child before exec, where only
    // async-signal-safe calls are allowed: prctl, getppid and setpriority
    // are. It reads `parent`, a plain integer copied in.
    unsafe {
        command.pre_exec(move || {
            // A killed backend runs no destructor: the kernel ends the
            // child then.
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::getppid() as u32 != parent {
                return Err(std::io::Error::from_raw_os_error(libc::ESRCH));
            }
            // Behind whatever the user is doing.
            libc::setpriority(libc::PRIO_PROCESS, 0, 10);
            Ok(())
        });
    }
    let child = command
        .spawn()
        .map_err(|error| format!("cannot start {program}: {error}"))?;
    let mut group = Group(child.id());
    match tokio::time::timeout(limit, child.wait_with_output()).await {
        Ok(Ok(output)) => {
            group.0 = None;
            Ok(Output {
                code: output.status.code(),
                printed: String::from_utf8_lossy(&output.stdout).into_owned(),
                complaint: String::from_utf8_lossy(&output.stderr).into_owned(),
            })
        }
        Ok(Err(error)) => Err(format!("{program}: {error}")),
        Err(_) => Err(format!(
            "{program} gave no answer in {} minutes",
            limit.as_secs() / 60
        )),
    }
}

/// A running program's process group, ended on drop: `checkupdates` is a
/// script, and its pacman would go on without it.
struct Group(Option<u32>);

impl Drop for Group {
    fn drop(&mut self) {
        if let Some(id) = self.0.and_then(|id| i32::try_from(id).ok()) {
            // SAFETY: kill takes plain integers. The group's leader hasn't
            // been waited for, so its id still names this group.
            unsafe { libc::kill(-id, libc::SIGTERM) };
        }
    }
}

/// Why a program failed, in a few words: its first complaint, or that the
/// network is down.
fn explain(output: &Output) -> String {
    let line = output
        .complaint
        .lines()
        .map(|line| {
            line.trim()
                .trim_start_matches("==> ")
                .trim_start_matches("-> ")
                .trim_start_matches("ERROR: ")
                .trim_start_matches("error: ")
        })
        .find(|line| !line.is_empty());
    let Some(line) = line else {
        return match output.code {
            Some(code) => format!("it failed with code {code}"),
            None => "it was stopped".into(),
        };
    };
    // checkupdates hides what pacman said.
    if line == "Cannot fetch updates" {
        return "couldn't fetch the databases, offline or a mirror is down".into();
    }
    let offline = [
        "error sending request",
        "request failed",
        "Could not connect",
        "Could not resolve",
        "Couldn't resolve",
        "dial tcp",
    ];
    if offline.iter().any(|sign| line.contains(sign)) {
        return "no answer from the server, offline or it is down".into();
    }
    let mut short: String = line.chars().take(160).collect();
    if short.len() < line.len() {
        short.push('…');
    }
    short
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::fake::Fake;

    fn result<'a>(results: &'a Results, id: &str) -> &'a Result<Found, String> {
        &results.iter().find(|(source, _)| *source == id).unwrap().1
    }

    #[tokio::test]
    async fn no_updates_is_not_an_error() {
        let fake = Fake::new();
        fake.program("checkupdates", "exit 2");
        fake.program("paru", "exit 1");
        fake.program("flatpak", "exit 0");
        fake.program("checkrebuild", "exit 0");
        let results = check(&fake.system).await;
        assert_eq!(results.len(), 4);
        for (id, result) in results {
            assert_eq!(result, Ok(Found::default()), "{id}");
        }
    }

    #[tokio::test]
    async fn offline_says_so() {
        let fake = Fake::new();
        fake.program(
            "checkupdates",
            "echo '==> ERROR: Cannot fetch updates' >&2; exit 1",
        );
        fake.program(
            "yay",
            "echo ' -> request failed: Get \"https://aur.archlinux.org/rpc\"' >&2; exit 1",
        );
        fake.program(
            "flatpak",
            "[ $1 = list ] && echo a && exit; echo 'error: Unable to load summary from remote flathub: [7] Could not connect to server' >&2; exit 1",
        );
        let results = check(&fake.system).await;
        assert_eq!(results.len(), 3, "no checkrebuild here");
        assert_eq!(
            result(&results, "repos"),
            &Err("couldn't fetch the databases, offline or a mirror is down".into())
        );
        for id in ["aur", "flatpak"] {
            assert_eq!(
                result(&results, id),
                &Err("no answer from the server, offline or it is down".into())
            );
        }
    }

    #[tokio::test]
    async fn only_pacman_contrib_missing_is_an_error() {
        let fake = Fake::new();
        let results = check(&fake.system).await;
        assert_eq!(results.len(), 1);
        assert!(
            result(&results, "repos")
                .as_ref()
                .unwrap_err()
                .contains("pacman-contrib")
        );
    }

    #[tokio::test]
    async fn uses_its_own_databases_and_clears_their_lock() {
        let fake = Fake::new();
        fake.file("cache/system-updates/db.lck", "");
        // As pacman does: a lock left behind is a failure.
        fake.program(
            "checkupdates",
            "[ -e \"$CHECKUPDATES_DB/db.lck\" ] && exit 1; echo 'bash 5.2-1 -> 5.3-1'",
        );
        fake.program(
            "pacman",
            "echo 'bash 5.2-1 -> 5.3-1'; echo 'linux-cachyos 7.3-1 -> 7.4-1 [ignored]'",
        );
        let results = check(&fake.system).await;
        let found = result(&results, "repos").as_ref().unwrap();
        assert_eq!(found.packages.len(), 1);
        assert_eq!(found.held[0].name, "linux-cachyos");
    }

    #[tokio::test]
    async fn a_program_that_hangs_ends_with_its_children() {
        let fake = Fake::new();
        let pid = fake.root.join("pid");
        fake.program(
            "slow",
            &format!("/usr/bin/sleep 60 & echo $! > {}; wait", pid.display()),
        );
        let command = Command::new(fake.root.join("bin/slow"));
        let error = run(command, Duration::from_millis(500))
            .await
            .err()
            .unwrap();
        assert!(error.starts_with("slow gave no answer"), "{error}");
        let child = std::fs::read_to_string(pid).unwrap();
        let stat = format!("/proc/{}/stat", child.trim());
        for _ in 0..50 {
            // Gone, or a zombie until init collects it.
            match std::fs::read_to_string(&stat) {
                Ok(text) if !text.contains(") Z ") => {}
                _ => return,
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("sleep still runs");
    }
}
