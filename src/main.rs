//! System updates: the packages waiting for an update on Arch and CachyOS,
//! whether the system needs a reboot, and what needs a rebuild.
//!
//! A check runs some minutes after the start, every `interval_hours`, and
//! when pacman finishes. Everything it runs only reads; the Update button
//! opens a terminal where the user runs the upgrade. See `check`, `reboot`
//! and `launch`.

mod check;
mod launch;
mod packages;
mod reboot;
mod state;
mod system;

use std::sync::Arc;
use std::time::Duration;

use inotify::{Inotify, WatchMask};
use mochi_sdk::{
    Area, BubbleId, BubbleSpec, CallError, ModuleCommand, ModuleCtx, ModuleEvent, Value, json,
};
use serde::Deserialize;
use tokio::sync::mpsc;
use tokio::time::{Instant, MissedTickBehavior};

use crate::check::Results;
use crate::state::Saved;
use crate::system::{System, now};

/// The wait after a check that failed, doubled with each one up to the
/// interval.
const RETRY: u64 = 30 * 60;
/// The wait when pacman is running at the time of a check. It finishing
/// brings one anyway.
const BUSY: u64 = 5 * 60;
/// A lock older than this was left by a pacman that crashed.
const STALE: Duration = Duration::from_secs(2 * 60 * 60);
/// The longest sleep before looking at the clock again: timers stand still
/// while the computer sleeps.
const NAP: u64 = 15 * 60;
/// The control center page a click on the bubble opens.
const PAGE: &str = "system-updates/page";

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Settings {
    interval_hours: u64,
    /// The bubble shows from this many updates on; 0 for never. A reboot
    /// shows it whatever this says.
    bubble_from: usize,
    terminal: Vec<String>,
    command: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            interval_hours: 6,
            bubble_from: 500,
            terminal: Vec::new(),
            command: String::new(),
        }
    }
}

fn main() -> std::process::ExitCode {
    launch::keep_socket();
    mochi_sdk::run(|ctx| run(ctx, System::here()))
}

/// What the loop waits for besides mochid.
enum Work {
    Checked(Results),
    /// pacman took its lock, or let go of it.
    Pacman {
        running: bool,
    },
    /// The Update button's terminal opened, or why it didn't.
    Opened(Result<(), String>),
}

struct App {
    ctx: ModuleCtx,
    system: Arc<System>,
    settings: Settings,
    work: mpsc::UnboundedSender<Work>,
    saved: Saved,
    kernels: Vec<String>,
    reboot: Vec<String>,
    checking: bool,
    /// `System::changed` when the running check started, so what pacman does
    /// meanwhile still brings another one.
    reading: Option<u64>,
    /// pacman finished while a check ran: its result is already old.
    again: bool,
    /// When the next check is due, in seconds since 1970.
    due: u64,
    /// When to read what pacman changed.
    settle: Option<Instant>,
    /// `refresh` commands waiting for the running check.
    waiting: Vec<ModuleCommand>,
    launch_error: Option<String>,
    published: Value,
    bubble: Option<(BubbleId, Value)>,
}

async fn run(ctx: ModuleCtx, system: System) -> Result<(), mochi_sdk::Error> {
    let settings: Settings = ctx.settings()?;
    if settings.interval_hours == 0 {
        return Err("interval_hours = 0: it must be at least 1".into());
    }
    let system = Arc::new(system);
    let (work, mut done) = mpsc::unbounded_channel();
    if let Err(error) = watch(&system, work.clone()) {
        eprintln!("cannot watch pacman, only checking every interval: {error}");
    }

    let saved = Saved::load(&system.saved);
    let soon = now() + system.first.as_secs();
    // pacman ran while Mochi didn't: the last result is old. A clock set
    // back must not put the next check off by more than an interval.
    let fresh = saved.changed == system.changed() && saved.attempted_at <= now();
    let mut app = App {
        due: soon,
        ctx,
        system,
        settings,
        work,
        saved,
        kernels: Vec::new(),
        reboot: Vec::new(),
        checking: false,
        reading: None,
        again: false,
        settle: None,
        waiting: Vec::new(),
        launch_error: None,
        published: Value::Null,
        bubble: None,
    };
    if fresh {
        app.due = soon.max(app.next());
    }
    app.reread();
    app.publish();

    let mut tick = tokio::time::interval(app.system.tick);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        let nap = Duration::from_secs(app.due.saturating_sub(now()).min(NAP));
        let settle = app.settle;
        tokio::select! {
            event = app.ctx.next_event() => match event {
                // mochid closed the connection: time to go.
                None => return Ok(()),
                Some(ModuleEvent::Command(command)) => app.command(command),
                Some(ModuleEvent::BubbleClicked(_)) => app.open_page(),
                Some(_) => {}
            },
            Some(work) = done.recv() => app.work(work),
            () = tokio::time::sleep_until(settle.unwrap_or_else(Instant::now)), if settle.is_some() => {
                app.settle = None;
                app.settled();
            }
            () = tokio::time::sleep(nap), if !app.checking => app.look(),
            _ = tick.tick() => app.age(),
        }
    }
}

