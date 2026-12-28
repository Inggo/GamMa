//! The iced GUI: state, messages and `update`. Layout lives in `view.rs`.
//!
//! The model is iced's usual one: `update` gets a [`Message`], changes
//! [`App`], and may hand back a [`Task`] for work that must not block the
//! window. Anything that touches the disk heavily (scanning, adding,
//! removing, backups) is an [`Op`] run on a worker thread through
//! [`start`](App::start): a worker thread streams [`Progress`] back (the
//! current step, animation ticks, the result). While that runs, a blocking
//! overlay shows what is happening; it stays up through the rescan that
//! follows, so it only goes away once the screen shows the new state.
//!
//! The artwork picker is ArFi's iced component (`gamma_arfi::ui`). Its state
//! lives in [`App::artwork`], it's drawn in place of the main view, and
//! writing the files it picked is an [`Op::ArtApply`] like any other op.

mod view;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use iced::Task;
use iced::futures::channel::{mpsc, oneshot};

use gamma::env::Env;
use gamma::library::{self, Details, Game, LauncherKind, Leftover, Library};
use gamma_arfi::ui as arfi;
use gamma::ops::{self, AddOptions, Plan, Side};
use gamma::saves::{self, Backup};
use gamma::settings::{AddLaunchers, Settings};
use gamma::{launch, naming, steam, util};

pub fn run(select: Option<String>, demo_busy: bool, open: Option<String>) -> iced::Result {
    let boot = move || {
        let (mut app, task) = App::new(select.clone());
        app.open_after_scan = match open.as_deref() {
            Some("settings") => Some(Message::OpenSettings),
            Some("leftovers") => Some(Message::OpenLeftovers),
            Some("remove") => Some(Message::OpenRemove),
            Some("artwork") => Some(Message::OpenArtwork { root: None, exe: None }),
            _ => None,
        };
        let demo = if demo_busy { Task::done(Message::Run(Op::Demo)) } else { Task::none() };
        (app, Task::batch([task, demo]))
    };
    // the app id ties the window to gamma.desktop (taskbar icon, grouping)
    let window = iced::window::Settings {
        platform_specific: iced::window::settings::PlatformSpecific { application_id: "gamma".into(), ..Default::default() },
        ..Default::default()
    };
    iced::application(boot, App::update, App::view)
        .window(window)
        .title(App::title)
        .window_size((1180.0, 760.0))
        .centered()
        .run()
}

/// Background work. Each variant is one user action; [`Op::execute`] runs
/// it on a worker thread and returns log lines for the status bar.
#[derive(Debug, Clone)]
pub enum Op {
    /// With `artwork`, the picker opens for the new game afterwards.
    Add { options: AddOptions, artwork: bool },
    /// Write the artwork the picker's Apply confirmed.
    ArtApply { plan: gamma_arfi::Plan, game: String },
    ApplyPlan { plan: Plan, what: String },
    Rename { game: Box<Game>, name: String },
    SetProton { appid: u32, tool: String },
    SetIcon { game: Box<Game>, src: Option<PathBuf> },
    SandboxAll { game: Box<Game> },
    Backup { game: Box<Game> },
    Restore { game: Box<Game>, backup: PathBuf },
    Wipe { game: Box<Game> },
    /// The header's Steam button: quit Steam, so several Steam edits in a row
    /// don't each close and restart it.
    CloseSteam,
    StartSteam,
    /// `--demo-busy`: changes nothing, only walks through a few steps so the
    /// progress overlay can be seen and screenshotted.
    Demo,
}

impl Op {
    fn label(&self) -> String {
        match self {
            Op::Add { options, .. } => format!("Setting up {}", options.name),
            Op::ApplyPlan { what, .. } => what.clone(),
            Op::ArtApply { game, .. } => format!("Writing artwork for {game}"),
            Op::Rename { name, .. } => format!("Renaming to {name}"),
            Op::SetProton { tool, .. } => format!("Switching Proton to {tool}"),
            Op::SetIcon { game, .. } => format!("Changing the icon of {}", game.name),
            Op::SandboxAll { game } => format!("Sandboxing {}", game.name),
            Op::Backup { game } => format!("Backing up {}", game.name),
            Op::Restore { game, .. } => format!("Restoring {}", game.name),
            Op::Wipe { game } => format!("Wiping saves of {}", game.name),
            Op::CloseSteam => "Closing Steam".into(),
            Op::StartSteam => "Starting Steam".into(),
            Op::Demo => "Demo task (changes nothing)".into(),
        }
    }

    /// Must Steam be closed first? Mirrors the checks inside `ops`, so the
    /// user is asked before the work starts instead of getting an error.
    fn needs_steam_closed(&self) -> bool {
        match self {
            Op::Add { options, .. } => options.steam,
            Op::ApplyPlan { plan, .. } => plan.needs_steam_closed(),
            Op::Rename { game, .. } | Op::SetIcon { game, .. } => game.has_steam(),
            Op::SandboxAll { game } => ops::sandbox_all_needs_steam(game),
            Op::SetProton { .. } => true,
            Op::Backup { .. } | Op::Restore { .. } | Op::Wipe { .. } | Op::Demo => false,
            Op::CloseSteam | Op::StartSteam => false,
            // Steam reads the grid folder, it doesn't overwrite it
            Op::ArtApply { .. } => false,
        }
    }

