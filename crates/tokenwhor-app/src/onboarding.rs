//! Local setup state and actions shared by the desktop and terminal viewers.
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    path::Path,
};
use tokenwhor_core::types::{HarnessId, ProviderInfo};
use tokenwhor_harnesses::providers::providers;
use tokenwhor_store::{HistoryDb, data_dir, history_db_path, legacy_history_path};
use tokenwhor_sync::client::{self, CloudConfig, HttpClient};

pub const STEP: &str = include_str!("../assets/step.txt");
pub const STEP_PNG: &[u8] = include_bytes!("../assets/step.png");

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Preferences {
    pub device: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub photo: String,
    pub sources: Vec<HarnessId>,
    #[serde(default)]
    pub paths: BTreeMap<String, String>,
}
impl Preferences {
    pub fn load() -> Result<Option<Self>, String> {
        Self::read(&data_dir().join("profile.json"))
            .map_err(|e| format!("Cannot read local profile: {e}"))
    }
    fn read(path: &Path) -> io::Result<Option<Self>> {
        match fs::metadata(path) {
            Ok(metadata) if !metadata.is_file() => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "expected a regular file",
                ));
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        }
        let bytes = fs::read(path)?;
        let profile: Self = serde_json::from_slice(&bytes).map_err(|e| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "invalid profile data at line {}, column {}",
                    e.line(),
                    e.column()
                ),
            )
        })?;
        if profile.device.trim().is_empty()
            || profile.device.chars().any(char::is_control)
            || profile.username.chars().any(char::is_control)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid profile name",
            ));
        }
        Ok(Some(profile))
    }
    fn stage(&self, dir: &Path) -> io::Result<tempfile::NamedTempFile> {
        fs::create_dir_all(dir)?;
        if fs::metadata(dir.join("profile.json")).is_ok_and(|m| !m.is_file()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a regular file",
            ));
        }
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer_pretty(&mut file, self)?;
        file.flush()?;
        Ok(file)
    }
    fn install(file: tempfile::NamedTempFile, dir: &Path) -> io::Result<()> {
        file.persist(dir.join("profile.json"))?;
        Ok(())
    }
    pub fn initials(&self) -> String {
        self.display_name()
            .split_whitespace()
            .take(2)
            .filter_map(|w| w.chars().next())
            .flat_map(char::to_uppercase)
            .collect()
    }
    pub fn display_name(&self) -> &str {
        if self.username.is_empty() {
            &self.device
        } else {
            &self.username
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Page {
    Welcome,
    Settings,
    Storage,
    Agents,
    Missing,
    Profile,
    Review,
}
#[derive(Clone, PartialEq)]
pub enum Field {
    Url,
    Token,
    Device,
    Username,
    Photo,
    Path(usize),
}
#[derive(Clone)]
pub enum Action {
    Go(Page),
    Local,
    Connect,
    Existing,
    Edit(Field),
    Toggle(usize),
    Rescan,
    Import,
    Check,
    Finish,
}
type ScanSummary = Result<BTreeMap<String, String>, String>;
pub struct Wizard {
    scan: Option<std::sync::mpsc::Receiver<ScanSummary>>,
    observed: BTreeMap<String, String>,
    pub page: Page,
    pub prefs: Preferences,
    agents: Vec<ProviderInfo>,
    found: Vec<bool>,
    pub editing: Option<Field>,
    pub input: String,
    pub message: String,
    replacing_profile: bool,
    url: String,
    token: String,
    storage: Storage,
    paired: bool,
    saved_config: Result<Option<CloudConfig>, String>,
    invalid_config_fingerprint: Option<[u8; 32]>,
    disconnected: bool,
    returning: bool,
    allow_connect: bool,
    no_history: bool,
    legacy: bool,
    import: bool,
}
#[derive(Clone, Copy, PartialEq)]
enum Storage {
    Local,
    Connect,
    Existing,
}

impl Wizard {
    pub fn new(offline: bool, no_history: bool) -> Result<Self, String> {
        Self::new_in(
            &data_dir(),
            providers().into_iter().map(|p| p.info).collect(),
            !no_history && legacy_history_path().is_file(),
            offline,
            no_history,
        )
    }
    fn new_in(
        dir: &Path,
        agents: Vec<ProviderInfo>,
        legacy: bool,
        offline: bool,
        no_history: bool,
    ) -> Result<Self, String> {
        let (saved, replacing_profile) = match Preferences::read(&dir.join("profile.json")) {
            Ok(saved) => (saved, false),
            Err(e) if e.kind() == io::ErrorKind::InvalidData => (None, true),
            Err(e) => return Err(format!("Cannot read local profile: {e}")),
        };
        let returning = saved.is_some();
        let prefs = saved.unwrap_or_else(|| {
            let device = default_device_name();
            Preferences {
                username: String::new(),
                device,
                photo: String::new(),
                sources: agents
                    .iter()
                    .filter(|a| path_found(a, &a.data_path))
                    .map(|a| a.id.clone())
                    .collect(),
                paths: BTreeMap::new(),
            }
        });
        let existing = client::load_config(dir);
        let invalid_config_fingerprint = if existing.is_err() {
            client::config_fingerprint(dir).ok().flatten()
        } else {
            None
        };
        let paired = match &existing {
            Ok(config) => config.is_some(),
            Err(_) => client::is_configured(dir),
        };
        let mut w = Self {
            page: if returning {
                Page::Settings
            } else {
                Page::Welcome
            },
            returning,
            prefs,
            agents,
            found: vec![],
            observed: BTreeMap::new(),
            scan: None,
            editing: None,
            input: String::new(),
            message: existing.as_ref().err().cloned().unwrap_or_default(),
            replacing_profile,
            saved_config: existing,
            invalid_config_fingerprint,
            disconnected: false,
            url: String::new(),
            token: String::new(),
            storage: if paired {
                Storage::Existing
            } else {
                Storage::Local
            },
            paired,
            allow_connect: !offline && !no_history,
            no_history,
            legacy,
            import: false,
        };
        w.rescan();
        Ok(w)
    }
    fn path(&self, i: usize) -> &str {
        let agent = &self.agents[i];
        self.prefs
            .paths
            .get(agent.id.as_str())
            .map(String::as_str)
            .unwrap_or(&agent.data_path)
    }
    fn rescan(&mut self) {
        self.found = (0..self.agents.len())
            .map(|i| path_found(&self.agents[i], self.path(i)))
            .collect();
    }
    /// The type of path the picker should accept for the current field.
    pub fn editing_file(&self) -> Option<bool> {
        match self.editing.as_ref() {
            Some(Field::Photo) => Some(true),
            Some(Field::Path(i)) => Some(source_is_file(&self.agents[*i])),
            _ => None,
        }
    }
    fn scan_agents(&mut self) {
        self.rescan();
        let paths = self.prefs.paths.clone();
        let ids = self
            .agents
            .iter()
            .enumerate()
            .filter(|(i, _)| self.found[*i])
            .map(|(_, a)| a.id.clone())
            .collect::<Vec<_>>();
        let (tx, rx) = std::sync::mpsc::channel();
        self.scan = Some(rx);
        self.observed.clear();
        std::thread::spawn(move || {
            let result = crate::load::load_with_paths(Some(&ids), None, Some(&paths)).map(|rows| {
                rows.into_iter()
                    .map(|row| {
                        let label = if row.error.is_some() {
                            "Could not read · check location or permissions".into()
                        } else if row.sessions.is_empty() {
                            "Location found · no usage yet".into()
                        } else {
                            format!("{} sessions", row.sessions.len())
                        };
                        (row.id.as_str().to_owned(), label)
                    })
                    .collect()
            });
            let _ = tx.send(result);
        });
    }
    /// Drain completed background discovery. Returns true while work remains.
    pub fn poll_scan(&mut self) -> bool {
        let Some(rx) = &self.scan else { return false };
        match rx.try_recv() {
            Err(std::sync::mpsc::TryRecvError::Empty) => return true,
            Err(_) => self.message = "Agent discovery stopped. Choose Scan again.".into(),
            Ok(Err(e)) => self.message = e,
            Ok(Ok(rows)) => self.observed = rows,
        }
        self.scan = None;
        false
    }
    pub fn title(&self) -> &'static str {
        match self.page {
            Page::Welcome => "Tokenwhor",
            Page::Settings => "Device settings",
            Page::Storage => "Where should usage live?",
            Page::Agents => "Which agents do you use?",
            Page::Missing => "Choose an agent to locate",
            Page::Profile => "Make this device yours.",
            Page::Review => "Review your setup.",
        }
    }
    pub fn detail(&self) -> String {
        if let Some(field) = &self.editing {
            return match field {
                Field::Url => "HTTPS sync server URL".into(),
                Field::Token => "Owner token or pairing code (hidden)".into(),
                Field::Device => "Device name".into(),
                Field::Username => "Local username (optional)".into(),
                Field::Photo => "Local image file path (optional)".into(),
                Field::Path(i) => format!(
                    "Enter the data {} for {}. Default location: {}",
                    if source_is_file(&self.agents[*i]) {
                        "file"
                    } else {
                        "folder"
                    },
                    self.agents[*i].name,
                    self.agents[*i].data_path
                ),
            };
        }
        match self.page {
            Page::Settings => format!("{} · {}", self.storage_label(), self.prefs.display_name()),
            Page::Welcome if self.replacing_profile => {
                "The saved profile is unreadable. Finish setup to replace it.".into()
            }
            Page::Welcome => "See token usage across your coding agents.".into(),
            Page::Storage => if self.paired && self.storage == Storage::Local {
                "Saving local mode disconnects this installation. Your usage history stays here."
            } else if !self.allow_connect {
                "Enrollment requires networking and retained history."
            } else {
                "Keep history on this device or combine usage through your own sync server."
            }
            .into(),
            Page::Agents => format!(
                "Found data locations for {} of {} agents. Select the agents to track.",
                self.found.iter().filter(|b| **b).count(),
                self.agents.len()
            ),
            Page::Missing => "Choose an agent, then enter its usage data location.".into(),
            Page::Profile => {
                "The device name identifies this installation. Your username and photo stay local."
                    .into()
            }
            Page::Review => format!(
                "{} · {} agents · {}\nProfile: {}{}{}",
                self.storage_label(),
                self.prefs.sources.len(),
                self.prefs.device,
                self.prefs.display_name(),
                if self.storage == Storage::Connect {
                    " · Confirmation syncs retained usage from this device."
                } else {
                    ""
                },
                if self.import {
                    " · Import earlier history"
                } else {
                    ""
                }
            ),
        }
    }
    fn storage_label(&self) -> &str {
        match self.storage {
            Storage::Local => "Local only",
            Storage::Connect => &self.url,
            Storage::Existing => self.connected_server().unwrap_or("Saved server connection"),
        }
    }
    pub fn connected_server(&self) -> Option<&str> {
        self.paired.then(|| {
            self.saved_config
                .as_ref()
                .ok()
                .and_then(Option::as_ref)
                .map_or("Saved connection", |config| config.url.as_str())
        })
    }
    pub fn take_disconnected(&mut self) -> bool {
        std::mem::take(&mut self.disconnected)
    }
    pub fn has_changes(&self, saved: &Preferences) -> bool {
        &self.prefs != saved
            || self.import
            || self.storage
                != if self.paired {
                    Storage::Existing
                } else {
                    Storage::Local
                }
    }

    pub fn shown_input(&self) -> String {
        if matches!(self.editing, Some(Field::Token)) {
            "•".repeat(self.input.chars().count())
        } else {
            self.input.clone()
        }
    }
    pub fn paste(&mut self, text: &str) {
        let text = if self.editing_file().is_some() {
            text.trim_matches(['\r', '\n'])
        } else {
            text.trim()
        };
        if text.chars().any(char::is_control) {
            self.message = "Paste a single line of text.".into();
        } else {
            self.input.push_str(text);
            self.message.clear();
        }
    }
    pub fn agent_choice(&self, index: usize) -> (&str, &str, bool) {
        let agent = &self.agents[index];
        let status = self
            .observed
            .get(agent.id.as_str())
            .map(String::as_str)
            .unwrap_or(if self.found[index] {
                "Checking usage…"
            } else {
                "Missing"
            });
        (&agent.name, status, self.prefs.sources.contains(&agent.id))
    }
    pub fn rows(&self) -> Vec<(String, Action)> {
        use Action::*;
        use Page::*;
        let mut rows = Vec::new();
        let mut add = |label: &str, a| rows.push((label.to_owned(), a));
        match self.page {
            Settings => {
                add("Storage", Go(Storage));
                add("Agents", Go(Agents));
                add("Profile", Go(Profile));
                add("Review and save", Go(Review));
            }
            Welcome => add("Get started", Go(Storage)),
            Storage => {
                if !self.no_history || !self.paired {
                    add(
                        if self.storage == self::Storage::Local {
                            "● Keep it local"
                        } else {
                            "○ Keep it local"
                        },
                        Local,
                    );
                }
                if self.paired {
                    add(
                        if self.storage == self::Storage::Existing {
                            "● Keep existing connection"
                        } else {
                            "○ Keep existing connection"
                        },
                        Existing,
                    );
                }
                if self.allow_connect {
                    add(
                        if self.storage == self::Storage::Connect {
                            "● Connect a server"
                        } else {
                            "○ Connect a server"
                        },
                        Connect,
                    );
                    if self.storage == self::Storage::Connect {
                        add(&format!("Server URL   {}", self.url), Edit(Field::Url));
                        add(
                            if self.token.is_empty() {
                                "Enter owner token or pairing code"
                            } else {
                                "Owner token / code   ••••••"
                            },
                            Edit(Field::Token),
                        );
                        add("Test connection", Check);
                    }
                }
                add("Continue", Go(if self.returning { Review } else { Agents }));
            }
            Agents => {
                for (i, _) in self
                    .agents
                    .iter()
                    .enumerate()
                    .filter(|(i, a)| self.found[*i] || self.prefs.sources.contains(&a.id))
                {
                    let (name, status, enabled) = self.agent_choice(i);
                    add(
                        &format!("{} {name}   {status}", if enabled { "[x]" } else { "[ ]" }),
                        Toggle(i),
                    );
                }
                add("Add or locate an agent", Go(Missing));
                add("Scan again", Rescan);
                add(
                    "Continue",
                    Go(if self.returning { Review } else { Profile }),
                );
            }
            Missing => {
                for (i, a) in self.agents.iter().enumerate() {
                    add(&a.name, Edit(Field::Path(i)));
                }
            }
            Profile => {
                add(
                    &format!("Device name   {}", self.prefs.device),
                    Edit(Field::Device),
                );
                add(
                    &format!("Username   {}", self.prefs.username),
                    Edit(Field::Username),
                );
                add(
                    &format!(
                        "Profile picture   {}",
                        if self.prefs.photo.is_empty() {
                            "Choose local image"
                        } else {
                            &self.prefs.photo
                        }
                    ),
                    Edit(Field::Photo),
                );
                if self.legacy {
                    add(
                        if self.import {
                            "[x] Import earlier history.sqlite"
                        } else {
                            "[ ] Import earlier history.sqlite"
                        },
                        Import,
                    );
                }
                add("Review setup", Go(Review));
            }
            Review => add(
                if self.storage == self::Storage::Connect {
                    "Enroll, sync and open dashboard"
                } else {
                    "Save and open dashboard"
                },
                Finish,
            ),
        }
        if let Some(prev) = self.previous() {
            add("Back", Go(prev));
        }
        rows
    }
    fn previous(&self) -> Option<Page> {
        use Page::*;
        match self.page {
            Welcome | Settings => None,
            Storage | Agents | Profile | Review if self.returning => Some(Settings),
            Storage => Some(Welcome),
            Agents => Some(Storage),
            Missing => Some(Agents),
            Profile => Some(Agents),
            Review => Some(Profile),
        }
    }
    pub fn back(&mut self) -> bool {
        self.message.clear();
        if self.editing.take().is_some() {
            self.input.clear();
            true
        } else if let Some(p) = self.previous() {
            self.page = p;
            true
        } else {
            false
        }
    }
    pub fn activate(&mut self, a: Action) -> Result<(), String> {
        self.message.clear();
        match a {
            Action::Go(Page::Agents | Page::Review)
                if self.storage == Storage::Connect
                    && (self.url.trim().is_empty() || self.token.trim().is_empty()) =>
            {
                return Err("Enter a server URL and owner token or pairing code first.".into());
            }
            Action::Go(p) => {
                self.page = p;
                if p == Page::Agents {
                    self.scan_agents();
                }
            }
            Action::Local if self.no_history && self.paired => {
                return Err("Disconnecting requires retained history.".into());
            }
            Action::Local => {
                self.storage = Storage::Local;
                self.token.clear();
            }
            Action::Connect if !self.allow_connect => {
                return Err("Enrollment requires networking and retained history.".into());
            }
            Action::Connect => self.storage = Storage::Connect,
            Action::Existing => {
                self.storage = Storage::Existing;
                self.token.clear();
            }
            Action::Toggle(i) => {
                let id = &self.agents[i].id;
                if self.prefs.sources.contains(id) {
                    self.prefs.sources.retain(|a| a != id)
                } else {
                    self.prefs.sources.push(id.clone())
                }
            }
            Action::Import if self.legacy => self.import = !self.import,
            Action::Import => return Err("Earlier history is unavailable for import.".into()),
            Action::Rescan if self.scan.is_none() => {
                self.scan_agents();
            }
            Action::Rescan => {}
            Action::Edit(f) => {
                self.input = match &f {
                    Field::Url => self.url.clone(),
                    Field::Token => String::new(),
                    Field::Device => self.prefs.device.clone(),
                    Field::Username => self.prefs.username.clone(),
                    Field::Photo => self.prefs.photo.clone(),
                    Field::Path(i) => self.path(*i).to_owned(),
                };
                self.editing = Some(f);
            }
            Action::Check => {
                if !self.allow_connect || self.storage != Storage::Connect {
                    return Err("Select Connect a server first.".into());
                }
                client::check_server(&self.url, crate::sync::REQUEST_TIMEOUT)?;
                self.message = "Server reachable. Enrollment happens when you confirm.".into();
            }
            Action::Finish => return Err("Finish setup using the save action.".into()),
        }
        Ok(())
    }
    pub fn accept(&mut self) -> Result<(), String> {
        let value = if self.editing_file().is_some() && !self.input.trim().is_empty() {
            self.input.clone()
        } else {
            self.input.trim().to_owned()
        };
        if value.chars().any(char::is_control) {
            return Err("Remove control characters from this field.".into());
        }
        match self.editing.as_ref() {
            Some(Field::Device) if value.is_empty() => return Err("Enter a device name.".into()),
            Some(Field::Device) => self.prefs.device = value,
            Some(Field::Username) => self.prefs.username = value,
            Some(Field::Photo) => {
                if !value.is_empty()
                    && (!Path::new(&value).is_absolute()
                        || !Path::new(&value).is_file()
                        || !matches!(
                            Path::new(&value)
                                .extension()
                                .and_then(|x| x.to_str())
                                .unwrap_or("")
                                .to_ascii_lowercase()
                                .as_str(),
                            "png" | "jpg" | "jpeg" | "gif" | "webp"
                        ))
                {
                    return Err("Enter the full path to a PNG, JPEG, GIF or WebP image.".into());
                }
                self.prefs.photo = value;
            }
            Some(Field::Path(i)) => {
                let i = *i;
                let p = Path::new(&value);
                let agent = &self.agents[i];
                if !p.is_absolute() || !path_found(agent, &value) {
                    return Err(format!(
                        "Enter the full path to an existing {}.",
                        if source_is_file(agent) {
                            "file"
                        } else {
                            "folder"
                        }
                    ));
                }
                let id = agent.id.clone();
                self.prefs.paths.insert(id.as_str().into(), value);
                if !self.prefs.sources.contains(&id) {
                    self.prefs.sources.push(id);
                }
                self.scan_agents();
                self.page = Page::Agents;
            }
            Some(Field::Url) => {
                if !value.is_empty() {
                    validate_server_url(&value)?;
                }
                if !self.url.is_empty() && self.url != value {
                    self.token.clear();
                }
                self.url = value;
            }
            Some(Field::Token) if !value.is_ascii() => {
                return Err("Enter the owner token or pairing code as plain ASCII text.".into());
            }
            Some(Field::Token) => self.token = value,
            None => {}
        }
        self.input.clear();
        self.editing = None;
        self.message.clear();
        Ok(())
    }
    pub fn finish(&mut self) -> Result<(), String> {
        let legacy = self.import.then(legacy_history_path).unwrap_or_default();
        self.finish_in(&data_dir(), &history_db_path(), &legacy)
    }

    fn finish_in(&mut self, dir: &Path, destination: &Path, legacy: &Path) -> Result<(), String> {
        self.message.clear();
        let disconnect = self.storage == Storage::Local && self.paired;
        if self.storage == Storage::Connect {
            if !self.allow_connect {
                return Err("Enrollment requires networking and retained history.".into());
            }
            if self.url.is_empty() || self.token.is_empty() {
                return Err("Enter a server URL and owner token or pairing code first.".into());
            }
            crate::sync::validate_enrollment(&self.url, &self.prefs.device).map_err(|(_, e)| e)?;
        } else if disconnect && self.no_history {
            return Err("Disconnecting requires retained history.".into());
        }
        let save_error = |e| format!("Cannot save local profile: {e}");
        let profile = self.prefs.stage(dir).map_err(save_error)?;
        let imported = if self.import {
            crate::import::prepare(legacy, destination).map_err(|e| e.to_string())?
        } else {
            Vec::new()
        };
        let scanned = if self.storage == Storage::Connect {
            Some(crate::load::load_with_paths(
                Some(&self.prefs.sources),
                None,
                Some(&self.prefs.paths),
            )?)
        } else {
            None
        };

        let _guard = if self.storage != Storage::Existing || self.import {
            let guard = client::lock_config(dir)?;
            let current = client::load_config(dir);
            let matches_review = match (&self.saved_config, &current) {
                (Ok(reviewed), Ok(current)) => reviewed == current,
                (Err(_), Err(_)) if self.storage != Storage::Existing => {
                    self.invalid_config_fingerprint.is_some()
                        && client::config_fingerprint(dir)? == self.invalid_config_fingerprint
                }
                (_, Err(error)) => return Err(error.clone()),
                _ => false,
            };
            if !matches_review {
                return Err(
                    "The saved cloud connection changed. Reopen setup to review it.".into(),
                );
            }
            Some(guard)
        } else {
            None
        };

        let db = (scanned.is_some() || disconnect || !imported.is_empty())
            .then(|| HistoryDb::open(destination).map_err(|e| e.to_string()))
            .transpose()?;
        let mut enrollment = None;
        if let Some(db) = &db {
            if let Some(scanned) = scanned {
                let (cloud, device) = crate::sync::enroll_locked(
                    dir,
                    db,
                    &self.url,
                    &self.prefs.device,
                    &self.token,
                    || false,
                )?;
                self.saved_config = Ok(Some(cloud.config().clone()));
                self.storage = Storage::Existing;
                self.paired = true;
                self.token.clear();
                enrollment = Some((cloud, device.name));
                db.merge_all(scanned, true).map_err(|e| e.to_string())?;
            } else if disconnect {
                crate::sync::disconnect_locked(dir, db)?;
                self.saved_config = Ok(None);
                self.paired = false;
                self.disconnected = true;
            }
            if !imported.is_empty() {
                db.merge_all(imported, true).map_err(|e| e.to_string())?;
            }
        }
        self.import = false;
        Preferences::install(profile, dir).map_err(save_error)?;
        self.replacing_profile = false;
        if let Some((cloud, name)) = enrollment {
            self.message = match crate::sync::finish_initial_sync(&cloud, &name) {
                crate::sync::Enrollment::Synced(message)
                | crate::sync::Enrollment::Pending(message) => message,
            };
        }
        Ok(())
    }
}

fn validate_server_url(url: &str) -> Result<(), String> {
    // Use the same validation as enrollment without sending a request.
    HttpClient::new(
        &CloudConfig {
            url: url.into(),
            device_id: "validation".into(),
            token: "validation".into(),
        },
        crate::sync::REQUEST_TIMEOUT,
    )
    .map(|_| ())
}

fn default_device_name() -> String {
    let mut hostname = std::process::Command::new("hostname");
    if !cfg!(windows) {
        hostname.arg("-s");
    }
    hostname
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "This device".into())
}

