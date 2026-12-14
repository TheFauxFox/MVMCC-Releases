//! Server tabs: what Core reports, the chat box, clicks and notifications.

use super::*;

const OVERLAY_SHOWN: Duration = Duration::from_secs(5);

impl App {
    pub(super) fn update_tabs(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::ShowTab(id) => self.show_tab(id),
            Message::CloseTab(id) => {
                self.send(LinkCmd::Disconnect { tab: id });
                let position = self.tabs.iter().position(|tab| tab.id == id);
                self.tabs.retain(|tab| tab.id != id);
                self.remember_open_tabs();
                if self.view == View::Tab(id) {
                    self.view = match position.and_then(|p| self.tabs.get(p.saturating_sub(1))) {
                        Some(tab) => View::Tab(tab.id),
                        None => View::Servers,
                    };
                }
            }
            Message::Reconnect(id) => self.connect_tab(id),
            Message::CancelRetry(id) => {
                if let Some(tab) = self.tab_mut(id) {
                    tab.retry_at = None;
                    tab.retries = 0;
                }
            }
            Message::RetryTick(now) => {
                let due: Vec<TabId> = self
                    .tabs
                    .iter()
                    .filter(|tab| tab.retry_at.is_some_and(|at| at <= now))
                    .map(|tab| tab.id)
                    .collect();
                for id in due {
                    self.connect_tab(id);
                }
            }
            Message::StayActiveTick(now) => self.stay_active_tick(now),
            Message::OutboxTick(now) => {
                let ids: Vec<TabId> = self
                    .tabs
                    .iter()
                    .filter(|tab| !tab.outbox.is_empty())
                    .map(|tab| tab.id)
                    .collect();
                for id in ids {
                    self.drain_outbox(id, now);
                }
            }
            Message::OverlayTick(now) => {
                for tab in &mut self.tabs {
                    if tab
                        .overlay
                        .as_ref()
                        .is_some_and(|(_, at)| now.saturating_duration_since(*at) >= OVERLAY_SHOWN)
                    {
                        tab.overlay = None;
                    }
                }
            }
            Message::TogglePlayers => self.players_open = !self.players_open,
            Message::SplitPress => self.split_drag = Some(None),
            Message::SplitMove(x) => {
                if let Some(drag) = &mut self.split_drag {
                    let (from_w, from_x) =
                        *drag.get_or_insert((crate::ui::players::width(&self.settings), x));
                    self.settings.players_width = (from_w + from_x - x)
                        .clamp(crate::ui::players::MIN_WIDTH, crate::ui::players::MAX_WIDTH)
                        as u16;
                }
            }
            Message::SplitEnd => {
                if self.split_drag.take().is_some() {
                    self.save_settings();
                }
            }

            Message::LogScrolled(id, from_top, from_bottom) => {
                if let Some(tab) = self.tab_mut(id) {
                    tab.shown =
                        chat::shown_after_scroll(tab.shown, tab.lines.len(), from_top, from_bottom);
                }
            }
            Message::Draft(id, value) => {
                if let Some(tab) = self.tab_mut(id) {
                    tab.draft = value;
                    tab.history.stop();
                    // Typing ends a completion; a reply for the old text is ignored.
                    if tab.completion.as_ref().map(Completion::text).as_ref() != Some(&tab.draft) {
                        tab.completion = None;
                    }
                }
            }
            Message::ChatKey(key) => return self.chat_key(key),
            Message::Shortcut(shortcut) => return self.shortcut(shortcut),
            Message::Find(id, query) => {
                if let Some(tab) = self.tab_mut(id) {
                    tab.find = Some(query);
                    tab.shown = chat::PAGE;
                }
            }
            Message::CloseFind(id) => return self.close_find(id),
            Message::Send(id) => {
                let Some(tab) = self.tab_mut(id) else {
                    return Task::none();
                };
                let text = tab.draft.trim().to_string();
                // A dead player can't chat; the draft is kept for after the respawn.
                if text.is_empty() || tab.phase != Phase::Online || tab.dead.is_some() {
                    return Task::none();
                }
                tab.draft.clear();
                // What was just sent might not match, and would seem to be lost.
                tab.find = None;
                tab.history.push(&text);
                tab.active_at = Some(Instant::now());
                tab.completion = None;
                tab.suggesting = None;
                // In a conversation, what you type goes to that player.
                let text = match &tab.thread {
                    Some(name) if !text.starts_with('/') => format!("/msg {name} {text}"),
                    _ => text,
                };
                self.queue_chat(id, text);
            }
            Message::ChatClick(id, click) => return self.chat_click(id, click),
            Message::Respawn(id) => {
                if self.tabs.iter().any(|t| t.id == id && t.dead.is_some()) {
                    self.send(LinkCmd::Respawn { tab: id });
                }
            }
            Message::CopyLine(id, line) => return self.copy_line(id, line),
            Message::CopyDone(id, line) => {
                self.copied.take_if(|copied| *copied == (id, line));
            }
            Message::ToggleIgnore(id, name) => self.toggle_ignore(id, name),
            Message::ToggleMute(id) => {
                if let Some(tab) = self.tab_mut(id) {
                    tab.muted = !tab.muted;
                    tab.unread = false;
                    tab.mentioned = false;
                }
            }
            Message::ShowThread(id, name) => {
                if let Some(tab) = self.tab_mut(id) {
                    tab.open_thread(name);
                }
            }
            Message::WindowFocused(focused) => self.focused = focused,
            Message::NotificationClicked(id) => {
                if self.tab(id).is_none() {
                    return Task::none();
                }
                self.menu_open = false;
                self.show_tab(id);
                return raise_window();
            }
            Message::RaiseWindow => return raise_window(),
            _ => unreachable!("App::update routes only this group's messages here"),
        }
        Task::none()
    }

    pub(super) fn shortcut(&mut self, shortcut: Shortcut) -> Task<Message> {
        if self.screen != Screen::Main || self.menu_open {
            return Task::none();
        }
        let current = match self.view {
            View::Tab(id) => self.tabs.iter().position(|tab| tab.id == id),
            _ => None,
        };
        let count = self.tabs.len();
        let target = match shortcut {
            // From the server list or a settings page, to the first or the last tab.
            Shortcut::NextTab => (count > 0).then(|| current.map_or(0, |i| (i + 1) % count)),
            Shortcut::PreviousTab => {
                (count > 0).then(|| current.map_or(count - 1, |i| (i + count - 1) % count))
            }
            Shortcut::Tab(index) => (index < count).then_some(index),
            Shortcut::CloseTab | Shortcut::Find | Shortcut::Escape => {
                let View::Tab(id) = self.view else {
                    return Task::none();
                };
                return match shortcut {
                    Shortcut::CloseTab => self.update(Message::CloseTab(id)),
                    Shortcut::Find => self.open_find(id),
                    _ if self.tab(id).is_some_and(|tab| tab.find.is_some()) => self.close_find(id),
                    _ => Task::none(),
                };
            }
        };
        let Some(index) = target else {
            return Task::none();
        };
        self.show_tab(self.tabs[index].id);
        focus_chat_input()
    }

    fn open_find(&mut self, id: TabId) -> Task<Message> {
        let Some(tab) = self.tab_mut(id) else {
            return Task::none();
        };
        tab.find.get_or_insert_default();
        tab.shown = chat::PAGE;
        use iced::widget::operation;
        Task::batch([
            operation::focus(FIND_INPUT),
            operation::select_all(FIND_INPUT),
        ])
    }

    fn close_find(&mut self, id: TabId) -> Task<Message> {
        if let Some(tab) = self.tab_mut(id) {
            tab.find = None;
            tab.shown = chat::PAGE;
        }
        focus_chat_input()
    }

    /// The command a tab runs to stay active, and how often, while it is online and alive.
    pub(super) fn stay_command(&self, tab: &Tab) -> Option<(&str, std::time::Duration)> {
        if tab.phase != Phase::Online || tab.dead.is_some() {
            return None;
        }
        self.settings.servers[self.server_index(&tab.address)?].stay_active_run()
    }

    /// Runs the command in every tab that has sent nothing for its interval.
    fn stay_active_tick(&mut self, now: Instant) {
        let mut due = Vec::new();
        for index in 0..self.tabs.len() {
            let tab = &self.tabs[index];
            let Some((command, every)) = self.stay_command(tab) else {
                continue;
            };
            match tab.active_at {
                Some(at) if now.saturating_duration_since(at) < every => {}
                Some(_) => due.push((index, command.to_string())),
                // The wait starts at the first tick after joining or a change.
                None => self.tabs[index].active_at = Some(now),
            }
        }
        for (index, text) in due {
            self.tabs[index].active_at = Some(now);
            let tab = self.tabs[index].id;
            self.send(LinkCmd::Chat { tab, text });
        }
    }

    /// Up/Down walk the tab's sent lines; Tab completes player names in chat and asks the
    /// server for `/command` completions, then cycles through the matches.
    pub(super) fn chat_key(&mut self, key: ChatKey) -> Task<Message> {
        let View::Tab(id) = self.view else {
            return Task::none();
        };
        if self.menu_open {
            return Task::none();
        }
        let Some(tab) = self.tab_mut(id) else {
            return Task::none();
        };
        match key {
            ChatKey::Up | ChatKey::Down => {
                let recalled = if key == ChatKey::Up {
                    tab.history.older(&tab.draft)
                } else {
                    tab.history.newer()
                };
                let Some(text) = recalled else {
                    return Task::none();
                };
                tab.draft = text;
                tab.completion = None;
            }
            ChatKey::Tab { back } => {
                if let Some(completion) = tab.completion.as_mut().filter(|c| c.text() == tab.draft)
                {
                    tab.draft = completion.cycle(back);
                } else if tab.draft.starts_with('/') {
                    if tab.phase != Phase::Online {
                        return Task::none();
                    }
                    self.suggest_id = self.suggest_id.wrapping_add(1);
                    let suggest_id = self.suggest_id;
                    let Some(tab) = self.tab_mut(id) else {
                        return Task::none();
                    };
                    tab.suggesting = Some((suggest_id, tab.draft.clone()));
                    let text = tab.draft.clone();
                    self.send(LinkCmd::Suggest {
                        tab: id,
                        id: suggest_id,
                        text,
                    });
                    return focus_chat_input();
                } else {
                    let names: Vec<String> = tab.players.iter().map(|p| p.name.clone()).collect();
                    tab.completion = input::complete_names(&tab.draft, &names);
                    let Some(completion) = &tab.completion else {
                        return focus_chat_input();
                    };
                    tab.draft = completion.text();
                }
            }
        }
        focus_chat_input()
    }

    /// Acts on a clicked chat span, as vanilla does: links open in the browser, commands
    /// run (or wait in the chat box while they can't be sent), suggestions fill the chat
    /// box, and copy actions go to the clipboard.
    pub(super) fn chat_click(&mut self, id: TabId, click: Click) -> Task<Message> {
        log::info!(
            "chat click: {}",
            match &click {
                Click::OpenUrl(_) => "open url",
                Click::RunCommand(_) => "run command",
                Click::SuggestCommand(_) => "suggest command",
                Click::CopyToClipboard(_) => "copy",
            }
        );
        let Some(tab) = self.tab_mut(id) else {
            return Task::none();
        };
        match click {
            Click::OpenUrl(url) => self.link_confirm = Some(url),
            Click::CopyToClipboard(value) => return iced::clipboard::write(value),
            Click::SuggestCommand(text) => {
                tab.draft = text;
                return focus_chat_input();
            }
            Click::RunCommand(command) => {
                let command = mvmcc_core::clicked_line(&command);
                if tab.phase == Phase::Online && tab.dead.is_none() {
                    // Not `Chat`: the server wrote this line, so it must never go out
                    // signed as us. Core holds back any that would be (`CommandHeld`).
                    tab.active_at = Some(Instant::now());
                    self.send(LinkCmd::ClickCommand { tab: id, command });
                } else {
                    tab.draft = command;
                    return focus_chat_input();
                }
            }
        }
        Task::none()
    }

    /// Copies a right-clicked chat line, without its time, and marks it for a moment.
    pub(super) fn copy_line(&mut self, id: TabId, line: u64) -> Task<Message> {
        let found = self
            .tab(id)
            .and_then(|tab| tab.lines.iter().find(|l| l.id == line));
        let Some(text) = found.map(|l| l.kind.text()) else {
            return Task::none();
        };
        self.copied = Some((id, line));
        Task::batch([
            iced::clipboard::write(text),
            // In a block, so the timer is made on the runtime that polls it.
            Task::perform(async { tokio::time::sleep(COPIED_FOR).await }, move |()| {
                Message::CopyDone(id, line)
            }),
        ])
    }

    /// Starts or stops ignoring a player on the tab's server, and says which in the tab.
    pub(super) fn toggle_ignore(&mut self, id: TabId, name: String) {
        let Some(tab) = self.tab(id) else {
            return;
        };
        if tab.who.name().eq_ignore_ascii_case(&name) {
            return;
        }
        let listed = tab
            .players
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(&name))
            .filter(|p| !p.id.is_empty())
            .map(|p| p.id.clone());
        let note = match self.server_index(&tab.address) {
            None => "Add this server to your list to ignore players.".to_string(),
            Some(index) => {
                let server = &mut self.settings.servers[index];
                let ignoring = !server.ignores(&name)
                    && !listed.as_deref().is_some_and(|id| server.ignores_id(id));
                if ignoring {
                    server.ignored.push(name.clone());
                    if let Some(id) = listed {
                        server.ignored_ids.push((id, name.clone()));
                    }
                } else {
                    let by_id = listed.as_deref();
                    let gone: Vec<String> = server
                        .ignored_ids
                        .iter()
                        .filter(|(id, n)| {
                            n.eq_ignore_ascii_case(&name) || Some(id.as_str()) == by_id
                        })
                        .map(|(_, n)| n.clone())
                        .collect();
                    server.ignored_ids.retain(|(id, n)| {
                        !n.eq_ignore_ascii_case(&name) && Some(id.as_str()) != by_id
                    });
                    server.ignored.retain(|i| {
                        !i.eq_ignore_ascii_case(&name)
                            && !gone.iter().any(|g| g.eq_ignore_ascii_case(i))
                    });
                }
                self.save_settings();
                if ignoring {
                    format!("Ignoring {name}. Right-click the name again to stop.")
                } else {
                    format!("No longer ignoring {name}.")
                }
            }
        };
        if let Some(tab) = self.tab_mut(id) {
            tab.push(Kind::Note(note));
        }
    }

    /// Whether a received line comes from a player ignored on the tab's server. Our own
    /// lines, and our whispers to an ignored player, are always shown.
    fn is_ignored(&self, id: TabId, kind: &Kind, from: &[String], chat_type: Option<&str>) -> bool {
        let Some(tab) = self.tab(id) else {
            return false;
        };
        let Some(index) = self.server_index(&tab.address) else {
            return false;
        };
        if chat_type == Some(chat::WHISPER_OUT) {
            return false;
        }
        let server = &self.settings.servers[index];
        // Plugin chat may name no sender, or not the player who spoke: the name the
        // line was split at counts too.
        let split = match kind {
            Kind::Player { plain_name, .. } => Some(plain_name),
            _ => None,
        };
        from.iter().chain(split).any(|name| {
            !name.eq_ignore_ascii_case(tab.who.name())
                && (server.ignores(name)
                    || tab
                        .players
                        .iter()
                        .find(|p| p.name.eq_ignore_ascii_case(name))
                        .is_some_and(|p| server.ignores_id(&p.id)))
        })
    }

    pub(super) fn on_link(&mut self, event: LinkEvent) {
        match event {
            LinkEvent::Tab(id, event) => self.on_tab(id, event),
            LinkEvent::SignInPrompt { url, code } => {
                if self.sign_in == SignIn::Waiting {
                    self.sign_in = SignIn::Prompt { url, code };
                }
            }
            LinkEvent::SignedIn(account) => {
                self.sign_in = SignIn::Idle;
                self.menu_open = false;
                self.accounts.retain(|a| a.id != account.id);
                self.accounts.push(account.clone());
                self.accounts.sort_by_key(|a| a.name.to_lowercase());
                self.settings.active = Some(account.id.clone());
                self.save_settings();
                self.want_skin(&account.id);
                self.active = Some(Who::Account(account));
                if self.screen == Screen::SignIn {
                    self.screen = if self.settings.onboarded {
                        Screen::Main
                    } else {
                        Screen::JoinPrompt
                    };
                }
            }
            LinkEvent::SignInFailed(reason) => {
                if self.sign_in != SignIn::Idle {
                    self.sign_in = SignIn::Failed(problem::sign_in_failure(&reason));
                }
            }
            LinkEvent::Ping { address, result } => {
                let ping = match result {
                    Ok(info) => Ping::Ok {
                        favicon: info.favicon.clone().map(image::Handle::from_bytes),
                        info,
                    },
                    Err(err) => Ping::Failed(err),
                };
                self.pings.insert(store::server_key(&address), ping);
            }
            LinkEvent::Skin { id, png } => {
                self.skins.insert(id, image::Handle::from_bytes(png));
            }
            LinkEvent::Font { name, result } => {
                // Ignore results for a font the user has since moved away from.
                if self.font_status != FontStatus::Loading(name) {
                    return;
                }
                match result {
                    Ok(family) => {
                        self.font_status = FontStatus::Ready;
                        self.font_draft = family.name.clone();
                        self.settings.font = Some(family.name.clone());
                        self.save_settings();
                        self.font_arrived = Some(family);
                    }
                    Err(error) => self.font_status = FontStatus::Failed(error),
                }
            }
            LinkEvent::Language { code, result } => {
                // Ignore results for a language the user has since moved away from.
                if code != self.settings.language {
                    return;
                }
                self.language = match (code, result) {
                    (_, Ok(())) => LanguageStatus::Ready,
                    (Some(code), Err(error)) => LanguageStatus::Failed { code, error },
                    (None, Err(_)) => LanguageStatus::Ready,
                };
            }
        }
    }

    pub(super) fn on_tab(&mut self, id: TabId, event: TabEvent) {
        let current = self.view == View::Tab(id);
        let mut skins = Vec::new();
        // The server's reconnect option; on for a tab whose server left the list.
        let auto = self
            .tabs
            .iter()
            .find(|t| t.id == id)
            .and_then(|t| self.server_index(&t.address))
            .is_none_or(|i| self.settings.servers[i].auto_reconnect);
        let Some(tab) = self.tab_mut(id) else {
            return;
        };
        match event {
            TabEvent::Status(status) => {
                let next = match status.as_str() {
                    "connecting" => Phase::Connecting,
                    "login" => Phase::LoggingIn,
                    "configuration" => Phase::Joining,
                    "play" => Phase::Online,
                    _ => return,
                };
                if next == Phase::Online && tab.phase != Phase::Online {
                    let note = if tab.joined_once {
                        "Switched servers".to_string()
                    } else {
                        format!("Connected to {} as {}", tab.address, tab.who.name())
                    };
                    tab.joined_once = true;
                    tab.active_at = None;
                    tab.joined_at.get_or_insert_with(Instant::now);
                    tab.push(Kind::Note(note));
                }
                if next != Phase::Online {
                    tab.dead = None;
                    tab.vitals = None;
                    tab.overlay = None;
                    tab.bars.clear();
                    tab.sidebar = None;
                }
                tab.phase = next;
            }
            TabEvent::Died(message) => {
                let reason = spans_to_plain(&message);
                tab.dead = Some(message);
                tab.push(Kind::Note(if reason.is_empty() {
                    "You died".to_string()
                } else {
                    format!("You died: {reason}")
                }));
                tab.unread = !current;
            }
            TabEvent::Vitals { health, food } => tab.vitals = Some((health, food)),
            TabEvent::BossBars(bars) => tab.bars = bars,
            TabEvent::Sidebar(sidebar) => tab.sidebar = sidebar,
            TabEvent::Overlay(spans) => {
                tab.overlay = (!spans_to_plain(&spans).is_empty()).then(|| (spans, Instant::now()));
            }
            TabEvent::CommandHeld(command) => {
                // The user's own words are never replaced; the note names the command.
                if tab.draft.trim().is_empty() {
                    tab.draft = command.clone();
                }
                tab.push(Kind::Note(held_note(&command)));
            }
            TabEvent::Suggestions {
                id,
                start,
                end,
                matches,
            } => {
                // Only if the draft is still what was sent: typing since makes it stale.
                if tab
                    .suggesting
                    .take_if(|(want, text)| *want == id && *text == tab.draft)
                    .is_some()
                {
                    tab.completion = Completion::new(&tab.draft, start, end, matches);
                    if let Some(completion) = &tab.completion {
                        tab.draft = completion.text();
                    }
                }
            }
            TabEvent::Respawned => {
                if tab.dead.take().is_some() {
                    tab.push(Kind::Note("You respawned".into()));
                }
            }
            TabEvent::Chat(mut incoming) => {
                // The line as the server sent it, before it is split into columns.
                chatlog::write(
                    tab.who.name(),
                    &tab.address,
                    &spans_to_plain(&incoming.spans),
                );
                let (who, address) = (tab.who.clone(), tab.address.clone());
                let with = self.whisper_options(&address, &who).and_then(|options| {
                    let players = self.tab(id).map_or(&[][..], |tab| &tab.players);
                    whisper_partner(&options, &mut incoming, players)
                });
                let Some(tab) = self.tab_mut(id) else {
                    return;
                };
                let chat_type = incoming.chat_type.clone();
                // Who it is from: the sender's names, or the whisper partner's.
                let mut from: Vec<String> = incoming
                    .sender
                    .iter()
                    .flat_map(|s| [s.name.clone(), s.display.clone()])
                    .collect();
                if chat_type.as_deref() == Some(chat::WHISPER_IN) {
                    from.extend(with.clone());
                }
                let kind = Kind::from_chat(incoming, &tab.players);
                // Dropped from view only: the chat log above keeps what the server sent.
                if self.is_ignored(id, &kind, &from, chat_type.as_deref()) {
                    return;
                }
                self.chat_line(id, kind, chat_type.as_deref(), current);
                if let (Some(name), Some(tab)) = (with, self.tab_mut(id)) {
                    tab.file_whisper(&name, current);
                }
                return;
            }
            TabEvent::Players(players) => {
                skins = players
                    .iter()
                    .take(MAX_SKIN_REQUESTS)
                    .map(|p| p.id.clone())
                    .collect();
                tab.players = players;
            }
            TabEvent::Kicked { spans, key } => {
                let joining = tab.phase != Phase::Online;
                tab.go_offline(problem::kicked(spans, joining));
                tab.unread = !current;
                tab.plan_retry(auto && retryable_kick(key.as_deref()), Instant::now());
                if auto && barred_kick(key.as_deref()) {
                    tab.push(Kind::Note(
                        "Not reconnecting by itself after a ban or whitelist refusal. Use Reconnect to try again.".into(),
                    ));
                }
            }
            TabEvent::Failed { kind, message } => {
                // A failure after a kick (the socket closing behind it) adds nothing.
                if tab.phase != Phase::Offline {
                    let joining = tab.phase != Phase::Online;
                    let address = store::with_port(&tab.address);
                    tab.go_offline(problem::failed(kind, &message, &address, joining));
                    tab.unread = !current;
                    tab.plan_retry(auto, Instant::now());
                }
            }
        }
        for id in skins {
            self.want_skin(&id);
        }
    }

    /// Sends a typed line now, or holds it when the tab has sent a burst lately.
    fn queue_chat(&mut self, id: TabId, text: String) {
        let Some(tab) = self.tab_mut(id) else {
            return;
        };
        let was_waiting = !tab.outbox.is_empty();
        tab.outbox.push_back(text);
        self.drain_outbox(id, Instant::now());
        if let Some(tab) = self.tab_mut(id)
            && !was_waiting
            && !tab.outbox.is_empty()
        {
            tab.push(Kind::Note(
                "Sending more slowly so the server doesn't kick for spam.".into(),
            ));
        }
    }

    fn drain_outbox(&mut self, id: TabId, now: Instant) {
        let mut out = Vec::new();
        if let Some(tab) = self.tab_mut(id) {
            tab.sent_at
                .retain(|at| now.saturating_duration_since(*at) < SPAM_WINDOW);
            while tab.sent_at.len() < SPAM_BURST
                && let Some(text) = tab.outbox.pop_front()
            {
                tab.sent_at.push_back(now);
                out.push(text);
            }
        }
        for text in out {
            self.send(LinkCmd::Chat { tab: id, text });
        }
    }

    pub(super) fn show_tab(&mut self, id: TabId) {
        self.view = View::Tab(id);
        if let Some(tab) = self.tab_mut(id) {
            tab.unread = false;
            tab.mentioned = false;
            tab.divider_armed = true;
        }
    }

    /// Adds a chat line to a tab, marking mentions of the user's name or the server's
    /// keywords, and notifies when the line mentions the user (or whispers to them) while
    /// the window or the tab isn't in front.
    pub(super) fn chat_line(
        &mut self,
        id: TabId,
        kind: Kind,
        chat_type: Option<&str>,
        current: bool,
    ) {
        // A tab whose server was removed from the list goes by the defaults.
        let defaults = &self.settings.server_defaults;
        let (alerts, notify) = self
            .tab(id)
            .and_then(|tab| {
                let server = &self.settings.servers[self.server_index(&tab.address)?];
                Some((server.alerts.clone(), server.notifies(&tab.who.key())))
            })
            .unwrap_or_else(|| (defaults.alerts.clone(), defaults.notify));
        let notify = notify && !self.settings.mute_notifications;
        let focused = self.focused;
        let Some(tab) = self.tab_mut(id) else {
            return;
        };
        let me = tab.who.name().to_string();
        let mut words: Vec<&str> = alerts.keywords.iter().map(String::as_str).collect();
        if alerts.highlight_name {
            words.push(&me);
        }
        // Our own whispers echo back with the other player's name; they never mention us.
        let highlights = if chat_type == Some(chat::WHISPER_OUT) {
            Vec::new()
        } else {
            chat::mentions(&kind, &me, &words)
        };
        let mention = !highlights.is_empty() || chat_type == Some(chat::WHISPER_IN);
        let text = notification_text(&kind);
        tab.push_marked(kind, highlights, mention);
        if !current && tab.divider_armed {
            tab.divider = tab.lines.last().map(|line| line.id);
            tab.divider_armed = false;
        }
        if !current && !tab.muted {
            tab.unread = true;
            tab.mentioned |= mention;
        }
        let quiet = tab.notified_at.is_some_and(|at| at.elapsed() < NOTIFY_GAP);
        if !mention || !notify || tab.muted || (focused && current) || quiet {
            return;
        }
        tab.notified_at = Some(std::time::Instant::now());
        let title = format!("{} on {}", me, tab.title);
        if !cfg!(test) {
            notify::show(id, &title, &text);
        }
        self.last_notification = Some((id, title, text));
    }

    pub(super) fn want_skin(&mut self, id: &str) {
        if id.len() == 32 && self.skins_asked.insert(id.to_string()) {
            self.send(LinkCmd::Skin { id: id.to_string() });
        }
    }
}