    /// Run on a worker thread. `step` updates the progress overlay.
    fn execute(self, env: &Env, step: &dyn Fn(String)) -> anyhow::Result<Vec<String>> {
        match self {
            // the artwork picker opens after the rescan (see `After`)
            Op::Add { options, .. } => ops::add(env, &options).map(|r| r.log),
            Op::ApplyPlan { plan, .. } => plan.apply(env),
            Op::ArtApply { plan, .. } => gamma_arfi::apply(&plan, step),
            Op::Rename { game, name } => ops::rename(env, &game, &name),
            Op::SetProton { appid, tool } => ops::set_proton(env, appid, &tool),
            Op::SetIcon { game, src } => ops::set_icon(env, &game, src.as_deref()),
            Op::SandboxAll { game } => ops::sandbox_all(env, &game),
            Op::Backup { game } => saves::create(env, &game).map(|p| vec![format!("backup: {}", p.display())]),
            Op::Restore { game, backup } => {
                saves::restore(env, &game, &backup).map(|_| vec![format!("restored {}", backup.display())])
            }
            Op::Wipe { game } => saves::wipe(env, &game).map(|n| vec![format!("deleted {n} item(s) from the save folder")]),
            Op::CloseSteam => {
                step("Waiting for Steam to exit (up to 90 s)".into());
                steam::shutdown()?;
                Ok(vec!["Steam closed".into()])
            }
            Op::StartSteam => {
                step("Waiting for Steam to come up".into());
                steam::start()?;
                Ok(vec![if steam::wait_running(Duration::from_secs(30)) {
                    "Steam started".into()
                } else {
                    "Steam was started but isn't running yet; it may still be loading".into()
                }])
            }
            Op::Demo => {
                for s in ["Pretending to close Steam", "Pretending to edit shortcuts.vdf", "Pretending to start Steam"] {
                    step(s.into());
                    std::thread::sleep(Duration::from_secs(4));
                }
                Ok(vec!["demo finished, nothing was changed".into()])
            }
        }
    }
}

/// A path shown in a pick list.
#[derive(Debug, Clone, PartialEq)]
pub struct Choice(pub PathBuf);

impl std::fmt::Display for Choice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0.display())
    }
}

#[derive(Debug, Clone, Default)]
pub struct AddForm {
    pub exe: String,
    pub name: String,
    pub slug: String,
    /// Once the user types a name/slug, picking another exe no longer overwrites it.
    pub name_edited: bool,
    pub slug_edited: bool,
    pub menu: bool,
    pub steam: bool,
    pub artwork: bool,
    pub force: bool,
    pub proton: Option<String>,
    /// Executables found in the folder, when setting up an existing folder.
    pub candidates: Vec<Choice>,
    /// A native launcher next to the chosen .exe, found when the exe was picked.
    pub native: Option<PathBuf>,
    pub error: Option<String>,
}

impl AddForm {
    pub fn is_exe(&self) -> bool {
        self.exe.to_lowercase().ends_with(".exe")
    }
    pub fn native_note(&self) -> Option<&Path> {
        self.native.as_deref()
    }
}

/// The Settings dialog: the library list being edited.
#[derive(Debug, Clone, Default)]
pub struct SettingsForm {
    pub libraries: Vec<String>,
    pub tag: String,
    pub steamgriddb_key: String,
    pub add_launchers: AddLaunchers,
    /// Games whose game folder (and save-folder name) the edit would change:
    /// "name: old -> new". Recomputed on every edit.
    pub changes: Vec<String>,
    pub error: Option<String>,
}

impl SettingsForm {
    fn settings(&self) -> Settings {
        let key = self.steamgriddb_key.trim();
        Settings {
            libraries: self.libraries.iter().map(|l| l.trim()).filter(|l| !l.is_empty()).map(PathBuf::from).collect(),
            tag: self.tag.trim().to_string(),
            steamgriddb_key: (!key.is_empty()).then(|| key.to_string()),
            add_launchers: self.add_launchers,
        }
    }
}

#[derive(Debug, Clone)]
pub enum Modal {
    Add(AddForm),
    Settings(SettingsForm),
    /// `sides`: offer the Steam only / Wine only / All buttons (the Remove dialog).
    Plan { title: String, plan: Plan, action: String, sides: bool },
    Rename { game: Box<Game>, name: String },
    /// Steam is running and `op` needs it closed.
    SteamClose(Op),
    Confirm { text: String, op: Op },
    Text { title: String, body: String },
}

#[derive(Debug, Clone)]
pub enum Message {
    Rescan,
    Scanned(Result<Library, String>),
    /// Background results for the scan of this generation; older ones are dropped.
    Detail(u64, Detail),
    /// An on-demand check of one game (on a network mount) finished.
    Checked(PathBuf, Result<Details, String>),
    /// The Remove plan, built on a worker thread: (game name, plan).
    RemovePlanned(Result<(String, Result<Plan, String>), String>),
    Filter(String),
    Select(PathBuf),

    Play { exe: PathBuf, debug: bool },
    PlaySteam(u32),
    Open(PathBuf),
    /// The selected game's Find artwork button for one Steam shortcut.
    Artwork { appid: u32 },
    /// Open the picker for the game at `root` (default: the selected one),
    /// for its Steam shortcut running `exe` (default: the first one).
    OpenArtwork { root: Option<PathBuf>, exe: Option<PathBuf> },
    /// A message for the picker with this id; stale ids are dropped.
    Arfi(u64, arfi::Message),
    ShowLog,

