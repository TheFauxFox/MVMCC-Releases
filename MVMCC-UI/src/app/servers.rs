//! The server list and onboarding, and joining a server.

use super::*;

impl App {
    pub(super) fn update_servers(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::JoinAddress(value) => self.join_address = value,
            Message::JoinNow => {
                let address = self.join_address.trim().to_string();
                if address.is_empty() {
                    return Task::none();
                }
                self.finish_onboarding();
                let index = self.remember_server(&address, &address);
                self.join_server(index);
            }
            Message::JoinLater => {
                self.finish_onboarding();
                self.view = View::Servers;
            }

            Message::Select(index) => self.selected = Some(index),
            Message::Join(index) => self.join_server(index),
            Message::Refresh => self.refresh_all(),
            Message::AddServer => {
                self.form = Some(ServerForm {
                    name: String::new(),
                    address: String::new(),
                    group: String::new(),
                    edit: None,
                });
            }
            Message::EditServer(index) => {
                if let Some(server) = self.settings.servers.get(index) {
                    self.form = Some(ServerForm {
                        name: server.name.clone(),
                        address: server.address.clone(),
                        group: server.group.clone(),
                        edit: Some(index),
                    });
                }
            }
            Message::FormName(value) => {
                if let Some(form) = &mut self.form {
                    form.name = value;
                }
            }
            Message::FormGroup(value) => {
                if let Some(form) = &mut self.form {
                    form.group = value;
                }
            }
            Message::MoveServer(index, up) => {
                let len = self.settings.servers.len();
                let other = if up {
                    index.checked_sub(1)
                } else {
                    Some(index + 1)
                };
                if let Some(other) = other.filter(|o| index < len && *o < len) {
                    self.settings.servers.swap(index, other);
                    self.save_settings();
                    let follow = |i: &mut usize| {
                        if *i == index {
                            *i = other;
                        } else if *i == other {
                            *i = index;
                        }
                    };
                    if let Some(i) = &mut self.selected {
                        follow(i);
                    }
                    if let View::ServerOptions(i) = &mut self.view {
                        follow(i);
                    }
                    if let Some(i) = self.form.as_mut().and_then(|f| f.edit.as_mut()) {
                        follow(i);
                    }
                }
            }
            Message::FormAddress(value) => {
                if let Some(form) = &mut self.form {
                    form.address = value;
                }
            }
            Message::FormSave => {
                if let Some(form) = self.form.take() {
                    let address = form.address.trim().to_string();
                    if address.is_empty() {
                        self.form = Some(form);
                        return Task::none();
                    }
                    let name = match form.name.trim() {
                        "" => address.clone(),
                        name => name.to_string(),
                    };
                    if let Some(index) = form.edit {
                        if index >= self.settings.servers.len() {
                            return Task::none();
                        }
                        let new_key = store::server_key(&address);
                        let duplicate =
                            self.settings.servers.iter().enumerate().any(|(i, s)| {
                                i != index && store::server_key(&s.address) == new_key
                            });
                        if duplicate {
                            self.form = Some(form);
                            return Task::none();
                        }
                        let old_key = store::server_key(&self.settings.servers[index].address);
                        let server = &mut self.settings.servers[index];
                        server.name = name;
                        server.address = address;
                        server.group = form.group.trim().to_string();
                        self.save_settings();
                        self.selected = Some(index);
                        if old_key != new_key {
                            self.pings.remove(&old_key);
                            let address = self.settings.servers[index].address.clone();
                            self.pings
                                .insert(store::server_key(&address), Ping::Pending);
                            self.send(LinkCmd::Ping { address });
                        }
                    } else {
                        let index = self.remember_server(&name, &address);
                        self.settings.servers[index].group = form.group.trim().to_string();
                        self.save_settings();
                        self.selected = Some(index);
                    }
                }
            }
            Message::FormCancel => self.form = None,
            Message::Remove(index) => {
                if index < self.settings.servers.len() {
                    self.settings.servers.remove(index);
                    self.save_settings();
                    self.selected = None;
                    if matches!(self.view, View::ServerOptions(_)) {
                        self.view = View::Servers;
                    }
                    if self.form.as_ref().is_some_and(|f| f.edit == Some(index)) {
                        self.form = None;
                    }
                }
            }
            _ => unreachable!("App::update routes only this group's messages here"),
        }
        Task::none()
    }

    pub(super) fn finish_onboarding(&mut self) {
        self.settings.onboarded = true;
        self.save_settings();
        self.screen = Screen::Main;
    }

    /// Adds the server to the saved list (unless it is already there) and returns its index.
    pub(super) fn remember_server(&mut self, name: &str, address: &str) -> usize {
        let key = store::server_key(address);
        if let Some(index) = self
            .settings
            .servers
            .iter()
            .position(|s| store::server_key(&s.address) == key)
        {
            return index;
        }
        let server = self.settings.server_defaults.server(name, address);
        self.settings.servers.push(server);
        self.save_settings();
        self.pings.insert(key, Ping::Pending);
        self.send(LinkCmd::Ping {
            address: address.to_string(),
        });
        self.settings.servers.len() - 1
    }

    pub(super) fn refresh_all(&mut self) {
        for server in self.settings.servers.clone() {
            self.pings
                .insert(store::server_key(&server.address), Ping::Pending);
            self.send(LinkCmd::Ping {
                address: server.address,
            });
        }
    }

    /// Opens (or focuses) a tab for a saved server with the active account.
    pub(super) fn join_server(&mut self, index: usize) {
        let Some(server) = self.settings.servers.get(index).cloned() else {
            return;
        };
        let Some(who) = self.active.clone() else {
            self.screen = Screen::SignIn;
            return;
        };
        let key = store::server_key(&server.address);
        // One account can't be on the same server twice: the second login kicks the first.
        if let Some(tab) = self
            .tabs
            .iter()
            .find(|tab| store::server_key(&tab.address) == key && tab.who.key() == who.key())
        {
            let (id, offline) = (tab.id, tab.phase == Phase::Offline);
            self.view = View::Tab(id);
            if offline {
                self.connect_tab(id);
            }
            return;
        }
        let id = self.add_tab(server.name, server.address, who);
        self.view = View::Tab(id);
        self.connect_tab(id);
        self.remember_open_tabs();
    }

    /// Notes which tabs are open, to bring them back at the next start.
    pub(super) fn remember_open_tabs(&mut self) {
        let open: Vec<(String, String)> = self
            .tabs
            .iter()
            .filter(|tab| matches!(tab.who, Who::Account(_)))
            .map(|tab| (tab.address.clone(), tab.who.key()))
            .collect();
        if open != self.settings.open_tabs {
            self.settings.open_tabs = open;
            self.save_settings();
        }
    }

    /// Opens last session's tabs, for accounts still signed in on this computer.
    pub(super) fn reopen_tabs(&mut self) {
        if self.settings.no_reopen || self.screen != Screen::Main {
            return;
        }
        for (address, account) in self.settings.open_tabs.clone() {
            let Some(account) = self.accounts.iter().find(|a| a.id == account).cloned() else {
                continue;
            };
            let key = store::server_key(&address);
            let title = self
                .settings
                .servers
                .iter()
                .find(|s| store::server_key(&s.address) == key)
                .map_or_else(|| address.clone(), |s| s.name.clone());
            let id = self.add_tab(title, address, Who::Account(account));
            self.connect_tab(id);
        }
    }

    /// Opens an offline tab (not connected) and returns its id.
    pub(super) fn add_tab(&mut self, title: String, address: String, who: Who) -> TabId {
        let id = self.next_tab;
        self.next_tab += 1;
        self.tabs.push(Tab {
            id,
            title,
            address,
            who,
            phase: Phase::Offline,
            lines: Vec::new(),
            shown: chat::PAGE,
            players: Vec::new(),
            draft: String::new(),
            unread: false,
            joined_once: false,
            dead: None,
            vitals: None,
            overlay: None,
            bars: Vec::new(),
            sidebar: None,
            history: History::default(),
            find: None,
            completion: None,
            suggesting: None,
            mentioned: false,
            ended: None,
            notified_at: None,
            muted: false,
            divider: None,
            divider_armed: true,
            sent_at: Default::default(),
            outbox: Default::default(),
            retry_at: None,
            retries: 0,
            joined_at: None,
            active_at: None,
            threads: Vec::new(),
            thread: None,
            drafts: Default::default(),
        });
        id
    }

    /// `MVMCC_DEV_FILL=<n>`: three offline tabs with `n` generated lines each, for
    /// measuring the memory and start-up budgets.
    pub(super) fn dev_fill(&mut self, per_tab: usize) {
        self.screen = Screen::Main;
        let who = Who::Offline(self.offline_name.clone());
        for server in ["alpha", "beta", "gamma"] {
            let id = self.add_tab(server.into(), format!("{server}.example"), who.clone());
            let tab = self.tab_mut(id).expect("tab");
            for i in 0..per_tab {
                tab.push(crate::fill::line(i));
            }
            self.view = View::Tab(id);
        }
    }

    pub(super) fn connect_tab(&mut self, id: TabId) {
        let Some(tab) = self.tab_mut(id) else {
            return;
        };
        tab.phase = Phase::Connecting;
        tab.joined_once = false;
        tab.joined_at = None;
        tab.ended = None;
        tab.retry_at = None;
        tab.players.clear();
        let note = format!("Connecting to {}...", tab.address);
        tab.push(Kind::Note(note));
        let address = tab.address.clone();
        let who = tab.who.clone();
        self.send(LinkCmd::Connect {
            tab: id,
            address,
            who,
        });
    }
}