pub(super) fn focus_chat_input() -> Task<Message> {
    use iced::widget::operation;
    Task::batch([
        operation::focus(CHAT_INPUT),
        operation::move_cursor_to_end(CHAT_INPUT),
    ])
}

/// Why a clicked command didn't run, and how to send it anyway.
pub(super) fn held_note(command: &str) -> String {
    format!(
        "Not run: {command} would go out signed as you, but the server wrote it. \
         Check it, then press Enter in the chat box to send it yourself."
    )
}

pub(super) fn is_web_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    (lower.starts_with("https://") || lower.starts_with("http://"))
        && url.len() > "https://".len()
        && !url
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '"')
}

/// Opens a web link in the default browser. Links can come from servers, so only
/// http(s) URLs without whitespace or control characters are opened, and on Windows the
/// URL goes to the URL handler directly rather than through `cmd`, whose `&`, `|` and `^`
/// would otherwise run commands.
pub fn open_url(url: &str) {
    if !is_web_url(url) {
        log::warn!("not opening {url:?}: not an http(s) link");
        return;
    }
    #[cfg(windows)]
    let _ = std::process::Command::new("rundll32")
        .args(["url.dll,FileProtocolHandler", url])
        .spawn();
    // For the Linux builds made locally for screenshots.
    #[cfg(not(windows))]
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
}