    OpenAdd(Option<PathBuf>),
    /// Launchable files found in the game folder the Add dialog opened for.
    AddCandidates(PathBuf, Result<Vec<PathBuf>, String>),
    AddExe(String),
    AddBrowse,
    AddPicked(Option<PathBuf>),
    AddCandidate(Choice),
    AddName(String),
    AddSlug(String),
    AddMenu(bool),
    AddSteam(bool),
    AddArtwork(bool),
    AddForce(bool),
    AddProton(String),
    AddSubmit,

    OpenRemove,
    OpenLeftovers,
    PlanToggle(usize, bool),
    PlanSide(Side),
    PlanApply,

    OpenRename,
    RenameInput(String),
    RenameSubmit,
    SetProton { appid: u32, tool: String },
    PickIcon,
    IconPicked(Option<PathBuf>),
    ReextractIcon,
    SandboxAll,
    Backup,
    BackupChoice(Backup),
    Restore,
    Wipe,

    OpenSettings,
    SettingsEdit(usize, String),
    SettingsRemove(usize),
    SettingsBrowse,
    SettingsPicked(Option<PathBuf>),
    SettingsKey(String),
    SettingsTag(String),
    SettingsAddLaunchers(AddLaunchers),
    SettingsSave,

    /// Header button: close Steam if it runs, start it if not.
    ToggleSteam,
    Run(Op),
    SteamConfirmed,
    Progress(Progress),
    ShowDetails,
    CloseModal,
}

/// What a worker thread reports while an [`Op`] runs.
#[derive(Debug, Clone)]
pub enum Progress {
    Step(String),
    /// Animation tick, about 12 per second, only while something runs.
    Tick,
    Done(Result<Vec<String>, String>),
}

/// The task the overlay shows.
#[derive(Debug, Clone)]
pub struct Busy {
    pub label: String,
    pub step: String,
    pub started: Instant,
    pub tick: u32,
    /// The work is done and the library is being rescanned.
    pub finishing: bool,
    pub after: After,
}

/// What the GUI does once an op is done.
#[derive(Debug, Clone)]
pub enum After {
    Nothing,
    /// Tell the picker how writing went.
    ArtApplied,
    /// After the rescan, open the picker for the game just added.
    OpenArtwork { root: PathBuf, exe: PathBuf },
}

/// The open artwork picker. `ui::State` isn't `Clone`, so it lives here
/// rather than in [`Modal`].
pub struct Artwork {
    /// Tags its messages: a picker closed and reopened for another game must
    /// not receive the old one's late results.
    pub id: u64,
    pub game: String,
    pub state: arfi::State,
}

pub struct App {
    env: Env,
    lib: Library,
    scanning: bool,
    filter: String,
    selected: Option<PathBuf>,
    steam_running: bool,
    busy: Option<Busy>,
    /// An op finished while a scan was already running: scan again after it,
    /// so the screen reflects the op's changes.
    rescan_pending: bool,
    /// Outcome of the last operation: (ok, log lines).
    last: Option<(bool, Vec<String>)>,
    modal: Option<Modal>,
    backups: Vec<Backup>,
    backup_choice: Option<Backup>,
    /// `--select`: name fragment to select after the first scan.
    preselect: Option<String>,
    /// `--open`: dialog to open after the first scan (also the picker after Add).
    open_after_scan: Option<Message>,
    /// The artwork picker, drawn in place of the main view while open.
    artwork: Option<Artwork>,
    artwork_seq: u64,
    /// Counts scans; background results carry the number of their scan, and
    /// a background pass stops early once a newer scan has started.
    scan_gen: Arc<AtomicU64>,
    /// `--open leftovers`: waits for the background pass, not just the scan.
    open_after_details: Option<Message>,
    /// The background pass has finished: details for every local game, and
    /// the leftovers list.
    details_done: bool,
    /// Games on a network mount being checked on demand right now.
    checking: BTreeSet<PathBuf>,
}

/// What the background pass after a quick scan sends back, in this order:
/// every local game's details, games found in network libraries, leftovers.
#[derive(Debug, Clone)]
pub enum Detail {
    Game(PathBuf, Details),
    Found(Vec<Game>),
    Leftovers(Vec<Leftover>),
}

/// Run blocking work on its own thread and await it from iced's executor.
/// A panic in the work becomes an error message instead of a crash.
fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> impl Future<Output = Result<T, String>> {
    let (tx, rx) = oneshot::channel();
    std::thread::spawn(move || {
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).map_err(|p| {
            p.downcast_ref::<String>()
                .cloned()
                .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_else(|| "worker thread panicked".into())
        });
        let _ = tx.send(r);
    });
    async move { rx.await.unwrap_or_else(|_| Err("worker thread vanished".into())) }
}

async fn pick_file(title: &'static str, dir: Option<PathBuf>, images: bool) -> Option<PathBuf> {
    blocking(move || {
        let mut d = rfd::FileDialog::new().set_title(title);
        if let Some(dir) = dir.filter(|d| d.is_dir()) {
            d = d.set_directory(dir);
        }
        if images {
            d = d.add_filter("Images", &["png", "jpg", "jpeg", "webp", "ico", "bmp", "svg"]);
        }
        d.pick_file()
    })
    .await
    .ok()
    .flatten()
}

async fn pick_folder(title: &'static str, dir: Option<PathBuf>) -> Option<PathBuf> {
    blocking(move || {
        let mut d = rfd::FileDialog::new().set_title(title);
        if let Some(dir) = dir.filter(|d| d.is_dir()) {
            d = d.set_directory(dir);
        }
        d.pick_folder()
    })
    .await
    .ok()
    .flatten()
}

