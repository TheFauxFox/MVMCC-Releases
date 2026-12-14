use super::*;
use crate::link::ListedPlayer;

#[test]
fn picking_a_theme_shows_it_and_a_broken_one_falls_back_to_dark() {
    let (mut app, _) = app_with_tab();
    let dir = store::themes_dir();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("broken.json"), r#"{"acent":"x"}"#).unwrap();
    let pick = |app: &mut App, id: &str| {
        let choice = theme::Choice {
            id: id.into(),
            name: id.into(),
        };
        let _ = app.update(Message::PickTheme(choice));
    };
    pick(&mut app, "light");
    assert_eq!(theme::current(), theme::LIGHT);
    assert_eq!(app.theme_error, None);
    pick(&mut app, "file:broken");
    assert_eq!(theme::current(), theme::DARK);
    assert!(app.theme_error.as_deref().unwrap().contains("broken.json"));
    // The choice is kept, so fixing the file and reopening Settings shows it.
    std::fs::write(dir.join("broken.json"), r#"{"base":"black"}"#).unwrap();
    let _ = app.update(Message::ShowSettings);
    assert_eq!(theme::current(), theme::BLACK);
    assert_eq!(app.theme_error, None);
    std::fs::remove_file(dir.join("broken.json")).unwrap();
}

#[test]
fn a_tab_colour_marks_only_that_account_on_that_server() {
    let (mut app, _) = app_with_tab();
    let _ = app.update(Message::ShowServerOptions(0));
    let _ = app.update(Message::TabColour(Some("red")));
    let me = Who::Offline("Tester".into());
    let other = Who::Offline("Admin".into());
    let red = theme::tab_colour("red");
    assert!(red.is_some());
    assert_eq!(app.tab_colour("127.0.0.1:25565", &me), red);
    assert_eq!(app.tab_colour("127.0.0.1:25565", &other), None);
    assert_eq!(app.tab_colour("127.0.0.2:25565", &me), None);
    let _ = app.update(Message::TabColour(None));
    assert_eq!(app.tab_colour("127.0.0.1:25565", &me), None);

    // One of the user's own, through the picker.
    use colour_picker::{Area, Event};
    let _ = app.update(Message::TogglePicker);
    let corner = iced::Point::new(1000.0, 0.0);
    for event in [
        Event::Move(Area::Square, corner),
        Event::Press(Area::Square),
        Event::Release,
    ] {
        let _ = app.update(Message::Picker(event));
    }
    let saved = app.settings.servers[0].tab_colours[&me.key()].clone();
    assert!(saved.starts_with('#'), "{saved}");
    assert_eq!(
        app.tab_colour("127.0.0.1:25565", &me),
        theme::tab_colour(&saved)
    );
    assert_eq!(app.tab_colour("127.0.0.1:25565", &other), None);
    // A swatch closes the picker, and so does opening the page again.
    let _ = app.update(Message::TabColour(Some("blue")));
    assert!(app.picker.is_none());
    let _ = app.update(Message::TogglePicker);
    let _ = app.update(Message::ShowServerOptions(0));
    assert!(app.picker.is_none());
}

#[test]
fn back_from_options_returns_to_where_they_were_opened() {
    let (mut app, id) = app_with_tab();
    let back = |app: &mut App| {
        let message = app.options_back();
        let _ = app.update(message);
        app.view
    };
    let _ = app.update(Message::ShowTab(id));
    let _ = app.update(Message::ShowServerOptions(0));
    assert_eq!(back(&mut app), View::Tab(id));

    let _ = app.update(Message::ShowServers);
    let _ = app.update(Message::ShowServerOptions(0));
    assert_eq!(back(&mut app), View::Servers);

    // The tab was closed while its options were open.
    let _ = app.update(Message::ShowTab(id));
    let _ = app.update(Message::ShowServerOptions(0));
    let _ = app.update(Message::CloseTab(id));
    assert_eq!(app.options_back_label(), "Back to servers");
    assert_eq!(back(&mut app), View::Servers);
}

#[test]
fn a_font_is_used_only_once_it_arrives() {
    let (mut app, _) = app_with_tab();
    let family = |name: &str| font::Family {
        name: name.into(),
        faces: Vec::new(),
        bold: true,
        italic: false,
        bold_italic: false,
    };
    let arrives = |app: &mut App, asked: &str, result: Result<font::Family, String>| {
        let name = asked.to_string();
        let _ = app.update(Message::Link(LinkEvent::Font { name, result }));
    };
    let apply = |app: &mut App, typed: &str| {
        let _ = app.update(Message::FontDraft(typed.into()));
        let _ = app.update(Message::ApplyFont);
    };
    app.pending.clear();
    apply(&mut app, " Fira  Code ");
    assert!(
        app.pending
            .iter()
            .any(|cmd| matches!(cmd, LinkCmd::Font { name } if name == "Fira Code"))
    );
    arrives(&mut app, "Fira Code", Ok(family("Fira Code")));
    assert_eq!(app.settings.font.as_deref(), Some("Fira Code"));
    // The files load, then it is drawn with.
    assert_eq!(font::current(), None);
    let _ = app.update(Message::FontReady(family("Fira Code").chat_font()));
    assert_eq!(font::current().map(|f| f.name), Some("Fira Code"));

    // A name that fails leaves the font in use alone, and isn't saved.
    apply(&mut app, "Nope");
    arrives(&mut app, "Nope", Err("no such font".into()));
    assert_eq!(app.font_status, FontStatus::Failed("no such font".into()));
    assert_eq!(app.settings.font.as_deref(), Some("Fira Code"));
    assert_eq!(font::current().map(|f| f.name), Some("Fira Code"));

    // An empty box is the default again, and a late download doesn't undo it.
    apply(&mut app, "VT323");
    apply(&mut app, "");
    arrives(&mut app, "VT323", Ok(family("VT323")));
    let _ = app.update(Message::FontReady(family("VT323").chat_font()));
    assert_eq!(app.settings.font, None);
    assert_eq!(font::current(), None);
}

/// An app on the main screen with one online tab, its data folder in a temp dir.
fn app_with_tab() -> (App, TabId) {
    let home = std::env::temp_dir().join(format!("mvmcc-app-test-{}", std::process::id()));
    // SAFETY: only this test module sets MVMCC_HOME, always to the same value.
    unsafe { std::env::set_var("MVMCC_HOME", &home) };
    let (mut app, _) = App::boot();
    // Tests run in parallel and share the data folder: start from no saved servers,
    // so options another test saved (notifications off, ...) never leak in.
    app.settings.servers.clear();
    app.screen = Screen::Main;
    app.active = Some(Who::Offline("Tester".into()));
    // Settings that other tests change are put back too.
    app.settings.server_defaults = Default::default();
    app.settings.mute_notifications = false;
    app.settings.font = None;
    app.settings.compact = false;
    app.font_status = FontStatus::Ready;
    app.settings.servers.push(
        app.settings
            .server_defaults
            .server("Local", "127.0.0.1:25565"),
    );
    app.join_server(app.settings.servers.len() - 1);
    let id = app.tabs.last().unwrap().id;
    let tab = app.tab_mut(id).unwrap();
    tab.phase = Phase::Online;
    tab.players = ["Steve", "stevie", "Alex"]
        .iter()
        .map(|name| ListedPlayer {
            id: format!("id-{name}"),
            name: (*name).into(),
            spans: Vec::new(),
        })
        .collect();
    app.pending.clear();
    (app, id)
}

fn type_text(app: &mut App, id: TabId, text: &str) {
    let _ = app.update(Message::Draft(id, text.into()));
}

fn key(app: &mut App, key: ChatKey) -> String {
    let _ = app.update(Message::ChatKey(key));
    let View::Tab(id) = app.view else {
        panic!("not on a tab")
    };
    app.tab(id).unwrap().draft.clone()
}

const TAB: ChatKey = ChatKey::Tab { back: false };

/// Scrolls the open tab's log up by `lines` wheel lines and applies what it reports.
fn scroll_up(app: &mut App, lines: f32) {
    use iced::mouse::{Event as Mouse, ScrollDelta};
    use iced::{Event, Point, Settings};
    let messages: Vec<Message> = {
        let mut sim =
            iced_test::Simulator::with_size(Settings::default(), (900.0, 600.0), app.view());
        let log = Point::new(300.0, 300.0);
        sim.point_at(log);
        sim.simulate([Event::Mouse(Mouse::CursorMoved { position: log })]);
        sim.simulate([Event::Mouse(Mouse::WheelScrolled {
            delta: ScrollDelta::Lines { x: 0.0, y: lines },
        })]);
        sim.into_messages().collect()
    };
    for message in messages {
        let _ = app.update(message);
    }
}

#[test]
fn scrolling_to_the_top_of_the_log_draws_older_lines() {
    let (mut app, id) = app_with_tab();
    for i in 0..10_000 {
        app.tab_mut(id).unwrap().push(crate::fill::line(i));
    }
    assert_eq!(app.tab(id).unwrap().shown, chat::PAGE);
    // A page is a few thousand pixels; a long fling reaches its top.
    scroll_up(&mut app, 10_000.0);
    assert_eq!(app.tab(id).unwrap().shown, 2 * chat::PAGE);
    // Back down at the newest line: one page again.
    scroll_up(&mut app, -100_000.0);
    assert_eq!(app.tab(id).unwrap().shown, chat::PAGE);
}

/// Messages from clicking at `click` (a point) or on `text`, on the current view.
fn click_on(app: &App, click: Result<iced::Point, &str>) -> Vec<Message> {
    use iced::mouse::{Button, Event as Mouse};
    use iced::{Event, Settings};
    let mut sim = iced_test::Simulator::with_size(Settings::default(), (900.0, 600.0), app.view());
    match click {
        Ok(point) => {
            sim.point_at(point);
            sim.simulate([
                Event::Mouse(Mouse::CursorMoved { position: point }),
                Event::Mouse(Mouse::ButtonPressed(Button::Left)),
                Event::Mouse(Mouse::ButtonReleased(Button::Left)),
            ]);
        }
        Err(text) => {
            sim.click(text).expect("text on screen");
        }
    }
    sim.into_messages().collect()
}

#[test]
fn the_language_list_floats_takes_clicks_and_closes_outside() {
    let (mut app, _) = app_with_tab();
    let _ = app.update(Message::ShowSettings);
    let _ = app.update(Message::ToggleLanguages);
    // A language in the floating list is clickable.
    let picked = click_on(&app, Err("Afrikaans (Suid-Afrika)"));
    assert!(
        picked
            .iter()
            .any(|m| matches!(m, Message::PickLanguage(c) if c.code == Some("af_za"))),
        "{picked:?}"
    );
    // A click on the page elsewhere closes it.
    let outside = click_on(&app, Ok(iced::Point::new(60.0, 500.0)));
    assert!(
        outside.iter().any(|m| matches!(m, Message::CloseLanguages)),
        "{outside:?}"
    );
}

#[test]
fn the_language_list_closes_on_a_pick_or_leaving_settings() {
    let (mut app, _) = app_with_tab();
    let _ = app.update(Message::ShowSettings);
    let _ = app.update(Message::ToggleLanguages);
    assert!(app.languages_open);
    let _ = app.update(Message::PickLanguage(lang::ENGLISH));
    assert!(!app.languages_open);
    let _ = app.update(Message::ToggleLanguages);
    let _ = app.update(Message::ShowSettings);
    assert!(!app.languages_open);
}

#[test]
fn up_and_down_recall_sent_lines() {
    let (mut app, id) = app_with_tab();
    for line in ["hello", "/gamemode creative"] {
        type_text(&mut app, id, line);
        let _ = app.update(Message::Send(id));
    }
    type_text(&mut app, id, "half typed");
    assert_eq!(key(&mut app, ChatKey::Up), "/gamemode creative");
    assert_eq!(key(&mut app, ChatKey::Up), "hello");
    assert_eq!(key(&mut app, ChatKey::Up), "hello");
    assert_eq!(key(&mut app, ChatKey::Down), "/gamemode creative");
    assert_eq!(key(&mut app, ChatKey::Down), "half typed");
    // Keys do nothing away from a chat tab.
    let _ = app.update(Message::ShowServers);
    let _ = app.update(Message::ChatKey(ChatKey::Up));
    assert_eq!(app.tab(id).unwrap().draft, "half typed");
}

#[test]
fn tab_completes_player_names_in_chat() {
    let (mut app, id) = app_with_tab();
    type_text(&mut app, id, "hi ste");
    assert_eq!(key(&mut app, TAB), "hi Steve");
    assert_eq!(key(&mut app, TAB), "hi stevie");
    assert_eq!(key(&mut app, ChatKey::Tab { back: true }), "hi Steve");
    // Typing ends the completion; Tab starts a new one from the new word.
    type_text(&mut app, id, "hi Steve and al");
    assert_eq!(key(&mut app, TAB), "hi Steve and Alex");
    assert!(
        app.pending.is_empty(),
        "chat completion never asks the server"
    );
}

#[test]
fn tab_asks_the_server_for_commands_and_ignores_stale_replies() {
    let (mut app, id) = app_with_tab();
    type_text(&mut app, id, "/gamem");
    assert_eq!(key(&mut app, TAB), "/gamem", "waits for the server");
    let Some(LinkCmd::Suggest {
        id: asked, text, ..
    }) = app.pending.pop()
    else {
        panic!("no suggestion request: {:?}", app.pending)
    };
    assert_eq!(text, "/gamem");
    let reply = |app: &mut App, want: i32, start, end, matches: &[&str]| {
        let _ = app.update(Message::Link(LinkEvent::Tab(
            id,
            TabEvent::Suggestions {
                id: want,
                start,
                end,
                matches: matches.iter().map(|m| (*m).into()).collect(),
            },
        )));
        app.tab(id).unwrap().draft.clone()
    };
    assert_eq!(
        reply(&mut app, asked, 1, 6, &["gamemode", "gamerule"]),
        "/gamemode"
    );
    assert_eq!(
        key(&mut app, TAB),
        "/gamerule",
        "cycles without asking again"
    );
    assert!(app.pending.is_empty());

    // A reply that arrives after more typing is dropped.
    type_text(&mut app, id, "/gi");
    key(&mut app, TAB);
    let Some(LinkCmd::Suggest { id: asked, .. }) = app.pending.pop() else {
        panic!("no second request")
    };
    type_text(&mut app, id, "/giv");
    assert_eq!(reply(&mut app, asked, 1, 3, &["give"]), "/giv");
}

fn chat(app: &mut App, id: TabId, sender: &str, body: &str, chat_type: Option<&str>) {
    let line = format!("<{sender}> {body}");
    let incoming = chat::Incoming {
        spans: vec![mvmcc_chat::Span {
            text: line.clone(),
            ..Default::default()
        }],
        target: None,
        from_player: true,
        sender: Some(mvmcc_core::ChatSender {
            name: sender.into(),
            display: sender.into(),
        }),
        content: Some(line.len() - body.len()..line.len()),
        chat_type: chat_type.map(str::to_string),
    };
    let _ = app.update(Message::Link(LinkEvent::Tab(id, TabEvent::Chat(incoming))));
}

#[test]
fn mentions_follow_the_servers_options() {
    let (mut app, id) = app_with_tab();
    let last = |app: &App| app.tab(id).unwrap().lines.last().unwrap().mention;
    chat(&mut app, id, "Steve", "hi tester", None);
    assert!(last(&app), "the account's name is a mention by default");
    assert_eq!(
        app.tab(id).unwrap().lines.last().unwrap().highlights,
        [3..9]
    );
    chat(&mut app, id, "Tester", "hi Tester", None);
    assert!(!last(&app), "our own line");

    let index = app.server_index("127.0.0.1").unwrap();
    let _ = app.update(Message::ShowServerOptions(index));
    let _ = app.update(Message::HighlightName(false));
    let _ = app.update(Message::Keywords("build team, ".into()));
    assert_eq!(
        app.keywords_draft, "build team, ",
        "the box keeps what was typed"
    );
    assert_eq!(app.settings.servers[index].alerts.keywords, ["build team"]);
    chat(&mut app, id, "Steve", "hi tester", None);
    assert!(!last(&app));
    chat(&mut app, id, "Steve", "Build Team meeting", None);
    assert!(last(&app));
    // A whisper to us is a mention even without a keyword; ours to others never is.
    chat(&mut app, id, "Steve", "psst", Some(chat::WHISPER_IN));
    assert!(last(&app));
    chat(
        &mut app,
        id,
        "Steve",
        "build team?",
        Some(chat::WHISPER_OUT),
    );
    assert!(!last(&app));
}

#[test]
fn notifications_only_when_the_tab_is_not_in_front() {
    let (mut app, id) = app_with_tab();
    chat(&mut app, id, "Steve", "hi tester", None);
    assert!(
        app.last_notification.is_none(),
        "window and tab are in front"
    );

    let _ = app.update(Message::WindowFocused(false));
    chat(&mut app, id, "Steve", "hi tester", None);
    assert!(app.last_notification.is_none(), "opt-in");
    let index = app.server_index("127.0.0.1").unwrap();
    let _ = app.update(Message::ShowTab(id));
    let _ = app.update(Message::ShowServerOptions(index));
    let _ = app.update(Message::Notify(true));
    let _ = app.update(Message::ShowTab(id));
    app.tab_mut(id).unwrap().notified_at = None;
    chat(&mut app, id, "Steve", "hi tester", None);
    let (tab, title, text) = app.last_notification.take().expect("notified");
    assert_eq!(tab, id);
    assert_eq!(title, "Tester on Local");
    assert_eq!(text, "<Steve> hi tester");
    chat(&mut app, id, "Steve", "tester again", None);
    assert!(app.last_notification.is_none(), "one per burst");

    // Another view in front: the tab's dot turns to a mention until it is opened.
    let _ = app.update(Message::WindowFocused(true));
    let _ = app.update(Message::ShowServers);
    app.tab_mut(id).unwrap().notified_at = None;
    chat(&mut app, id, "Steve", "tester?", None);
    assert!(app.last_notification.is_some());
    assert!(app.tab(id).unwrap().mentioned);
    let _ = app.update(Message::NotificationClicked(id));
    assert_eq!(app.view, View::Tab(id));
    assert!(!app.tab(id).unwrap().mentioned);

    // The global switch silences it, and gives it back.
    let notified = |app: &mut App| {
        app.last_notification = None;
        app.tab_mut(id).unwrap().notified_at = None;
        chat(app, id, "Steve", "tester!", None);
        assert!(app.tab(id).unwrap().lines.last().unwrap().mention);
        app.last_notification.is_some()
    };
    let _ = app.update(Message::ShowServers);
    let _ = app.update(Message::Notifications(false));
    assert!(!notified(&mut app));
    let _ = app.update(Message::Notifications(true));
    assert!(notified(&mut app));

    // Switched off for this account on this server: the highlight stays.
    let _ = app.update(Message::ShowTab(id));
    let _ = app.update(Message::ShowServerOptions(index));
    let _ = app.update(Message::Notify(false));
    assert!(!notified(&mut app));
    // It was this account's setting only.
    let server = &app.settings.servers[index];
    let me = Who::Offline("Tester".into()).key();
    assert_eq!(server.notify.get(&me), Some(&false));
    assert_eq!(server.notify.len(), 1);
}

#[test]
fn new_servers_start_with_the_server_defaults() {
    let (mut app, _) = app_with_tab();
    let _ = app.update(Message::ShowSettings);
    let _ = app.update(Message::ShowSettingsTab(SettingsTab::ServerDefaults));
    for change in [
        DefaultChange::HighlightName(false),
        DefaultChange::Keywords("raid, ".into()),
        DefaultChange::Notify(true),
        DefaultChange::StayActive(true),
        DefaultChange::AutoReconnect(false),
        DefaultChange::WhisperThreads(true),
    ] {
        let _ = app.update(Message::Default(change));
    }
    assert_eq!(app.default_keywords_draft, "raid, ");
    let index = app.remember_server("New", "new.example");
    let new = &app.settings.servers[index];
    assert!(!new.alerts.highlight_name);
    assert_eq!(new.alerts.keywords, ["raid"]);
    assert!(new.notifies("anyone") && new.stay_active && !new.auto_reconnect);
    assert!(new.whispers_for("anyone").threads);
    // The one saved before keeps its own.
    let old = &app.settings.servers[0];
    assert!(old.alerts.highlight_name && old.auto_reconnect && !old.stay_active);
    assert!(!old.notifies("anyone") && !old.whispers_for("anyone").threads);
}

/// A tab that has joined (got to play) and is online.
fn joined_tab() -> (App, TabId) {
    let (mut app, id) = app_with_tab();
    app.tab_mut(id).unwrap().phase = Phase::Joining;
    let _ = app.update(Message::Link(LinkEvent::Tab(
        id,
        TabEvent::Status("play".into()),
    )));
    app.pending.clear();
    (app, id)
}

fn tab_event(app: &mut App, id: TabId, event: TabEvent) {
    let _ = app.update(Message::Link(LinkEvent::Tab(id, event)));
}

fn failed(kind: mvmcc_core::ErrorKind) -> TabEvent {
    TabEvent::Failed {
        kind,
        message: "gone".into(),
    }
}

fn connects(app: &App) -> usize {
    app.pending
        .iter()
        .filter(|cmd| matches!(cmd, LinkCmd::Connect { .. }))
        .count()
}

#[test]
fn a_dropped_connection_reconnects_on_a_growing_backoff() {
    use mvmcc_core::ErrorKind;
    let (mut app, id) = joined_tab();
    let start = Instant::now();
    tab_event(&mut app, id, failed(ErrorKind::Closed));
    let first = app.tab(id).unwrap().retry_at.expect("retry planned");
    let wait = first - start;
    // Retry 1: 2 s ±20 %.
    assert!(
        (Duration::from_millis(1_500)..=Duration::from_millis(2_500)).contains(&wait),
        "{wait:?}"
    );
    // Not yet due: nothing happens.
    let _ = app.update(Message::RetryTick(first - Duration::from_millis(100)));
    assert_eq!(connects(&app), 0);
    // Due: it connects.
    let _ = app.update(Message::RetryTick(first));
    assert_eq!(connects(&app), 1);
    assert_eq!(app.tab(id).unwrap().phase, Phase::Connecting);
    assert!(app.tab(id).unwrap().retry_at.is_none());
    // Still down (refused while joining): it keeps trying, waiting longer.
    let again = Instant::now();
    tab_event(&mut app, id, failed(ErrorKind::Refused));
    let second = app.tab(id).unwrap().retry_at.expect("second retry") - again;
    assert!(
        (Duration::from_millis(3_000)..=Duration::from_millis(5_000)).contains(&second),
        "{second:?}"
    );
    // Back in play but dropped at once: the delay keeps growing.
    let rejoin = |app: &mut App| {
        let _ = app.update(Message::RetryTick(
            Instant::now() + Duration::from_secs(120),
        ));
        app.tab_mut(id).unwrap().phase = Phase::Joining;
        tab_event(app, id, TabEvent::Status("play".into()));
    };
    rejoin(&mut app);
    tab_event(&mut app, id, failed(ErrorKind::Closed));
    assert_eq!(app.tab(id).unwrap().retries, 3);
    // A session that held starts it over.
    rejoin(&mut app);
    app.tab_mut(id).unwrap().joined_at = Instant::now().checked_sub(mvmcc_core::STABLE_AFTER);
    tab_event(&mut app, id, failed(ErrorKind::Closed));
    assert_eq!(app.tab(id).unwrap().retries, 1);
}

#[test]
fn any_end_but_a_login_elsewhere_reconnects() {
    use mvmcc_core::ErrorKind;
    let kick = |key: Option<&str>| TabEvent::Kicked {
        spans: Vec::new(),
        key: key.map(str::to_string),
    };
    let retries = |event: TabEvent| {
        let (mut app, id) = joined_tab();
        tab_event(&mut app, id, event);
        app.tab(id).unwrap().retry_at.is_some()
    };
    assert!(!retries(kick(Some("multiplayer.disconnect.banned"))));
    assert!(!retries(kick(Some(
        "multiplayer.disconnect.not_whitelisted"
    ))));
    assert!(retries(kick(Some(
        "multiplayer.disconnect.server_shutdown"
    ))));
    assert!(retries(kick(None)));
    assert!(retries(failed(ErrorKind::TimedOut)));
    assert!(retries(failed(ErrorKind::Auth)));
    assert!(retries(failed(ErrorKind::UnknownHost)));
    assert!(!retries(kick(Some(mvmcc_core::DUPLICATE_LOGIN_KEY))));

    // A server that was never reached isn't retried.
    let (mut app, id) = app_with_tab();
    let _ = app.update(Message::Reconnect(id));
    tab_event(&mut app, id, failed(ErrorKind::Refused));
    assert!(app.tab(id).unwrap().retry_at.is_none());
}

#[test]
fn auto_reconnect_follows_the_servers_option() {
    let (mut app, id) = joined_tab();
    let index = app.server_index("127.0.0.1:25565").unwrap();
    assert!(app.settings.servers[index].auto_reconnect);
    // Switched off during a countdown: it stops.
    tab_event(&mut app, id, failed(mvmcc_core::ErrorKind::Closed));
    let _ = app.update(Message::ShowServerOptions(index));
    let _ = app.update(Message::AutoReconnect(false));
    assert!(app.tab(id).unwrap().retry_at.is_none());
    // And the next drop isn't retried.
    let _ = app.update(Message::Reconnect(id));
    tab_event(&mut app, id, TabEvent::Status("play".into()));
    tab_event(&mut app, id, failed(mvmcc_core::ErrorKind::Closed));
    assert!(app.tab(id).unwrap().retry_at.is_none());
}

#[test]
fn a_tabs_chat_and_client_lines_are_logged() {
    use crate::chat::Incoming;
    let (mut app, id) = joined_tab();
    chatlog::LOGGED.with_borrow_mut(Vec::clear);
    let spans = vec![mvmcc_chat::Span {
        text: "<Steve> hello".into(),
        ..Default::default()
    }];
    tab_event(
        &mut app,
        id,
        TabEvent::Chat(Incoming {
            spans,
            from_player: true,
            ..Default::default()
        }),
    );
    tab_event(&mut app, id, failed(mvmcc_core::ErrorKind::Closed));
    let logged = chatlog::LOGGED.with_borrow(Clone::clone);
    assert_eq!(logged.len(), 2, "{logged:?}");
    assert_eq!(logged[0], "[Tester@127.0.0.1:25565] <Steve> hello");
    assert!(
        logged[1].starts_with("[Tester@127.0.0.1:25565] "),
        "{logged:?}"
    );
}

#[test]
fn only_the_latest_log_search_is_shown() {
    let (mut app, _) = app_with_tab();
    let _ = app.update(Message::ShowLogs);
    assert_eq!(app.view, View::Logs);
    let _ = app.update(Message::LogQuery("old".into()));
    let _ = app.update(Message::SearchLogs);
    let _ = app.update(Message::LogQuery("new".into()));
    let _ = app.update(Message::LogResults("old".into(), Default::default()));
    assert!(app.log_results.is_none());
    let _ = app.update(Message::LogResults("new".into(), Default::default()));
    assert!(app.log_results.is_some() && !app.log_searching);
}

/// A chat line as Core delivers it: a vanilla whisper has a chat type.
fn whisper_line(app: &mut App, id: TabId, text: &str, chat_type: Option<&str>, other: &str) {
    let incoming = chat::Incoming {
        spans: vec![mvmcc_chat::Span {
            text: text.into(),
            ..Default::default()
        }],
        from_player: chat_type.is_some(),
        sender: (chat_type == Some(chat::WHISPER_IN)).then(|| mvmcc_core::ChatSender {
            name: other.into(),
            display: other.into(),
        }),
        target: (chat_type == Some(chat::WHISPER_OUT)).then(|| other.to_string()),
        chat_type: chat_type.map(str::to_string),
        ..Default::default()
    };
    tab_event(app, id, TabEvent::Chat(incoming));
}

fn visible(app: &App, id: TabId) -> usize {
    app.tab(id).unwrap().visible_lines().count()
}

fn sent(app: &App) -> Option<&str> {
    app.pending.iter().rev().find_map(|cmd| match cmd {
        LinkCmd::Chat { text, .. } => Some(text.as_str()),
        _ => None,
    })
}

#[test]
fn clicked_commands_never_go_out_as_typed_chat() {
    let (mut app, id) = app_with_tab();
    let click = |command: &str| Click::RunCommand(command.into());
    let _ = app.update(Message::ChatClick(id, click("msg Alex hi")));
    // Typed chat would sign the message argument with our key.
    assert_eq!(sent(&app), None, "never as Chat");
    assert!(matches!(
        app.pending.last(),
        Some(LinkCmd::ClickCommand { command, .. }) if command == "/msg Alex hi"
    ));

    // Core held it back: it lands in an empty chat box, with a note saying why.
    tab_event(&mut app, id, TabEvent::CommandHeld("/msg Alex hi".into()));
    let tab = app.tab(id).unwrap();
    assert_eq!(tab.draft, "/msg Alex hi");
    assert!(matches!(
        &tab.lines.last().unwrap().kind,
        Kind::Note(note) if note.contains("/msg Alex hi") && note.contains("signed as you")
    ));

    // What the user was typing is never replaced.
    type_text(&mut app, id, "my own words");
    tab_event(&mut app, id, TabEvent::CommandHeld("/me waves".into()));
    assert_eq!(app.tab(id).unwrap().draft, "my own words");
}

#[test]
fn whispers_get_threads_only_where_switched_on() {
    let (mut app, id) = app_with_tab();
    let incoming = Some(chat::WHISPER_IN);
    whisper_line(&mut app, id, "Alex whispers to you: hi", incoming, "Alex");
    assert!(app.tab(id).unwrap().threads.is_empty(), "off by default");

    let index = app.server_index("127.0.0.1:25565").unwrap();
    let _ = app.update(Message::ShowTab(id));
    let _ = app.update(Message::ShowServerOptions(index));
    let _ = app.update(Message::WhisperThreads(true));
    let _ = app.update(Message::ShowTab(id));

    whisper_line(&mut app, id, "Alex whispers to you: yo", incoming, "Alex");
    let out = Some(chat::WHISPER_OUT);
    whisper_line(&mut app, id, "You whisper to steve: hello", out, "steve");
    whisper_line(&mut app, id, "Alex joined the game", None, "");
    let tab = app.tab(id).unwrap();
    let names: Vec<&str> = tab.threads.iter().map(|t| t.name.as_str()).collect();
    // Spelled as the player list spells them.
    assert_eq!(names, ["Alex", "Steve"]);
    assert!(tab.threads[0].unread);

    let all = visible(&app, id);
    let _ = app.update(Message::Draft(id, "for everyone".into()));
    let _ = app.update(Message::ShowThread(id, Some("Alex".into())));
    assert_eq!(visible(&app, id), 1);
    assert!(!app.tab(id).unwrap().threads[0].unread);
    // The unsent text for all chat doesn't follow into the conversation.
    assert_eq!(app.tab(id).unwrap().draft, "");
    let _ = app.update(Message::Draft(id, "psst".into()));
    let _ = app.update(Message::Send(id));
    assert_eq!(sent(&app), Some("/msg Alex psst"));
    let _ = app.update(Message::Draft(id, "/list".into()));
    let _ = app.update(Message::Send(id));
    assert_eq!(sent(&app), Some("/list"));

    let _ = app.update(Message::ShowThread(id, None));
    assert_eq!(app.tab(id).unwrap().draft, "for everyone");
    assert_eq!(visible(&app, id), all);

    // Another account on the same server has its own setting.
    let other = Who::Offline("Admin".into());
    assert!(app.whisper_options("127.0.0.1:25565", &other).is_none());

    // Switched off while a conversation is open: back to all chat.
    let _ = app.update(Message::ShowThread(id, Some("Alex".into())));
    let _ = app.update(Message::ShowServerOptions(index));
    let _ = app.update(Message::WhisperThreads(false));
    assert!(app.tab(id).unwrap().thread.is_none());
}

#[test]
fn a_servers_own_whisper_format_is_followed() {
    let (mut app, id) = app_with_tab();
    let index = app.server_index("127.0.0.1:25565").unwrap();
    let _ = app.update(Message::ShowTab(id));
    let _ = app.update(Message::ShowServerOptions(index));
    let _ = app.update(Message::WhisperThreads(true));
    let _ = app.update(Message::WhisperIncoming("[{name} -> me] {message}".into()));
    let _ = app.update(Message::ShowTab(id));
    whisper_line(&mut app, id, "[Alex -> me] hi", None, "");
    let tab = app.tab(id).unwrap();
    assert_eq!(tab.threads.len(), 1);
    let line = tab.lines.last().unwrap();
    // Treated as a whisper throughout: styled, and a mention.
    assert!(matches!(line.kind, Kind::Whisper(_)) && line.mention);
    // The same words typed by a player are not.
    let mut typed = chat::Incoming {
        spans: vec![mvmcc_chat::Span {
            text: "[Steve -> me] fake".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    typed.from_player = true;
    tab_event(&mut app, id, TabEvent::Chat(typed));
    assert_eq!(app.tab(id).unwrap().threads.len(), 1);
}

#[test]
fn cancel_stops_the_reconnect() {
    let (mut app, id) = joined_tab();
    tab_event(&mut app, id, failed(mvmcc_core::ErrorKind::Closed));
    assert!(app.tab(id).unwrap().retry_at.is_some());
    let _ = app.update(Message::CancelRetry(id));
    assert!(app.tab(id).unwrap().retry_at.is_none());
    let _ = app.update(Message::RetryTick(
        Instant::now() + Duration::from_secs(120),
    ));
    assert_eq!(connects(&app), 0);
    assert_eq!(app.tab(id).unwrap().phase, Phase::Offline);
}

#[test]
fn disconnects_explain_themselves_and_offer_reconnect() {
    let (mut app, id) = app_with_tab();
    let event = |app: &mut App, event| {
        let _ = app.update(Message::Link(LinkEvent::Tab(id, event)));
    };
    let reason = vec![mvmcc_chat::Span {
        text: "Kicked by an operator".into(),
        ..Default::default()
    }];
    event(
        &mut app,
        TabEvent::Kicked {
            spans: reason.clone(),
            key: None,
        },
    );
    let tab = app.tab(id).unwrap();
    assert_eq!(tab.phase, Phase::Offline);
    let Some(Kind::Problem(problem)) = tab.lines.last().map(|l| &l.kind) else {
        panic!("no problem line")
    };
    assert_eq!(problem.title, "Disconnected by the server");
    assert_eq!(problem.detail, reason);
    assert_eq!(tab.ended.as_ref(), Some(problem));
    // The socket closing behind the kick doesn't add a second line.
    let lines = tab.lines.len();
    event(
        &mut app,
        TabEvent::Failed {
            kind: mvmcc_core::ErrorKind::Closed,
            message: "connection closed".into(),
        },
    );
    assert_eq!(app.tab(id).unwrap().lines.len(), lines);

    // Reconnect clears the reason; a refused connection while joining explains itself.
    let _ = app.update(Message::Reconnect(id));
    assert!(app.tab(id).unwrap().ended.is_none());
    event(
        &mut app,
        TabEvent::Failed {
            kind: mvmcc_core::ErrorKind::Refused,
            message: "No connection could be made (os error 10061)".into(),
        },
    );
    let tab = app.tab(id).unwrap();
    let ended = tab.ended.as_ref().unwrap();
    assert_eq!(ended.title, "Couldn't connect");
    assert_eq!(
        mvmcc_chat::spans_to_plain(&ended.detail),
        "Nothing is accepting connections at 127.0.0.1:25565."
    );
}

#[test]
fn only_plain_web_links_open() {
    assert!(is_web_url("https://example.com/a?b=c&d=e"));
    assert!(is_web_url("HTTP://example.com"));
    for bad in [
        "javascript:alert(1)",
        "file:///C:/Windows/System32/calc.exe",
        "https://",
        "https://example.com/\" & calc",
        "https://example.com/ x",
        "https://example.com/
x",
        "ms-settings:",
    ] {
        assert!(!is_web_url(bad), "{bad}");
    }
}

#[test]
fn right_clicking_a_line_copies_it_and_marks_it_for_a_moment() {
    let (mut app, id) = app_with_tab();
    let _ = app.update(Message::ShowTab(id));
    app.tab_mut(id).unwrap().lines.clear();
    chat(&mut app, id, "Steve", "copy me", None);
    let line = app.tab(id).unwrap().lines.last().unwrap();
    assert_eq!(line.kind.text(), "<Steve> copy me");
    let (line, time) = (line.id, line.at.format("%H:%M").to_string());

    use iced::mouse::{Button, Event as Mouse};
    use iced::{Event, Settings};
    let messages = {
        let mut sim =
            iced_test::Simulator::with_size(Settings::default(), (900.0, 600.0), app.view());
        // Rich text can't be searched for: the time is on the same row.
        let found = sim.find(time.as_str()).expect("line on screen");
        sim.point_at(found.visible_bounds().unwrap().center());
        sim.simulate([Event::Mouse(Mouse::ButtonPressed(Button::Right))]);
        sim.into_messages().collect::<Vec<_>>()
    };
    assert!(
        matches!(messages[..], [Message::CopyLine(t, l)] if t == id && l == line),
        "{messages:?}"
    );

    let _ = app.update(Message::CopyLine(id, line));
    assert_eq!(app.copied, Some((id, line)));
    // An older mark's timer leaves a newer one alone.
    let _ = app.update(Message::CopyDone(id, line + 1));
    assert_eq!(app.copied, Some((id, line)));
    let _ = app.update(Message::CopyDone(id, line));
    assert_eq!(app.copied, None);
}

#[test]
fn servers_move_and_take_a_group() {
    let (mut app, _) = app_with_tab();
    let first = app.settings.servers[0].address.clone();
    app.remember_server("Other", "other.example.net");
    app.selected = Some(0);
    let _ = app.update(Message::MoveServer(0, true));
    assert_eq!(app.selected, Some(0), "can't move past the top");
    let _ = app.update(Message::MoveServer(0, false));
    assert_eq!(app.settings.servers[1].address, first);
    assert_eq!(app.selected, Some(1));
    let _ = app.update(Message::MoveServer(1, false));
    assert_eq!(app.settings.servers[1].address, first, "nor the bottom");

    let _ = app.update(Message::EditServer(1));
    let _ = app.update(Message::FormGroup(" Friends ".into()));
    let _ = app.update(Message::FormSave);
    assert_eq!(app.settings.servers[1].group, "Friends");
}

#[test]
fn a_burst_of_lines_is_spread_out_and_dropped_with_the_connection() {
    let (mut app, id) = app_with_tab();
    let chats = |app: &mut App| {
        app.pending
            .drain(..)
            .filter(|cmd| matches!(cmd, LinkCmd::Chat { .. }))
            .count()
    };
    for n in 0..8 {
        app.tab_mut(id).unwrap().draft = format!("line {n}");
        let _ = app.update(Message::Send(id));
    }
    assert_eq!(chats(&mut app), SPAM_BURST);
    assert_eq!(app.tab(id).unwrap().outbox.len(), 3);
    let later = std::time::Instant::now() + SPAM_WINDOW + std::time::Duration::from_secs(1);
    let _ = app.update(Message::OutboxTick(later));
    assert_eq!(chats(&mut app), 3);
    assert!(app.tab(id).unwrap().outbox.is_empty());
    app.tab_mut(id).unwrap().sent_at.clear();

    for n in 0..8 {
        app.tab_mut(id).unwrap().draft = format!("again {n}");
        let _ = app.update(Message::Send(id));
    }
    assert_eq!(app.tab(id).unwrap().outbox.len(), 3);
    let problem = crate::problem::failed(mvmcc_core::ErrorKind::Closed, "", "x", false);
    app.tab_mut(id).unwrap().go_offline(problem);
    assert!(app.tab(id).unwrap().outbox.is_empty());
}

#[test]
fn the_new_messages_divider_marks_where_the_tab_was_left() {
    let (mut app, id) = app_with_tab();
    let _ = app.update(Message::ShowTab(id));
    chat(&mut app, id, "Alex", "seen", None);
    assert_eq!(app.tab(id).unwrap().divider, None);
    let _ = app.update(Message::ShowServers);
    chat(&mut app, id, "Alex", "first new", None);
    let first = app.tab(id).unwrap().lines.last().unwrap().id;
    chat(&mut app, id, "Alex", "second new", None);
    assert_eq!(app.tab(id).unwrap().divider, Some(first));
    // Back and away again: the next unread run starts a new divider.
    let _ = app.update(Message::ShowTab(id));
    let _ = app.update(Message::ShowServers);
    chat(&mut app, id, "Alex", "third new", None);
    let third = app.tab(id).unwrap().lines.last().unwrap().id;
    assert_eq!(app.tab(id).unwrap().divider, Some(third));
}

#[test]
fn open_tabs_come_back_for_signed_in_accounts_unless_switched_off() {
    let (mut app, _) = app_with_tab();
    app.tabs.clear();
    let account = crate::store::Account {
        id: "abc".into(),
        name: "Alex".into(),
    };
    app.accounts = vec![account.clone()];
    app.settings.no_reopen = false;
    app.settings.open_tabs = vec![
        ("play.example.net".into(), "abc".into()),
        ("gone.example.net".into(), "someone-else".into()),
    ];
    app.reopen_tabs();
    assert_eq!(app.tabs.len(), 1);
    assert_eq!(app.tabs[0].address, "play.example.net");
    assert_eq!(app.tabs[0].who.key(), "abc");
    assert_eq!(app.tabs[0].phase, Phase::Connecting);

    // Closing it takes it off the list.
    let id = app.tabs[0].id;
    let _ = app.update(Message::CloseTab(id));
    assert!(app.settings.open_tabs.is_empty());

    app.settings.open_tabs = vec![("play.example.net".into(), "abc".into())];
    app.settings.no_reopen = true;
    app.reopen_tabs();
    assert!(app.tabs.is_empty());
}

#[test]
fn a_muted_tab_has_no_dot_and_no_notification() {
    let (mut app, id) = app_with_tab();
    let index = app.server_index("127.0.0.1").unwrap();
    let _ = app.update(Message::ShowServerOptions(index));
    let _ = app.update(Message::Notify(true));
    let _ = app.update(Message::ShowServers);
    let _ = app.update(Message::ToggleMute(id));
    chat(&mut app, id, "Steve", "hi tester", None);
    let tab = app.tab(id).unwrap();
    assert!(tab.lines.last().unwrap().mention);
    assert!(!tab.unread && !tab.mentioned);
    assert!(app.last_notification.is_none());

    let _ = app.update(Message::ToggleMute(id));
    chat(&mut app, id, "Steve", "tester?", None);
    assert!(app.tab(id).unwrap().mentioned);
    assert!(app.last_notification.is_some());
}

#[test]
fn ignored_players_are_not_shown_until_unignored() {
    let (mut app, id) = app_with_tab();
    let _ = app.update(Message::ShowTab(id));
    app.tab_mut(id).unwrap().lines.clear();
    let shown = |app: &App| {
        let lines = &app.tab(id).unwrap().lines;
        lines
            .iter()
            .filter(|l| !matches!(l.kind, Kind::Note(_)))
            .map(|l| l.kind.text())
            .collect::<Vec<_>>()
    };

    let _ = app.update(Message::ToggleIgnore(id, "steve".into()));
    assert_eq!(app.settings.servers[0].ignored, ["steve"]);
    chat(&mut app, id, "Steve", "spam", None);
    chat(&mut app, id, "Steve", "psst", Some(chat::WHISPER_IN));
    chat(&mut app, id, "Alex", "hello", None);
    assert_eq!(shown(&app), ["<Alex> hello"]);
    // Nothing from them leaves a mark either.
    assert!(app.tab(id).unwrap().threads.is_empty());
    assert!(!app.tab(id).unwrap().mentioned);

    // Again, in any case, to stop.
    let _ = app.update(Message::ToggleIgnore(id, "STEVE".into()));
    assert!(app.settings.servers[0].ignored.is_empty());
    chat(&mut app, id, "Steve", "back", None);
    assert_eq!(shown(&app), ["<Alex> hello", "<Steve> back"]);

    // An ignored account stays ignored under a new name.
    let _ = app.update(Message::ToggleIgnore(id, "Steve".into()));
    assert_eq!(app.settings.servers[0].ignored_ids[0].0, "id-Steve");
    app.tab_mut(id).unwrap().players[0].name = "Steve2".into();
    chat(&mut app, id, "Steve2", "renamed", None);
    assert_eq!(shown(&app), ["<Alex> hello", "<Steve> back"]);
    let _ = app.update(Message::ToggleIgnore(id, "Steve2".into()));
    assert!(app.settings.servers[0].ignored.is_empty());
    assert!(app.settings.servers[0].ignored_ids.is_empty());
    app.tab_mut(id).unwrap().players[0].name = "Steve".into();

    // Ourselves can't be ignored.
    let _ = app.update(Message::ToggleIgnore(id, "tester".into()));
    assert!(app.settings.servers[0].ignored.is_empty());

    // The options page edits the same list.
    let _ = app.update(Message::ShowServerOptions(0));
    let _ = app.update(Message::Ignored("Alex, ".into()));
    assert_eq!(app.settings.servers[0].ignored, ["Alex"]);
    assert_eq!(app.ignored_draft, "Alex, ");
}

#[test]
fn shortcuts_switch_and_close_tabs() {
    let (mut app, first) = app_with_tab();
    let who = Who::Offline("Tester".into());
    let second = app.add_tab("Other".into(), "127.0.0.2:25565".into(), who);
    let press = |app: &mut App, shortcut| {
        let _ = app.update(Message::Shortcut(shortcut));
        app.view
    };
    let _ = app.update(Message::ShowServers);
    assert_eq!(press(&mut app, Shortcut::NextTab), View::Tab(first));
    assert_eq!(press(&mut app, Shortcut::NextTab), View::Tab(second));
    assert_eq!(press(&mut app, Shortcut::NextTab), View::Tab(first));
    assert_eq!(press(&mut app, Shortcut::PreviousTab), View::Tab(second));
    assert_eq!(press(&mut app, Shortcut::Tab(0)), View::Tab(first));
    // No tab at that number: nothing happens.
    assert_eq!(press(&mut app, Shortcut::Tab(8)), View::Tab(first));
    // Not under the account menu.
    app.menu_open = true;
    assert_eq!(press(&mut app, Shortcut::CloseTab), View::Tab(first));
    app.menu_open = false;
    press(&mut app, Shortcut::CloseTab);
    assert!(app.tab(first).is_none());
    assert_eq!(app.tabs.len(), 1);
}

#[test]
fn find_shows_only_the_matching_lines_until_closed() {
    let (mut app, id) = app_with_tab();
    let _ = app.update(Message::ShowTab(id));
    app.tab_mut(id).unwrap().lines.clear();
    chat(&mut app, id, "Steve", "the Diamond is here", None);
    chat(&mut app, id, "Alex", "no luck", None);
    let shown = |app: &App| {
        let lines = app.tab(id).unwrap().visible_lines();
        lines.map(|l| l.kind.text()).collect::<Vec<_>>()
    };
    let _ = app.update(Message::Shortcut(Shortcut::Find));
    assert_eq!(shown(&app).len(), 2);
    let _ = app.update(Message::Find(id, "diamond".into()));
    assert_eq!(shown(&app), ["<Steve> the Diamond is here"]);
    // The sender counts too.
    let _ = app.update(Message::Find(id, "ALEX".into()));
    assert_eq!(shown(&app), ["<Alex> no luck"]);
    let _ = app.update(Message::Shortcut(Shortcut::Escape));
    assert_eq!(app.tab(id).unwrap().find, None);
    assert_eq!(shown(&app).len(), 2);

    // Sending closes it, so the sent line can be seen.
    let _ = app.update(Message::Shortcut(Shortcut::Find));
    type_text(&mut app, id, "hi");
    let _ = app.update(Message::Send(id));
    assert_eq!(app.tab(id).unwrap().find, None);

    assert_eq!(chat::find_ranges("Abab ab", "AB"), [0..2, 2..4, 5..7]);
    assert_eq!(chat::find_ranges("Über über", "über"), [0..5, 6..11]);
    assert!(chat::find_ranges("abc", "").is_empty());
}

#[test]
fn keys_map_to_shortcuts() {
    use iced::keyboard::key::{Code, Named, Physical};
    use iced::keyboard::{Event, Key, Location, Modifiers};
    let press = |key: Key, code: Code, modifiers: Modifiers| {
        let event = iced::Event::Keyboard(Event::KeyPressed {
            key: key.clone(),
            modified_key: key,
            physical_key: Physical::Code(code),
            location: Location::Standard,
            modifiers,
            text: None,
            repeat: false,
        });
        let window = iced::window::Id::unique();
        match super::shortcut_key(event, iced::event::Status::Ignored, window) {
            Some(Message::Shortcut(shortcut)) => Some(shortcut),
            _ => None,
        }
    };
    let letter = |c: &str| Key::Character(c.into());
    let (ctrl, shift) = (Modifiers::CTRL, Modifiers::SHIFT);
    let tab = Key::Named(Named::Tab);
    assert_eq!(press(tab.clone(), Code::Tab, ctrl), Some(Shortcut::NextTab));
    assert_eq!(
        press(tab.clone(), Code::Tab, ctrl | shift),
        Some(Shortcut::PreviousTab)
    );
    // Plain Tab completes names.
    assert_eq!(press(tab, Code::Tab, Modifiers::empty()), None);
    assert_eq!(press(letter("f"), Code::KeyF, ctrl), Some(Shortcut::Find));
    assert_eq!(
        press(letter("w"), Code::KeyW, ctrl),
        Some(Shortcut::CloseTab)
    );
    assert_eq!(
        press(letter("1"), Code::Digit1, ctrl),
        Some(Shortcut::Tab(0))
    );
    assert_eq!(
        press(letter("9"), Code::Digit9, ctrl),
        Some(Shortcut::Tab(8))
    );
    // A Russian layout: the key where F is.
    assert_eq!(press(letter("а"), Code::KeyF, ctrl), Some(Shortcut::Find));
    // AltGr, which Windows reports as Ctrl+Alt, is typing.
    assert_eq!(press(letter("w"), Code::KeyW, ctrl | Modifiers::ALT), None);
    assert_eq!(press(letter("w"), Code::KeyW, Modifiers::empty()), None);
}

#[test]
fn a_stay_active_command_runs_only_after_a_quiet_spell() {
    let (mut app, id) = joined_tab();
    let index = app.server_index("127.0.0.1:25565").unwrap();
    let _ = app.update(Message::ShowServerOptions(index));
    assert_eq!(app.stay_every_draft, "300");
    let _ = app.update(Message::StayActive(true));
    // Switched on, the command is there to see.
    assert_eq!(app.settings.servers[index].stay_active_command, "/list");
    let _ = app.update(Message::StayActiveCommand("/ping".into()));
    let _ = app.update(Message::StayActiveEvery("60".into()));
    app.pending.clear();
    let sent = |app: &mut App| {
        let commands = app.pending.drain(..);
        commands
            .filter_map(|cmd| match cmd {
                LinkCmd::Chat { text, .. } => Some(text),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let start = std::time::Instant::now();
    let at = |app: &mut App, secs: u64| {
        let now = start + std::time::Duration::from_secs(secs);
        let _ = app.update(Message::StayActiveTick(now));
        sent(app)
    };
    assert!(at(&mut app, 0).is_empty());
    assert!(at(&mut app, 59).is_empty());
    assert_eq!(at(&mut app, 60), ["/ping"]);
    assert!(at(&mut app, 61).is_empty());
    assert_eq!(at(&mut app, 120), ["/ping"]);

    // Editing starts the wait over, and plain text is never sent.
    let _ = app.update(Message::StayActiveCommand("hello".into()));
    assert!(at(&mut app, 500).is_empty());
    assert!(at(&mut app, 900).is_empty());

    // Dead or offline: nothing.
    let _ = app.update(Message::StayActiveCommand("/ping".into()));
    app.tab_mut(id).unwrap().phase = Phase::Offline;
    assert!(at(&mut app, 1000).is_empty());
    assert!(at(&mut app, 2000).is_empty());

    // Out of range is held to it.
    assert_eq!(store::stay_active_secs(1), 5);
    assert_eq!(store::stay_active_secs(0), 300);
}

#[test]
fn the_action_bar_is_a_strip_not_a_chat_line() {
    let (mut app, id) = joined_tab();
    chatlog::LOGGED.with_borrow_mut(Vec::clear);
    let lines = app.tab(id).unwrap().lines.len();
    let bar = |text: &str| {
        TabEvent::Overlay(vec![mvmcc_chat::Span {
            text: text.into(),
            ..Default::default()
        }])
    };
    tab_event(&mut app, id, bar("Mana 10/20"));
    tab_event(&mut app, id, bar("Mana 11/20"));
    let tab = app.tab(id).unwrap();
    assert_eq!(tab.lines.len(), lines);
    assert!(!tab.unread);
    assert_eq!(
        spans_to_plain(&tab.overlay.as_ref().unwrap().0),
        "Mana 11/20"
    );
    assert!(chatlog::LOGGED.with_borrow(Vec::is_empty));
    // Empty clears it, and so does an expired one.
    tab_event(&mut app, id, bar(""));
    assert!(app.tab(id).unwrap().overlay.is_none());
    tab_event(&mut app, id, bar("again"));
    let _ = app.update(Message::OverlayTick(
        Instant::now() + Duration::from_secs(6),
    ));
    assert!(app.tab(id).unwrap().overlay.is_none());
}

#[test]
fn boss_bars_and_the_sidebar_are_state_not_chat_lines() {
    let (mut app, id) = joined_tab();
    chatlog::LOGGED.with_borrow_mut(Vec::clear);
    let lines = app.tab(id).unwrap().lines.len();
    let span = |text: &str| mvmcc_chat::Span {
        text: text.into(),
        ..Default::default()
    };
    let bar = mvmcc_core::BossBar {
        id: [1; 16],
        title: vec![span("Dragon")],
        health: 0.5,
        color: mvmcc_core::BossColor::Red,
        notches: 0,
    };
    tab_event(&mut app, id, TabEvent::BossBars(vec![bar]));
    tab_event(
        &mut app,
        id,
        TabEvent::Sidebar(Some(mvmcc_core::Sidebar {
            title: vec![span("Stats")],
            lines: vec![mvmcc_core::SidebarLine {
                spans: vec![span("Kills")],
                score: Some("3".into()),
            }],
        })),
    );
    let tab = app.tab(id).unwrap();
    assert_eq!(tab.lines.len(), lines);
    assert!(!tab.unread);
    assert_eq!(tab.bars.len(), 1);
    assert_eq!(tab.sidebar.as_ref().unwrap().lines.len(), 1);
    assert!(chatlog::LOGGED.with_borrow(Vec::is_empty));
    tab_event(&mut app, id, TabEvent::BossBars(Vec::new()));
    tab_event(&mut app, id, TabEvent::Sidebar(None));
    let tab = app.tab(id).unwrap();
    assert!(tab.bars.is_empty());
    assert!(tab.sidebar.is_none());
}

#[test]
fn a_clicked_link_waits_for_confirmation() {
    let (mut app, id) = joined_tab();
    let url = "https://example.com/real".to_string();
    let _ = app.update(Message::ChatClick(id, Click::OpenUrl(url.clone())));
    assert_eq!(app.link_confirm.as_deref(), Some(url.as_str()));
    let _ = app.update(Message::ConfirmLink(false));
    assert!(app.link_confirm.is_none());
}