impl App {
    fn command(&mut self, command: ModuleCommand) {
        match command.action.as_str() {
            "status" => {
                command.answer(Ok(self.saved.status(&self.reboot, self.checking, now())));
            }
            "refresh" => {
                self.waiting.push(command);
                self.check();
            }
            "update" => self.update(command),
            _ => command.reply(Err("no such action".into())),
        }
    }

    fn work(&mut self, work: Work) {
        match work {
            Work::Checked(results) => self.checked(results),
            // Its next step, or another pacman: wait for that one too.
            Work::Pacman { running: true } => self.settle = None,
            Work::Pacman { running: false } => {
                self.settle = Some(Instant::now() + self.system.settle);
            }
            Work::Opened(result) => {
                self.launch_error = result.err();
                self.publish();
            }
        }
    }

    /// The time came: a check, if it's due and pacman isn't running.
    fn look(&mut self) {
        if now() < self.due {
            return;
        }
        let held = std::fs::metadata(self.system.lock())
            .and_then(|lock| lock.modified())
            .is_ok_and(|taken| taken.elapsed().is_ok_and(|age| age < STALE));
        if held {
            self.due = now() + BUSY;
        } else {
            self.check();
        }
    }

    /// Starts a check, unless one runs.
    fn check(&mut self) {
        if self.checking {
            return;
        }
        self.checking = true;
        self.reading = self.system.changed();
        let (system, work) = (self.system.clone(), self.work.clone());
        tokio::spawn(async move {
            let _ = work.send(Work::Checked(check::check(&system).await));
        });
        self.publish();
    }

    fn checked(&mut self, results: Results) {
        self.checking = false;
        let before = self.saved.errors();
        self.saved.take(results, now());
        self.saved.changed = self.reading;
        let errors = self.saved.errors();
        // Said once, not on every retry.
        if errors != before {
            for error in &errors {
                eprintln!("{error}");
            }
        }
        self.due = self.next();
        self.reread();
        self.publish();
        for command in self.waiting.drain(..) {
            command.reply(if errors.is_empty() {
                Ok(())
            } else {
                Err(format!("kept the last result. {}", errors.join("; ")))
            });
        }
        if std::mem::take(&mut self.again) {
            self.check();
        }
    }

    /// When to check after the last one.
    fn next(&self) -> u64 {
        let interval = self.settings.interval_hours.saturating_mul(3600);
        let wait = match self.saved.failures {
            0 => interval,
            failures => RETRY
                .saturating_mul(1 << (failures - 1).min(10))
                .min(interval),
        };
        self.saved.attempted_at.saturating_add(wait)
    }

    /// pacman has been done for a while.
    fn settled(&mut self) {
        // `pacman -Sy` or a download changes no package.
        if self.system.lock().exists() || self.system.changed() == self.saved.changed {
            return;
        }
        self.reread();
        self.publish();
        self.again = self.checking;
        self.check();
    }

    /// Reads what's installed: takes off what is updated, and sees whether
    /// that needs a reboot. Then keeps the result.
    fn reread(&mut self) {
        self.saved.prune(&packages::installed(&self.system.pacman));
        self.kernels = reboot::kernels(&self.system);
        self.reboot = reboot::reasons(&self.system);
        if let Err(error) = self.saved.save(&self.system.saved) {
            eprintln!("cannot save {}: {error}", self.system.saved.display());
        }
    }

