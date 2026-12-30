//! The plugin's conversation, with the test in mochid's place.

use mochi_sdk::protocol::plugin::{CompositorState, FromPlugin, ToPlugin};
use mochi_sdk::protocol::{decode, encode};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};

use super::*;
use crate::system::fake::Fake;

struct Mochid {
    lines: Lines<BufReader<OwnedReadHalf>>,
    writer: OwnedWriteHalf,
    running: tokio::task::JoinHandle<Result<(), String>>,
}

impl Mochid {
    async fn start(system: &System, settings: Value) -> Self {
        let (mochid, theirs) = UnixStream::pair().unwrap();
        let (reader, mut writer) = mochid.into_split();
        let hello = ToPlugin::Hello {
            api: mochi_sdk::API,
            version: "test".into(),
            module: "system-updates".into(),
            settings,
            data_dir: "/nonexistent".into(),
            session_dir: "/nonexistent".into(),
            compositor: CompositorState::default(),
        };
        writer.write_all(&encode(&hello).unwrap()).await.unwrap();
        let ctx = ModuleCtx::over(theirs).await.unwrap();
        let system = system.clone();
        let running =
            tokio::spawn(async move { run(ctx, system).await.map_err(|error| error.to_string()) });
        let mut lines = BufReader::new(reader).lines();
        lines.next_line().await.unwrap();
        Self {
            lines,
            writer,
            running,
        }
    }

    async fn next(&mut self) -> FromPlugin {
        let line = tokio::time::timeout(Duration::from_secs(10), self.lines.next_line())
            .await
            .expect("the plugin says something")
            .unwrap()
            .expect("the plugin is connected");
        decode(&line).unwrap()
    }

    /// Whether the plugin says nothing for a while.
    async fn quiet(&mut self) -> bool {
        tokio::time::timeout(Duration::from_millis(400), self.lines.next_line())
            .await
            .is_err()
    }

    /// The next published state that isn't about a check starting.
    async fn result(&mut self) -> Value {
        loop {
            if let FromPlugin::PublishState { state } = self.next().await
                && state["checking"] == false
            {
                return state;
            }
        }
    }

    async fn act(&mut self, id: u64, action: &str) {
        let command = ToPlugin::Command {
            id,
            action: action.into(),
            args: serde_json::from_value(json!({})).unwrap(),
        };
        self.writer
            .write_all(&encode(&command).unwrap())
            .await
            .unwrap();
    }

    async fn stop(self) {
        drop(self.writer);
        self.running.await.unwrap().unwrap();
    }
}

fn reply(id: u64, error: Option<&str>) -> FromPlugin {
    FromPlugin::Reply {
        id,
        output: None,
        error: error.map(str::to_owned),
    }
}

/// A machine whose checks aren't due by themselves, with bash to update.
fn machine() -> Fake {
    let mut fake = Fake::new();
    fake.system.first = Duration::from_secs(3600);
    fake.boot(1_797_422_400, "7.3.1-1-cachyos");
    fake.file("modules/7.3.1-1-cachyos/pkgbase", "linux-cachyos\n");
    fake.file("pacman/local/bash-5.2-1/desc", "");
    fake.program("checkupdates", "echo 'bash 5.2-1 -> 5.3-1'");
    fake
}

#[tokio::test]
async fn refresh_answers_once_the_result_is_published() {
    let fake = machine();
    let mut mochid = Mochid::start(&fake.system, json!({})).await;
    let first = mochid.result().await;
    assert_eq!(
        (&first["count"], &first["checked_at"]),
        (&json!(0), &Value::Null)
    );

    mochid.act(1, "refresh").await;
    let FromPlugin::PublishState { state } = mochid.next().await else {
        panic!("expected the state");
    };
    assert_eq!(state["checking"], true);
    let state = mochid.result().await;
    assert_eq!(state["count"], 1);
    assert_eq!(state["groups"][0]["names"], "bash");
    assert_eq!(state["groups"][0]["changes"], "5.2-1 → 5.3-1");
    assert_eq!(state["checked"], "just now");
    assert_eq!(mochid.next().await, reply(1, None));

    mochid.act(2, "status").await;
    let FromPlugin::Reply { output, .. } = mochid.next().await else {
        panic!("expected an answer");
    };
    assert_eq!(
        output.unwrap(),
        "1 update: Repositories 1\nchecked just now"
    );

    // Offline: the result stays, and the caller hears why.
    fake.program(
        "checkupdates",
        "echo 'ERROR: Cannot fetch updates' >&2; exit 1",
    );
    mochid.act(3, "refresh").await;
    let state = mochid.result().await;
    assert_eq!(state["count"], 1);
    assert_eq!(state["errors"].as_array().unwrap().len(), 1);
    let FromPlugin::Reply { id: 3, error, .. } = mochid.next().await else {
        panic!("expected an answer");
    };
    assert!(error.unwrap().contains("offline"));
    mochid.stop().await;
}

#[tokio::test]
async fn a_restart_shows_the_last_result_without_a_check() {
    let mut fake = machine();
    let mut mochid = Mochid::start(&fake.system, json!({})).await;
    mochid.act(1, "refresh").await;
    mochid.result().await;
    mochid.result().await;
    mochid.stop().await;

    fake.system.first = Duration::ZERO;
    let mut mochid = Mochid::start(&fake.system, json!({})).await;
    assert_eq!(mochid.result().await["count"], 1);
    assert!(mochid.quiet().await);
    mochid.stop().await;

    // pacman ran in between: a check is due.
    fake.file("pacman/local/new-1-1/desc", "");
    let mut mochid = Mochid::start(&fake.system, json!({})).await;
    mochid.result().await;
    let FromPlugin::PublishState { state } = mochid.next().await else {
        panic!("expected a check");
    };
    assert_eq!(state["checking"], true);
    mochid.result().await;
    mochid.stop().await;
}