/// Who a line is a private message with, if it is one. Text matching the server's
/// format lines is marked as a whisper too, so it is styled and notified like one.
pub(super) fn whisper_partner(
    options: &store::Whispers,
    line: &mut chat::Incoming,
    players: &[crate::link::ListedPlayer],
) -> Option<String> {
    match line.chat_type.as_deref() {
        Some(chat::WHISPER_IN) => line
            .sender
            .as_ref()
            .map(|s| whisper::partner(&s.name, players)),
        Some(chat::WHISPER_OUT) => {
            let target = line.target.as_deref()?;
            Some(whisper::partner(target, players))
        }
        // Server text only: a player can't fake a whisper by typing one.
        _ if !line.from_player => {
            let plain = mvmcc_chat::spans_to_plain(&line.spans);
            let (direction, name) = whisper::detect(options, &plain, players)?;
            line.chat_type = Some(match direction {
                whisper::Direction::Incoming => chat::WHISPER_IN.into(),
                whisper::Direction::Outgoing => chat::WHISPER_OUT.into(),
            });
            Some(name)
        }
        _ => None,
    }
}

/// A chat line as one line of plain text, for a notification.
/// Brings the window forward from the tray or the background.
pub(super) fn raise_window() -> Task<Message> {
    iced::window::latest().then(|window| match window {
        Some(window) => Task::batch([
            iced::window::set_mode(window, iced::window::Mode::Windowed),
            iced::window::minimize(window, false),
            iced::window::gain_focus(window),
        ]),
        None => Task::none(),
    })
}

pub(super) fn notification_text(kind: &Kind) -> String {
    match kind {
        Kind::Player { name, body, .. } => {
            format!("{} {}", spans_to_plain(name), spans_to_plain(body))
        }
        Kind::Joined(spans) | Kind::Left(spans) | Kind::Whisper(spans) | Kind::Server(spans) => {
            spans_to_plain(spans)
        }
        Kind::Note(text) => text.clone(),
        Kind::Problem(problem) => problem.title.clone(),
    }
}