    /// What the Update button runs.
    fn upgrade(&self) -> String {
        launch::command(&self.system, &self.settings.command, self.saved.with())
    }

    fn update(&self, command: ModuleCommand) {
        let upgrade = self.upgrade();
        let terminal = launch::terminal(&self.system, &self.settings.terminal);
        let (system, work) = (self.system.clone(), self.work.clone());
        tokio::spawn(async move {
            let result = match terminal {
                Some(terminal) => launch::open(&system, &terminal, &upgrade).await,
                None => {
                    Err("no terminal found: set `terminal` in [module.system-updates]".to_owned())
                }
            };
            let _ = work.send(Work::Opened(result.clone()));
            command.reply(result);
        });
    }

    fn open_page(&self) {
        let call = self.ctx.call("control-center", "open", &[PAGE]);
        tokio::spawn(async move {
            match call.await {
                Ok(()) | Err(CallError::NotEnabled(_)) => {}
                Err(error) => eprintln!("cannot open the page: {error}"),
            }
        });
    }

    /// The time since the last check moves on: every minute for an hour,
    /// then every hour.
    fn age(&mut self) {
        if self.published["checked"] != json!(self.saved.checked(now())) {
            self.publish();
        }
    }

    /// Publishes the state if it changed, and the bubble with it.
    fn publish(&mut self) {
        let mut state = self.saved.view(&self.kernels, now());
        state["checking"] = json!(self.checking);
        state["reboot"] = json!(self.reboot);
        state["command"] = json!(self.upgrade());
        let own = !self.settings.command.trim().is_empty();
        state["plan"] = self.saved.plan(own);
        state["launch_error"] = json!(self.launch_error);
        if state != self.published {
            self.ctx.publish_state(state.clone());
            self.published = state;
        }
        self.show_bubble();
    }

    fn show_bubble(&mut self) {
        let count = self.saved.count();
        let from = self.settings.bubble_from;
        if self.reboot.is_empty() && (from == 0 || count < from) {
            if let Some((bubble, _)) = self.bubble.take() {
                self.ctx.hide_bubble(bubble);
            }
            return;
        }
        let payload = json!({ "count": count, "reboot": self.reboot });
        if self
            .bubble
            .as_ref()
            .is_some_and(|(_, shown)| *shown == payload)
        {
            return;
        }
        // Shown again under the same key, it takes the place of the last
        // one, tooltip included.
        let spec = BubbleSpec::new("Bubble")
            .key("updates")
            .area(Area::Right)
            .tooltip(tooltip(count, !self.reboot.is_empty()))
            .payload(payload.clone());
        self.bubble = Some((self.ctx.show_bubble(spec), payload));
    }
}

/// What the pointer resting on the bubble shows.
fn tooltip(count: usize, reboot: bool) -> String {
    let updates = match count {
        1 => "1 update".to_owned(),
        count => format!("{count} updates"),
    };
    match (reboot, count) {
        (false, _) => updates,
        (true, 0) => "Reboot needed".to_owned(),
        (true, _) => format!("Reboot needed · {updates}"),
    }
}

/// Watches pacman's lock from a thread, which ends with the process. pacman
/// makes the file when it starts a transaction and removes it at the end.
fn watch(system: &System, work: mpsc::UnboundedSender<Work>) -> std::io::Result<()> {
    let lock = system.lock();
    let name = lock.file_name().unwrap_or_default().to_owned();
    let mut inotify = Inotify::init()?;
    inotify
        .watches()
        .add(&system.pacman, WatchMask::CREATE | WatchMask::DELETE)?;
    std::thread::Builder::new()
        .name("pacman".into())
        .spawn(move || {
            let mut buffer = [0; 4096];
            loop {
                let events = match inotify.read_events_blocking(&mut buffer) {
                    Ok(events) => events,
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(error) => {
                        eprintln!("cannot watch pacman any more: {error}");
                        return;
                    }
                };
                for _ in events.filter(|event| event.name == Some(&name)) {
                    let running = lock.exists();
                    if work.send(Work::Pacman { running }).is_err() {
                        return;
                    }
                }
            }
        })?;
    Ok(())
}

#[cfg(test)]
mod tests;