impl App {
    fn new(select: Option<String>) -> (Self, Task<Message>) {
        let env = Env::detect();
        // keep the installed sandbox script in step with this build (launchers run it without GamMa)
        let last = match gamma::sandbox::install(&env) {
            Ok(Some(p)) => Some((true, vec![format!("installed the sandbox script: {}", p.display())])),
            Ok(None) => None,
            Err(e) => Some((false, vec![format!("couldn't install the sandbox script: {e:#}")])),
        };
        let app = App {
            preselect: select.map(|s| s.to_lowercase()),
            env,
            lib: Library::default(),
            scanning: false,
            filter: String::new(),
            selected: None,
            steam_running: false,
            busy: None,
            rescan_pending: false,
            last,
            modal: None,
            backups: Vec::new(),
            backup_choice: None,
            open_after_scan: None,
            artwork: None,
            artwork_seq: 0,
            scan_gen: Arc::new(AtomicU64::new(0)),
            open_after_details: None,
            details_done: false,
            checking: BTreeSet::new(),
        };
        (app, Task::done(Message::Rescan))
    }

    fn title(&self) -> String {
        match &self.artwork {
            Some(a) => format!("GamMa: artwork for {}", a.game),
            None => "GamMa".into(),
        }
    }

    pub fn selected_game(&self) -> Option<&Game> {
        self.selected.as_ref().and_then(|r| self.lib.game(r))
    }

    fn refresh_backups(&mut self) {
        self.backups = self.selected_game().map(|g| saves::list(&self.env, g)).unwrap_or_default();
        if !self.backup_choice.as_ref().is_some_and(|b| self.backups.contains(b)) {
            self.backup_choice = self.backups.first().cloned();
        }
    }

    fn fail(&mut self, msg: impl Into<String>) {
        self.last = Some((false, vec![msg.into()]));
    }

    fn scan(&mut self) -> Task<Message> {
        if self.scanning {
            return Task::none();
        }
        self.scanning = true;
        let env = self.env.clone();
        Task::perform(blocking(move || library::scan_quick(&env)), Message::Scanned)
    }

    /// After a quick scan: check every local game on a worker thread and
    /// stream the results back, then network-library folders, then
    /// leftovers (which need the details: unchecked games count as alive).
    fn check_in_background(&mut self) -> Task<Message> {
        let gen_ = self.scan_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let current = self.scan_gen.clone();
        self.details_done = false;
        let env = self.env.clone();
        let mut lib = self.lib.clone();
        let (tx, rx) = mpsc::unbounded::<Detail>();
        std::thread::spawn(move || {
            // every local game, including those still showing details kept from the last scan
            let todo: Vec<Game> = lib.games.iter().filter(|g| !g.network).cloned().collect();
            for g in todo {
                if current.load(Ordering::SeqCst) != gen_ {
                    return; // a newer scan has its own pass
                }
                let d = library::check(&env, &g);
                lib.set_details(&g.root, d.clone());
                if tx.unbounded_send(Detail::Game(g.root, d)).is_err() {
                    return; // the window is gone
                }
            }
            let found = library::network_library_games(&env, &lib);
            if !found.is_empty() {
                lib.games.extend(found.iter().cloned());
                let _ = tx.unbounded_send(Detail::Found(found));
            }
            let _ = tx.unbounded_send(Detail::Leftovers(library::find_leftovers(&env, &lib)));
        });
        Task::run(rx, move |d| Message::Detail(gen_, d))
    }

    /// Check the selected game now if it's on a network mount and hasn't
    /// been checked yet (local games are done by the background pass).
    fn check_selected(&mut self) -> Task<Message> {
        let Some(g) = self.selected_game() else { return Task::none() };
        if !g.network || g.details.is_some() || self.checking.contains(&g.root) {
            return Task::none();
        }
        let (env, g) = (self.env.clone(), g.clone());
        let root = g.root.clone();
        self.checking.insert(root.clone());
        Task::perform(blocking(move || library::check(&env, &g)), move |r| Message::Checked(root.clone(), r))
    }

