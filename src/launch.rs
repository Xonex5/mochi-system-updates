//! The Update button: a terminal running the system's own full upgrade. The
//! user reads it, answers it and types the password there; nothing here
//! runs as root.
//!
//! The terminal must outlive this backend and mochid, since a pacman killed
//! halfway leaves a broken system. It leads a session of its own, takes no
//! file descriptor from here, and sits in its own systemd scope: restarting
//! mochid's service ends every process in the service's cgroup.

use std::ffi::OsString;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::process::Command;

use crate::check::helper;
use crate::system::System;

/// How long to watch for a terminal that fails to open.
const OPENING: Duration = Duration::from_millis(1500);

/// Terminals to look for, after `$TERMINAL`.
const TERMINALS: [&str; 4] = ["kitty", "ghostty", "alacritty", "foot"];

/// What runs in the terminal, with the command as `$1`. Ctrl+C reaches the
/// command, and this waits for Enter all the same.
const SCRIPT: &str = r#"
trap : INT
printf '$ %s\n\n' "$1"
sh -c "$1"
status=$?
echo
if [ "$status" -eq 0 ]; then
    echo 'Done.'
else
    echo "It stopped with code $status."
fi
printf 'Press Enter to close. '
read -r _
"#;

/// The full upgrade: the setting as it is, or the AUR helper's, or pacman's,
/// with the packages it needs to go through.
pub fn command(system: &System, setting: &str, with: &[String]) -> String {
    if !setting.trim().is_empty() {
        return setting.trim().to_owned();
    }
    let mut command = match helper(system) {
        Some((name, _)) => format!("{name} -Syu"),
        None => "sudo pacman -Syu".into(),
    };
    for name in with {
        command.push(' ');
        command.push_str(name);
    }
    command
}

/// The terminal and the arguments that come before a command: the setting,
/// `$TERMINAL`, or the first one installed.
pub fn terminal(system: &System, setting: &[String]) -> Option<Vec<String>> {
    let argv = match setting {
        [] => {
            let program = system
                .terminal
                .as_deref()
                .into_iter()
                .chain(TERMINALS)
                .find(|program| system.find(program).is_some())?;
            vec![program.to_owned()]
        }
        setting => setting.to_vec(),
    };
    // More than a name says by itself how it takes a command.
    let [program] = argv.as_slice() else {
        return Some(argv);
    };
    let name = Path::new(program).file_name()?.to_string_lossy();
    let before: &[&str] = match &*name {
        "kitty" | "foot" | "footclient" | "xdg-terminal-exec" => &[],
        // A window of the ghostty already open would belong to that one, and
        // close with it.
        "ghostty" => &["--gtk-single-instance=false", "-e"],
        "wezterm" => &["start", "--"],
        "gnome-terminal" | "kgx" | "ptyxis" => &["--"],
        _ => &["-e"],
    };
    let mut full = vec![program.clone()];
    full.extend(before.iter().map(|word| (*word).to_owned()));
    Some(full)
}