#[tokio::test]
async fn the_time_since_the_check_moves_on_by_itself() {
    let fake = machine();
    let mut saved = Saved {
        attempted_at: now(),
        changed: fake.system.changed(),
        ..Saved::default()
    };
    let checked = state::Source {
        checked_at: Some(now() - 57),
        ..Default::default()
    };
    saved.sources.insert("repos".into(), checked);
    saved.save(&fake.system.saved).unwrap();
    let mut mochid = Mochid::start(&fake.system, json!({})).await;
    assert_eq!(mochid.result().await["checked"], "just now");
    // Nothing in between, and nothing after it for the next minute.
    assert_eq!(mochid.result().await["checked"], "1 min ago");
    assert!(mochid.quiet().await);
    mochid.stop().await;
}

#[tokio::test]
async fn pacman_finishing_brings_a_check_and_the_reboot() {
    let fake = machine();
    let mut mochid = Mochid::start(&fake.system, json!({ "bubble_from": 1 })).await;
    mochid.result().await;
    mochid.act(1, "refresh").await;
    mochid.result().await;
    let FromPlugin::ShowBubble { spec: bubble, .. } = mochid.next().await else {
        panic!("expected the bubble");
    };
    assert_eq!(bubble.payload, json!({ "count": 1, "reboot": [] }));
    assert_eq!(bubble.tooltip.as_deref(), Some("1 update"));
    assert_eq!(mochid.next().await, reply(1, None));

    // Databases refreshed, nothing installed: no check.
    fake.file("pacman/db.lck", "");
    std::fs::remove_file(fake.system.lock()).unwrap();
    assert!(mochid.quiet().await);

    // An upgrade of bash and the running kernel.
    fake.program("checkupdates", "exit 2");
    fake.file("pacman/db.lck", "");
    std::fs::rename(
        fake.system.pacman.join("local/bash-5.2-1"),
        fake.system.pacman.join("local/bash-5.3-1"),
    )
    .unwrap();
    std::fs::remove_dir_all(fake.system.modules.join("7.3.1-1-cachyos")).unwrap();
    fake.file("modules/7.4.0-2-cachyos/pkgbase", "linux-cachyos\n");
    fake.file(
        "pacman.log",
        "[2026-12-16T14:00:00+0100] [ALPM] upgraded linux-cachyos (7.3.1-1 -> 7.4.0-2)\n",
    );
    assert!(mochid.quiet().await, "pacman still runs");
    std::fs::remove_file(fake.system.lock()).unwrap();

    // Right before the check.
    let state = mochid.result().await;
    let reboot = json!(["linux-cachyos was updated from 7.3.1-1 to 7.4.0-2"]);
    assert_eq!((&state["count"], &state["reboot"]), (&json!(0), &reboot));
    let FromPlugin::ShowBubble { spec, .. } = mochid.next().await else {
        panic!("expected the bubble again");
    };
    assert_eq!(spec.key, bubble.key);
    assert_eq!(spec.payload, json!({ "count": 0, "reboot": reboot }));
    assert_eq!(spec.tooltip.as_deref(), Some("Reboot needed"));
    // Then the check itself.
    assert_eq!(mochid.result().await["count"], 0);
    assert!(mochid.quiet().await);
    mochid.stop().await;
}

#[tokio::test]
async fn update_opens_the_terminal_or_says_why_not() {
    let fake = machine();
    let mut mochid = Mochid::start(&fake.system, json!({ "command": "echo upgraded" })).await;
    assert_eq!(mochid.result().await["command"], "echo upgraded");
    mochid.act(1, "update").await;
    // The reply and the state come from two tasks, in either order.
    let mut error = None;
    let mut shown = Value::Null;
    for _ in 0..2 {
        match mochid.next().await {
            FromPlugin::Reply { error: said, .. } => error = said,
            FromPlugin::PublishState { state } => shown = state["launch_error"].clone(),
            other => panic!("unexpected {other:?}"),
        }
    }
    assert!(error.as_deref().unwrap().starts_with("no terminal found"));
    assert_eq!(shown, json!(error));

    let out = fake.root.join("out");
    fake.program(
        "foot",
        &format!("echo | PATH=/usr/bin \"$@\" > '{}'", out.display()),
    );
    mochid.act(2, "update").await;
    loop {
        if mochid.next().await == reply(2, None) {
            break;
        }
    }
    assert!(
        std::fs::read_to_string(out)
            .unwrap()
            .contains("\nupgraded\n")
    );
    mochid.stop().await;
}

#[test]
fn the_tooltip_says_what_waits() {
    assert_eq!(tooltip(400, false), "400 updates");
    assert_eq!(tooltip(1, true), "Reboot needed · 1 update");
    assert_eq!(tooltip(0, true), "Reboot needed");
}

#[tokio::test]
async fn refuses_settings_it_doesnt_know() {
    let fake = machine();
    for settings in [json!({ "interval": 6 }), json!({ "interval_hours": 0 })] {
        let mochid = Mochid::start(&fake.system, settings).await;
        assert!(mochid.running.await.unwrap().is_err());
    }
}