    /// Run `op` on a worker thread (closing Steam before and starting it
    /// after if `restart_steam`). Progress comes back as a stream of
    /// [`Message::Progress`]; a second thread sends animation ticks until the
    /// work is done.
    fn start(&mut self, op: Op, restart_steam: bool) -> Task<Message> {
        let label = op.label();
        let after = match &op {
            Op::Add { options, artwork: true } if options.steam => {
                let exe = util::resolve(&options.exe);
                After::OpenArtwork { root: naming::game_root(&exe, &self.env.library_roots()), exe }
            }
            Op::ArtApply { .. } => After::ArtApplied,
            _ => After::Nothing,
        };
        self.busy = Some(Busy { step: String::new(), label, started: Instant::now(), tick: 0, finishing: false, after });
        self.modal = None;
        let env = self.env.clone();
        let (tx, rx) = mpsc::unbounded::<Progress>();
        let done = Arc::new(AtomicBool::new(false));

        let (ticker_tx, ticker_done) = (tx.clone(), done.clone());
        std::thread::spawn(move || {
            while !ticker_done.load(Ordering::Relaxed) && ticker_tx.unbounded_send(Progress::Tick).is_ok() {
                std::thread::sleep(Duration::from_millis(80));
            }
        });

        std::thread::spawn(move || {
            let step = |s: String| {
                let _ = tx.unbounded_send(Progress::Step(s));
            };
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> anyhow::Result<Vec<String>> {
                if restart_steam {
                    step("Closing Steam (waiting for it to exit, up to 90 s)".into());
                    steam::shutdown()?;
                }
                step("Working".into());
                let r = op.execute(&env, &step);
                if restart_steam {
                    step("Starting Steam again".into());
                    steam::start()?;
                }
                r
            }));
            let r = match r {
                Ok(r) => r.map_err(|e| format!("{e:#}")),
                Err(_) => Err("the task crashed (worker thread panicked)".into()),
            };
            done.store(true, Ordering::Relaxed);
            let _ = tx.unbounded_send(Progress::Done(r));
        });

        Task::run(rx, Message::Progress)
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Rescan => return self.scan(),
            Message::Scanned(r) => {
                self.scanning = false;
                if self.rescan_pending {
                    // this scan started before the last op finished: its result is stale
                    self.rescan_pending = false;
                    return self.scan();
                }
                if self.busy.as_ref().is_some_and(|b| b.finishing) {
                    self.busy = None;
                }
                self.steam_running = steam::is_running();
                match r {
                    Ok(mut lib) => {
                        // keep the last details until the new ones arrive, so the
                        // screen doesn't blank out on every rescan (network games
                        // aren't kept: they're only re-checked when opened)
                        for g in lib.games.iter_mut().filter(|g| !g.network) {
                            if let Some(old) = self.lib.game(&g.root).and_then(|o| o.details.as_ref())
                                && old.exe_exists.len() == g.launchers.len()
                            {
                                g.details = Some(old.clone());
                            }
                        }
                        lib.leftovers = std::mem::take(&mut self.lib.leftovers);
                        self.lib = lib;
                        if let Some(want) = self.preselect.take() {
                            self.selected =
                                self.lib.games.iter().find(|g| g.name.to_lowercase().contains(&want)).map(|g| g.root.clone());
                        }
                        if self.selected_game().is_none() {
                            self.selected = self.lib.games.first().map(|g| g.root.clone());
                        }
                        self.refresh_backups();
                        let mut tasks = vec![self.check_in_background(), self.check_selected()];
                        match self.open_after_scan.take() {
                            Some(m @ Message::OpenLeftovers) => self.open_after_details = Some(m),
                            Some(m) => tasks.push(self.update(m)),
                            None => {}
                        }
                        return Task::batch(tasks);
                    }
                    Err(e) => self.fail(format!("scan failed: {e}")),
                }
            }
            Message::Detail(gen_, d) => {
                if gen_ != self.scan_gen.load(Ordering::SeqCst) {
                    return Task::none();
                }
                match d {
                    Detail::Game(root, details) => {
                        self.lib.set_details(&root, details);
                        if self.selected.as_ref() == Some(&root) {
                            self.refresh_backups();
                        }
                    }
                    Detail::Found(games) => {
                        for g in games {
                            if self.lib.game(&g.root).is_none() {
                                self.lib.games.push(g);
                            }
                        }
                        self.lib.games.sort_by_key(|g| g.name.to_lowercase());
                    }
                    Detail::Leftovers(l) => {
                        self.lib.leftovers = l;
                        self.details_done = true;
                        if let Some(m) = self.open_after_details.take() {
                            return self.update(m);
                        }
                    }
                }
            }
            Message::Checked(root, r) => {
                self.checking.remove(&root);
                match r {
                    Ok(d) => self.lib.set_details(&root, d),
                    Err(e) => self.fail(format!("checking {} failed: {e}", root.display())),
                }
            }
            Message::Filter(f) => self.filter = f,
            Message::Select(root) => {
                self.selected = Some(root);
                self.refresh_backups();
                return self.check_selected();
            }

            Message::Play { exe, debug } => {
                if let Err(e) = launch::sandboxed(&self.env, &exe, debug) {
                    self.fail(format!("{e:#}"));
                } else {
                    self.last = Some((true, vec![format!("started {}{}", exe.display(), if debug { " (debug log on)" } else { "" })]));
                }
            }
            Message::PlaySteam(appid) => {
                if let Err(e) = launch::via_steam(appid) {
                    self.fail(format!("{e:#}"));
                }
            }
            Message::Open(p) => {
                if let Err(e) = util::open_path(&p) {
                    self.fail(format!("{e:#}"));
                }
            }
            Message::Artwork { appid } => {
                let Some(root) = self.selected.clone() else { return Task::none() };
                return self.open_artwork(&root, Some(appid), None);
            }
            Message::OpenArtwork { root, exe } => {
                let Some(root) = root.or_else(|| self.selected.clone()) else { return Task::none() };
                self.selected = Some(root.clone());
                self.refresh_backups();
                return self.open_artwork(&root, None, exe.as_deref());
            }
            Message::Arfi(id, m) => {
                let Some(a) = self.artwork.as_mut().filter(|a| a.id == id) else { return Task::none() };
                let (task, event) = a.state.update(m);
                let task = task.map(move |m| Message::Arfi(id, m));
                match event {
                    None => return task,
                    // dropping the state stops its workers
                    Some(arfi::Event::Close) => self.artwork = None,
                    Some(arfi::Event::Apply(plan)) => {
                        if self.busy.is_some() {
                            return Task::batch([task, a.state.applied(Err("another task is running; try again when it's done".into())).map(move |m| Message::Arfi(id, m))]);
                        }
                        let op = Op::ArtApply { plan, game: a.game.clone() };
                        return Task::batch([task, self.update(Message::Run(op))]);
                    }
                }
            }
            Message::ShowLog => {
                if let Some(g) = self.selected_game() {
                    let p = g.last_launch_log(&self.env);
                    let body = std::fs::read_to_string(&p).unwrap_or_else(|e| format!("{}: {e}", p.display()));
                    self.modal = Some(Modal::Text { title: format!("Last launch: {}", g.name), body });
                }
            }

            Message::OpenAdd(root) => {
                // the settings' default, except for a game that already has one of
                // the two: then the form ticks what it's missing ("Add to Steam" etc.)
                let d = self.env.add_launchers;
                let (menu, steam) = match root.as_deref().and_then(|r| self.lib.game(r)).filter(|g| g.is_set_up()) {
                    Some(g) if g.has_menu() != g.has_steam() => (!g.has_menu(), !g.has_steam()),
                    _ => (d.menu(), d.steam()),
                };
                let form = AddForm { menu, steam, artwork: true, ..Default::default() };
                self.modal = Some(Modal::Add(form));
                if let Some(root) = root {
                    // walks the game folder, which may be on a slow drive
                    let r = root.clone();
                    return Task::perform(blocking(move || library::exe_candidates(&r)), move |c| Message::AddCandidates(root.clone(), c));
                }
            }
            Message::AddCandidates(_root, Ok(found)) => {
                let Some(Modal::Add(f)) = &mut self.modal else { return Task::none() };
                f.candidates = found.into_iter().map(Choice).collect();
                if f.exe.is_empty()
                    && let Some(first) = f.candidates.first().cloned()
                {
                    return self.update(Message::AddCandidate(first));
                }
            }
            Message::AddCandidates(_, Err(e)) => self.with_form(|f| f.error = Some(e)),
            Message::AddBrowse => {
                let dir = self.env.libraries.first().cloned();
                return Task::perform(pick_file("Pick the game's executable", dir, false), Message::AddPicked);
            }
            Message::AddPicked(Some(p)) => return self.update(Message::AddExe(p.to_string_lossy().into_owned())),
            Message::AddPicked(None) => {}
            Message::AddCandidate(c) => return self.update(Message::AddExe(c.0.to_string_lossy().into_owned())),
            Message::AddExe(exe) => {
                if let Some(Modal::Add(f)) = &mut self.modal {
                    f.exe = exe;
                    f.error = None;
                    // one stat or two; skipped on a network drive, where it could block the window
                    let p = Path::new(&f.exe);
                    f.native = if gamma::util::on_network(p) { None } else { ops::native_alternative(p) };
                    let o = AddOptions::for_exe(&self.env, Path::new(&f.exe));
                    if !f.name_edited {
                        f.name = o.name;
                    }
                    if !f.slug_edited {
                        f.slug = naming::slugify(&f.name);
                    }
                    if f.is_exe() && f.proton.is_none() {
                        f.proton = Some(self.lib.default_tool.clone()).filter(|t| !t.is_empty());
                    }
                }
            }
            Message::AddName(n) => {
                if let Some(Modal::Add(f)) = &mut self.modal {
                    f.name = n;
                    f.name_edited = true;
                    if !f.slug_edited {
                        f.slug = naming::slugify(&f.name);
                    }
                }
            }
            Message::AddSlug(s) => {
                if let Some(Modal::Add(f)) = &mut self.modal {
                    f.slug = s;
                    f.slug_edited = true;
                }
            }
            Message::AddMenu(b) => self.with_form(|f| f.menu = b),
            Message::AddSteam(b) => self.with_form(|f| f.steam = b),
            Message::AddArtwork(b) => self.with_form(|f| f.artwork = b),
            Message::AddForce(b) => self.with_form(|f| f.force = b),
            Message::AddProton(t) => self.with_form(|f| f.proton = Some(t)),
            Message::AddSubmit => {
                let Some(Modal::Add(f)) = &mut self.modal else { return Task::none() };
                // on a network drive, leave the checks to the Add job (it runs them again anyway)
                let exe = Path::new(f.exe.trim());
                let checked =
                    if gamma::util::on_network(exe) { Ok(gamma::util::resolve(exe)) } else { ops::validate_exe(&self.env, exe) };
                match checked {
                    Err(e) => f.error = Some(format!("{e:#}")),
                    Ok(exe) => {
                        let options = AddOptions {
                            exe,
                            name: f.name.trim().to_string(),
                            slug: f.slug.trim().to_string(),
                            menu: f.menu,
                            steam: f.steam,
                            proton: f.proton.clone().filter(|_| f.is_exe()),
                            force: f.force,
                            steam_user: None,
                        };
                        let op = Op::Add { options, artwork: f.artwork && f.steam };
                        return self.update(Message::Run(op));
                    }
                }
            }

            Message::OpenRemove => {
                // sizes every folder it lists (the game folder too), so off the UI thread
                let Some(g) = self.selected_game() else { return Task::none() };
                let (env, root, name) = (self.env.clone(), g.root.clone(), g.name.clone());
                self.last = Some((true, vec![format!("listing what belongs to {name}...")]));
                return Task::perform(
                    blocking(move || (name, ops::remove_plan(&env, &root, false, true).map_err(|e| format!("{e:#}")))),
                    Message::RemovePlanned,
                );
            }
            Message::RemovePlanned(r) => match r {
                Ok((name, Ok(plan))) => {
                    self.last = None;
                    self.modal = Some(Modal::Plan { title: format!("Remove {name}"), plan, action: format!("Removing {name}"), sides: true })
                }
                Ok((_, Err(e))) | Err(e) => self.fail(e),
            },
            Message::OpenLeftovers => {
                self.modal = Some(Modal::Plan {
                    title: "Leftovers: data no game uses any more".into(),
                    plan: ops::leftovers_plan(&self.lib),
                    action: "Cleaning up leftovers".into(),
                    sides: false,
                });
            }
            Message::PlanToggle(i, on) => {
                if let Some(Modal::Plan { plan, .. }) = &mut self.modal
                    && let Some(item) = plan.items.get_mut(i) {
                        item.selected = on;
                    }
            }
            Message::PlanSide(side) => {
                if let Some(Modal::Plan { plan, .. }) = &mut self.modal {
                    plan.select_side(side);
                }
            }
            Message::PlanApply => {
                if let Some(Modal::Plan { plan, action, .. }) = self.modal.clone() {
                    return self.update(Message::Run(Op::ApplyPlan { plan, what: action }));
                }
            }

            Message::OpenRename => {
                if let Some(g) = self.selected_game() {
                    self.modal = Some(Modal::Rename { name: g.name.clone(), game: Box::new(g.clone()) });
                }
            }
            Message::RenameInput(n) => {
                if let Some(Modal::Rename { name, .. }) = &mut self.modal {
                    *name = n;
                }
            }
            Message::RenameSubmit => {
                if let Some(Modal::Rename { game, name }) = self.modal.clone() {
                    return self.update(Message::Run(Op::Rename { game, name }));
                }
            }
            Message::SetProton { appid, tool } => return self.update(Message::Run(Op::SetProton { appid, tool })),
            Message::PickIcon => {
                let dir = self.selected_game().map(|g| g.root.clone());
                return Task::perform(pick_file("Pick an icon image", dir, true), Message::IconPicked);
            }
            Message::IconPicked(Some(src)) => {
                if let Some(g) = self.selected_game() {
                    return self.update(Message::Run(Op::SetIcon { game: Box::new(g.clone()), src: Some(src) }));
                }
            }
            Message::IconPicked(None) => {}
            Message::ReextractIcon => {
                if let Some(g) = self.selected_game() {
                    return self.update(Message::Run(Op::SetIcon { game: Box::new(g.clone()), src: None }));
                }
            }
            Message::SandboxAll => {
                if let Some(g) = self.selected_game() {
                    return self.update(Message::Run(Op::SandboxAll { game: Box::new(g.clone()) }));
                }
            }
            Message::Backup => {
                if let Some(g) = self.selected_game() {
                    return self.update(Message::Run(Op::Backup { game: Box::new(g.clone()) }));
                }
            }
            Message::BackupChoice(b) => self.backup_choice = Some(b),
            Message::Restore => {
                if let (Some(g), Some(b)) = (self.selected_game(), self.backup_choice.clone()) {
                    self.modal = Some(Modal::Confirm {
                        text: format!(
                            "Restore {} from {}?\n\nFiles in the backup overwrite the current ones; files that \
                             aren't in the backup stay. Make a fresh backup first if you're unsure.",
                            g.name,
                            b.label()
                        ),
                        op: Op::Restore { game: Box::new(g.clone()), backup: b.path },
                    });
                }
            }
            Message::Wipe => {
                if let Some(g) = self.selected_game() {
                    self.modal = Some(Modal::Confirm {
                        text: format!(
                            "Delete everything in {}?\n\nThe game starts fresh next time. This can't be undone \
                             (unless you have a backup).",
                            g.save_dir(&self.env).display()
                        ),
                        op: Op::Wipe { game: Box::new(g.clone()) },
                    });
                }
            }

            Message::OpenSettings => {
                let libraries = self.env.libraries.iter().map(|l| l.display().to_string()).collect();
                let steamgriddb_key = self.env.steamgriddb_key.clone().unwrap_or_default();
                let tag = self.env.tag.clone();
                let add_launchers = self.env.add_launchers;
                self.modal = Some(Modal::Settings(SettingsForm { libraries, tag, steamgriddb_key, add_launchers, ..Default::default() }));
            }
            Message::SettingsKey(k) => self.with_settings(|f| f.steamgriddb_key = k),
            Message::SettingsTag(t) => self.with_settings(|f| f.tag = t),
            Message::SettingsAddLaunchers(a) => self.with_settings(|f| f.add_launchers = a),
            Message::SettingsEdit(i, v) => self.with_settings(|f| {
                if let Some(l) = f.libraries.get_mut(i) {
                    *l = v;
                }
            }),
            Message::SettingsRemove(i) => self.with_settings(|f| {
                if i < f.libraries.len() {
                    f.libraries.remove(i);
                }
            }),
            Message::SettingsBrowse => {
                let dir = self.env.libraries.first().and_then(|l| l.parent()).map(Path::to_path_buf);
                return Task::perform(pick_folder("Pick a folder with games in it", dir), Message::SettingsPicked);
            }
            Message::SettingsPicked(Some(p)) => self.with_settings(|f| f.libraries.push(p.display().to_string())),
            Message::SettingsPicked(None) => {}
            Message::SettingsSave => {
                let Some(Modal::Settings(f)) = &mut self.modal else { return Task::none() };
                let s = f.settings();
                match s.save(&self.env.settings_file) {
                    Err(e) => f.error = Some(format!("{e:#}")),
                    Ok(()) => {
                        self.env.set_settings(&s);
                        self.modal = None;
                        let list: Vec<String> = s.libraries.iter().map(|l| l.display().to_string()).collect();
                        let list = if list.is_empty() { "none".to_string() } else { list.join(", ") };
                        self.last = Some((true, vec![format!("settings saved to {}: libraries {list}", self.env.settings_file.display())]));
                        return self.scan();
                    }
                }
            }

            Message::Run(op) => {
                if self.busy.is_some() {
                    self.fail("wait for the current task to finish");
                    return Task::none();
                }
                self.steam_running = steam::is_running();
                if op.needs_steam_closed() && self.steam_running {
                    self.modal = Some(Modal::SteamClose(op));
                    return Task::none();
                }
                return self.start(op, false);
            }
            Message::ToggleSteam => {
                let op = if steam::is_running() { Op::CloseSteam } else { Op::StartSteam };
                return self.update(Message::Run(op));
            }
            Message::SteamConfirmed => {
                if let Some(Modal::SteamClose(op)) = self.modal.take() {
                    return self.start(op, true);
                }
            }
            Message::Progress(Progress::Tick) => {
                if let Some(b) = &mut self.busy {
                    b.tick = b.tick.wrapping_add(1);
                }
            }
            Message::Progress(Progress::Step(s)) => {
                if let Some(b) = &mut self.busy {
                    b.step = s;
                }
            }
            Message::Progress(Progress::Done(r)) => {
                let mut then = Task::none();
                match self.busy.as_ref().map(|b| b.after.clone()) {
                    Some(After::ArtApplied) => {
                        // the picker stays open under the overlay and shows the outcome
                        if let Some(a) = &mut self.artwork {
                            let id = a.id;
                            then = a.state.applied(r.clone()).map(move |m| Message::Arfi(id, m));
                        }
                    }
                    Some(After::OpenArtwork { root, exe }) if r.is_ok() => {
                        self.open_after_scan = Some(Message::OpenArtwork { root: Some(root), exe: Some(exe) });
                    }
                    _ => {}
                }
                self.last = Some(match r {
                    Ok(log) => (true, log),
                    Err(e) => (false, e.lines().map(String::from).collect()),
                });
                if let Some(b) = &mut self.busy {
                    b.finishing = true;
                    b.step = "Refreshing the library".into();
                }
                if self.scanning {
                    self.rescan_pending = true;
                    return then;
                }
                return Task::batch([then, self.scan()]);
            }
            Message::ShowDetails => {
                if let Some((ok, log)) = &self.last {
                    self.modal = Some(Modal::Text {
                        title: if *ok { "Last task".into() } else { "Last task failed".into() },
                        body: log.join("\n"),
                    });
                }
            }
            Message::CloseModal => self.modal = None,
        }
        Task::none()
    }

    /// Open the picker for the game at `root` and one of its Steam shortcuts:
    /// the one with `appid`, else the one running `exe`, else the first.
    fn open_artwork(&mut self, root: &Path, appid: Option<u32>, exe: Option<&Path>) -> Task<Message> {
        let Some(g) = self.lib.game(root) else {
            self.fail(format!("no game at {}", root.display()));
            return Task::none();
        };
        let exe = exe.map(util::resolve);
        let shortcuts: Vec<(u32, &Path, &Path)> = g
            .launchers
            .iter()
            .filter_map(|l| match &l.kind {
                LauncherKind::Steam { appid: a, user, .. } if appid.is_none_or(|w| w == *a) => Some((*a, user.as_path(), l.exe.as_path())),
                _ => None,
            })
            .collect();
        let pick = shortcuts.iter().find(|(_, _, e)| exe.as_ref().is_some_and(|x| util::resolve(e) == *x)).or(shortcuts.first());
        let Some(&(appid, user, _)) = pick else {
            let msg = format!("{} has no Steam shortcut{}, so there's nowhere to put artwork", g.name, appid.map(|a| format!(" {a}")).unwrap_or_default());
            self.fail(msg);
            return Task::none();
        };
        let query = gamma_arfi::Query {
            name: g.name.clone(),
            local_paths: vec![g.root.clone()],
            search: Some(gamma_arfi::Source::SEARCHABLE.to_vec()),
            appid: Some(appid),
            grid_dir: Some(steam::grid_dir(user)),
            sgdb_key: self.env.steamgriddb_key.clone(),
            ..Default::default()
        };
        let game = g.name.clone();
        let (state, task) = arfi::State::new(query);
        self.artwork_seq += 1;
        let id = self.artwork_seq;
        self.artwork = Some(Artwork { id, game, state });
        task.map(move |m| Message::Arfi(id, m))
    }

    /// Edit the Settings form, then recheck it: which games' folders the new
    /// list would change, and whether it can be saved at all.
    fn with_settings(&mut self, edit: impl FnOnce(&mut SettingsForm)) {
        let Some(Modal::Settings(f)) = &mut self.modal else { return };
        edit(f);
        let s = f.settings();
        f.error = s.validate().err().map(|e| format!("{e:#}"));
        f.changes = library::root_changes(&self.lib, &s.library_roots())
            .into_iter()
            .map(|(name, old, new)| format!("{name}: {} -> {}", old.display(), new.display()))
            .collect();
    }

    fn with_form(&mut self, f: impl FnOnce(&mut AddForm)) {
        if let Some(Modal::Add(form)) = &mut self.modal {
            f(form);
        }
    }
}