/// Opens the terminal running `command`.
pub async fn open(system: &System, terminal: &[String], command: &str) -> Result<(), String> {
    let (name, before) = terminal.split_first().ok_or("no terminal is set")?;
    // The file found, never the bare name, which could start another one.
    let program = system.find(name).ok_or_else(|| {
        format!("{name} isn't installed: set `terminal` in [module.system-updates]")
    })?;
    let mut argv: Vec<OsString> = Vec::new();
    if let Some(systemd) = system.find("systemd-run") {
        argv.push(systemd.into());
        argv.extend(
            [
                "--user",
                "--scope",
                "--slice=app.slice",
                "--collect",
                "--quiet",
                "--",
            ]
            .map(OsString::from),
        );
    }
    argv.push(program.into());
    argv.extend(before.iter().map(OsString::from));
    argv.extend(["sh", "-c", SCRIPT, "system-updates", command].map(OsString::from));

    let mut child = Command::new(&argv[0]);
    child
        .args(&argv[1..])
        .env_remove("MOCHI_PLUGIN_FD")
        .env_remove("MOCHI_PLUGIN_DIR")
        // Not pipes: writing to one after the backend is gone would kill
        // the terminal.
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(home) = std::env::var_os("HOME").filter(|home| Path::new(home).is_dir()) {
        child.current_dir(home);
    }
    // SAFETY: the closure runs in the forked child before exec, where only
    // async-signal-safe calls are allowed: setsid is.
    unsafe {
        child.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = child
        .spawn()
        .map_err(|error| format!("cannot start {name}: {error}"))?;
    // Dropping the child after this leaves it running.
    match tokio::time::timeout(OPENING, child.wait()).await {
        Ok(Ok(status)) if !status.success() => Err(format!(
            "{name} didn't open ({status}): check `terminal` in [module.system-updates]"
        )),
        _ => Ok(()),
    }
}

/// Keeps the socket to mochid out of every program started here. mochid
/// hands it over open across exec; a terminal holding it would keep the
/// connection alive after this backend is gone.
pub fn keep_socket() {
    let fd = std::env::var("MOCHI_PLUGIN_FD")
        .ok()
        .and_then(|fd| fd.parse::<i32>().ok());
    if let Some(fd) = fd {
        // SAFETY: fcntl with F_SETFD takes plain integers, and fails on a
        // descriptor that isn't open.
        unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::fake::Fake;

    #[test]
    fn finds_the_upgrade_command() {
        let fake = Fake::new();
        assert_eq!(command(&fake.system, "", &[]), "sudo pacman -Syu");
        fake.program("yay", "");
        assert_eq!(command(&fake.system, " ", &[]), "yay -Syu");
        fake.program("paru", "");
        assert_eq!(command(&fake.system, "", &[]), "paru -Syu");
        let with = ["runtime-10".to_owned(), "a".to_owned()];
        assert_eq!(command(&fake.system, "", &with), "paru -Syu runtime-10 a");
        assert_eq!(command(&fake.system, "topgrade", &with), "topgrade");
    }

    #[test]
    fn finds_a_terminal() {
        let mut fake = Fake::new();
        assert_eq!(terminal(&fake.system, &[]), None);
        fake.program("alacritty", "");
        assert_eq!(terminal(&fake.system, &[]).unwrap(), ["alacritty", "-e"]);
        fake.program("kitty", "");
        assert_eq!(terminal(&fake.system, &[]).unwrap(), ["kitty"]);
        // $TERMINAL comes first, unless it isn't installed.
        fake.system.terminal = Some("alacritty".into());
        assert_eq!(terminal(&fake.system, &[]).unwrap(), ["alacritty", "-e"]);
        fake.system.terminal = Some("gone".into());
        assert_eq!(terminal(&fake.system, &[]).unwrap(), ["kitty"]);
        // The setting wins, a list of several words as it is.
        let set = |words: &[&str]| {
            let words: Vec<String> = words.iter().map(|word| (*word).into()).collect();
            terminal(&fake.system, &words).unwrap()
        };
        assert_eq!(set(&["foot"]), ["foot"]);
        assert_eq!(set(&["xterm"]), ["xterm", "-e"]);
        assert_eq!(set(&["foot", "-T", "Up"]), ["foot", "-T", "Up"]);
    }

    #[tokio::test]
    async fn runs_the_command_in_the_terminal() {
        let fake = Fake::new();
        let out = fake.root.join("out");
        // A terminal that runs its arguments, with Enter pressed at the end.
        fake.program(
            "kitty",
            &format!("echo | PATH=/usr/bin \"$@\" > '{}'", out.display()),
        );
        let terminal = terminal(&fake.system, &[]).unwrap();
        // The command reaches the shell whole, quotes and all.
        open(&fake.system, &terminal, "echo \"it's\" here; exit 3")
            .await
            .unwrap();
        let text = std::fs::read_to_string(&out).unwrap();
        assert!(text.contains("\nit's here\n"), "{text}");
        assert!(text.contains("It stopped with code 3."), "{text}");
        assert!(text.contains("Press Enter to close."), "{text}");
    }

    #[tokio::test]
    async fn says_when_the_terminal_fails() {
        let fake = Fake::new();
        let missing = open(&fake.system, &["kitty".into()], "true").await;
        assert!(missing.unwrap_err().contains("isn't installed"));
        fake.program("kitty", "exit 1");
        let failed = open(&fake.system, &["kitty".into()], "true").await;
        assert!(failed.unwrap_err().starts_with("kitty didn't open"));
    }
}