fn source_is_file(agent: &ProviderInfo) -> bool {
    matches!(
        agent.id.as_str(),
        "commandcode" | "crush" | "goose" | "hermes" | "opencode" | "zcode" | "zed"
    )
}

fn path_found(agent: &ProviderInfo, path: &str) -> bool {
    let path = Path::new(path);
    if source_is_file(agent) {
        path.is_file()
    } else {
        path.is_dir()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved_config(url: String) -> CloudConfig {
        CloudConfig {
            url,
            token: "fixture-device-token".into(),
            device_id: "fixture".into(),
        }
    }

    fn import_fixture(dir: &Path) -> std::path::PathBuf {
        let path = dir.join("earlier-history.json");
        let backup = serde_json::json!({
            "version": 1,
            "deviceId": "fixture",
            "exportedAt": "",
            "harnesses": {
                "grok": {
                    "sessions": [["fixture", {"session": tokenwhor_core::testing::s(100), "observedAt": 1}]],
                    "quotas": []
                }
            }
        });
        fs::write(&path, serde_json::to_vec(&backup).unwrap()).unwrap();
        path
    }

    #[test]
    fn disconnect_rechecks_the_reviewed_token_under_lock_before_importing() {
        let dir = tempfile::tempdir().unwrap();
        let config = saved_config("https://fixture.example.invalid".into());
        client::save_config(dir.path(), &config).unwrap();
        let source = import_fixture(dir.path());
        let destination = dir.path().join("history-v2.sqlite");
        let mut wizard = Wizard::new_in(dir.path(), vec![], true, false, false).unwrap();
        wizard.activate(Action::Local).unwrap();
        wizard.activate(Action::Import).unwrap();

        let guard = client::lock_config(dir.path()).unwrap();
        let rotated = CloudConfig {
            token: "rotated-fixture-token".into(),
            ..config
        };
        std::thread::scope(|scope| {
            let finish = scope.spawn(|| wizard.finish_in(dir.path(), &destination, &source));
            client::save_config(dir.path(), &rotated).unwrap();
            drop(guard);
            assert!(
                finish
                    .join()
                    .unwrap()
                    .unwrap_err()
                    .contains("connection changed")
            );
        });

        assert_eq!(client::load_config(dir.path()).unwrap(), Some(rotated));
        assert!(!destination.exists());
        assert!(!wizard.take_disconnected());
    }

    #[test]
    fn local_setup_can_remove_only_the_damaged_credential_it_reviewed() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = saved_config("https://fixture.example.invalid".into());
        client::save_config(dir.path(), &cfg).unwrap();
        let path = dir.path().join("cloud-device.json");
        fs::write(&path, b"{bad-one").unwrap();
        let db = dir.path().join("history.sqlite");
        let mut before = Wizard::new_in(dir.path(), vec![], true, false, false).unwrap();
        before.activate(Action::Local).unwrap();
        fs::write(&path, b"{bad-two").unwrap();
        assert!(
            before
                .finish_in(dir.path(), &db, &db)
                .unwrap_err()
                .contains("connection changed")
        );
        assert!(path.is_file());

        let mut after = Wizard::new_in(dir.path(), vec![], true, false, false).unwrap();
        after.activate(Action::Local).unwrap();
        after.finish_in(dir.path(), &db, &db).unwrap();
        assert!(after.take_disconnected());
        assert!(client::load_config(dir.path()).unwrap().is_none());
    }

    #[test]
    fn failed_enrollment_leaves_the_previous_backend_without_imported_rows() {
        use std::{io::Read, net::TcpListener, time::Duration};

        let dir = tempfile::tempdir().unwrap();
        let config = saved_config("https://fixture.example.invalid".into());
        client::save_config(dir.path(), &config).unwrap();
        let source = import_fixture(dir.path());
        let destination = dir.path().join("history-v2.sqlite");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut wizard = Wizard::new_in(dir.path(), vec![], true, false, false).unwrap();
        wizard.activate(Action::Connect).unwrap();
        wizard.activate(Action::Import).unwrap();
        wizard.url = format!("http://{}", listener.local_addr().unwrap());
        wizard.token = "fixture-owner-token".into();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut request = Vec::new();
            let mut buffer = [0; 512];
            while !request.windows(4).any(|part| part == b"\r\n\r\n") {
                let n = stream.read(&mut buffer).unwrap();
                assert!(n > 0);
                request.extend_from_slice(&buffer[..n]);
            }
            assert!(request.starts_with(b"POST /v1/enroll "));
            stream
                .write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .unwrap();
        });
        let error = wizard
            .finish_in(dir.path(), &destination, &source)
            .unwrap_err();
        assert_eq!(error, "enrollment failed: cloud request returned HTTP 503");
        server.join().unwrap();
        assert_eq!(client::load_config(dir.path()).unwrap(), Some(config));
        let db = HistoryDb::open(&destination).unwrap();
        assert!(db.read_all_state().unwrap().is_empty());
        assert_eq!(db.pending_change_count().unwrap(), 0);
    }

    #[test]
    fn disconnect_imports_locally_and_rejects_a_sync_using_the_previous_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let config = saved_config("https://fixture.example.invalid".into());
        client::save_config(dir.path(), &config).unwrap();
        let source = import_fixture(dir.path());
        let destination = dir.path().join("history-v2.sqlite");
        let previous_db = HistoryDb::open(&destination).unwrap();
        let stale = previous_db.configured_cloud(dir.path()).unwrap().unwrap();
        let mut wizard = Wizard::new_in(dir.path(), vec![], true, false, false).unwrap();
        wizard.activate(Action::Local).unwrap();
        wizard.activate(Action::Import).unwrap();
        wizard.finish_in(dir.path(), &destination, &source).unwrap();

        let db = HistoryDb::open(&destination).unwrap();
        assert!(client::load_config(dir.path()).unwrap().is_none());
        assert!(wizard.take_disconnected());
        assert!(!wizard.take_disconnected());
        assert_eq!(db.pending_change_count().unwrap(), 1);
        let session = &db.read_state("grok").unwrap().sessions[0].session;
        assert_eq!(session.harness.as_str(), "grok");
        assert_eq!(
            crate::sync::sync_cloud(&stale).unwrap_err(),
            "cloud enrollment changed during sync"
        );
    }

    #[test]
    fn setup_can_replace_an_invalid_profile_without_overwriting_it_on_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("profile.json");
        let original = br#"{"device":"fixture","sources":"private fixture text"}"#;
        fs::write(&path, original).unwrap();

        let err = Preferences::read(&path).err().unwrap();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(!err.to_string().contains("private fixture text"));
        let wizard = Wizard::new_in(dir.path(), vec![], false, true, false).unwrap();
        assert!(wizard.detail().contains("Finish setup to replace it"));
        let staged = wizard.prefs.stage(dir.path()).unwrap();
        assert_eq!(fs::read(&path).unwrap(), original);
        Preferences::install(staged, dir.path()).unwrap();
        assert!(Preferences::read(&path).unwrap().unwrap() == wizard.prefs);
    }

    #[test]
    fn discovery_uses_the_agent_kind_even_when_an_override_has_no_extension() {
        let dir = tempfile::tempdir().unwrap();
        let location = dir.path().join("usage");
        fs::write(&location, b"fixture").unwrap();
        let file = ProviderInfo::new("opencode", "OpenCode", location.to_str().unwrap());
        let folder = ProviderInfo::new("codex", "Codex CLI", location.to_str().unwrap());
        let mut wizard =
            Wizard::new_in(dir.path(), vec![file, folder], false, true, false).unwrap();
        assert_eq!(wizard.found, [true, false]);
        assert_eq!(wizard.prefs.sources, [HarnessId::new("opencode")]);
        wizard.activate(Action::Edit(Field::Path(0))).unwrap();
        assert_eq!(wizard.editing_file(), Some(true));
        wizard.input = dir.path().to_str().unwrap().into();
        assert!(wizard.accept().unwrap_err().contains("existing file"));
    }

    #[test]
    fn editing_the_server_address_drops_the_previous_server_token() {
        let dir = tempfile::tempdir().unwrap();
        let mut wizard = Wizard::new_in(dir.path(), vec![], false, false, false).unwrap();
        wizard.activate(Action::Connect).unwrap();
        wizard.activate(Action::Edit(Field::Url)).unwrap();
        wizard.paste("https://first.example.invalid");
        wizard.accept().unwrap();
        wizard.activate(Action::Edit(Field::Token)).unwrap();
        wizard.paste("  fixture-owner-token\n");
        assert_eq!(
            wizard.shown_input(),
            "•".repeat("fixture-owner-token".len())
        );
        wizard.accept().unwrap();

        wizard.activate(Action::Edit(Field::Url)).unwrap();
        wizard.input = "https://second.example.invalid?token=fixture".into();
        assert!(wizard.accept().unwrap_err().contains("credentials"));
        assert_eq!(wizard.url, "https://first.example.invalid");
        wizard.input = "https://second.example.invalid".into();
        wizard.accept().unwrap();
        assert!(wizard.finish().unwrap_err().contains("URL and owner token"));
        assert!(!dir.path().join("profile.json").exists());
    }

    #[test]
    fn no_history_mode_keeps_an_existing_connection() {
        let dir = tempfile::tempdir().unwrap();
        client::save_config(
            dir.path(),
            &CloudConfig {
                url: "https://fixture.example.invalid".into(),
                token: "fixture-device-token".into(),
                device_id: "fixture".into(),
            },
        )
        .unwrap();
        let mut wizard = Wizard::new_in(dir.path(), vec![], false, false, true).unwrap();
        wizard.activate(Action::Go(Page::Storage)).unwrap();
        assert!(
            wizard
                .rows()
                .iter()
                .all(|(_, a)| !matches!(a, Action::Local | Action::Connect))
        );
        assert!(
            wizard
                .activate(Action::Local)
                .unwrap_err()
                .contains("retained history")
        );
        assert!(wizard.connected_server().is_some());
    }
}
