//! Layout. Pure functions of [`App`]: nothing here changes state.
//!
//! Screen: a header bar, the game list on the left, the selected game's
//! details on the right, a status line at the bottom. Dialogs are drawn as
//! a [`Modal`] stacked over everything with a dimmed backdrop. The artwork
//! picker (ArFi's component, about 1100 x 700) replaces the whole screen
//! while it's open; a running task's overlay still goes on top of it.

use iced::widget::{
    button, center, checkbox, column, container, image, mouse_area, opaque, pick_list, row, rule, scrollable, space,
    stack, svg, text, text_input,
};
use iced::{Center, Color, Element, Fill, FillPortion, Font, Length};

use super::{AddForm, App, Busy, Message, Modal, SettingsForm};
use gamma::library::{Game, LauncherKind};
use gamma::ops::{Plan, Side};
use gamma::settings::AddLaunchers;
use gamma::steam::Sandbox;
use gamma::util::human_size;

type El<'a> = Element<'a, Message>;

const SMALL: u32 = 13;
const GAP: u32 = 8;

impl App {
    pub fn view(&self) -> El<'_> {
        let base: El<'_> = match &self.artwork {
            Some(a) => {
                let id = a.id;
                a.state.view().map(move |m| Message::Arfi(id, m))
            }
            None => column![self.header(), row![self.game_list(), rule::vertical(1), self.details()].height(Fill), self.status_bar()].into(),
        };
        // a running task wins over any dialog, and can't be clicked away
        if let Some(b) = &self.busy {
            return stack![base, opaque(container(center(busy_card(b))).style(dim))].into();
        }
        match &self.modal {
            None => base,
            Some(m) => {
                let backdrop = container(center(opaque(self.modal_view(m)))).style(dim);
                stack![base, opaque(mouse_area(backdrop).on_press(Message::CloseModal))].into()
            }
        }
    }

    fn header(&self) -> El<'_> {
        // closing Steam once up front saves a close/restart for every Steam edit
        let steam = row![
            text(if self.steam_running { "Steam: running" } else { "Steam: closed" }).size(SMALL).style(text::secondary),
            button(if self.steam_running { "Close Steam" } else { "Start Steam" })
                .style(button::secondary)
                .on_press(Message::ToggleSteam),
        ]
        .spacing(8)
        .align_y(Center);
        let leftovers = self.lib.leftovers.len();
        // the count needs every local game checked first
        let label = if self.details_done { format!("Leftovers ({leftovers})") } else { "Leftovers (...)".into() };
        let leftovers_btn = button(text(label))
            .style(button::secondary)
            .on_press_maybe((self.details_done && leftovers > 0).then_some(Message::OpenLeftovers));
        row![
            text("GamMa").size(22),
            text_input("Search games", &self.filter).on_input(Message::Filter).width(260),
            space::horizontal(),
            steam,
            leftovers_btn,
            button("Settings").style(button::secondary).on_press(Message::OpenSettings),
            button(if self.scanning { "Scanning" } else { "Rescan" }).style(button::secondary).on_press(Message::Rescan),
            button("Add game").style(button::primary).on_press(Message::OpenAdd(None)),
        ]
        .spacing(12)
        .padding(12)
        .align_y(Center)
        .into()
    }

    fn game_list(&self) -> El<'_> {
        let needle = self.filter.to_lowercase();
        let items = self.lib.games.iter().filter(|g| needle.is_empty() || g.name.to_lowercase().contains(&needle)).map(|g| {
            let selected = self.selected.as_ref() == Some(&g.root);
            let mut badges = Vec::new();
            if g.has_menu() {
                badges.push("Menu");
            }
            if g.has_steam() {
                badges.push("Steam");
            }
            if !g.is_set_up() {
                badges.push("not set up");
            }
            if g.network {
                badges.push("network drive");
            }
            let warn = !g.problems().is_empty();
            let sub = text(badges.join(" · ")).size(SMALL);
            let sub = if warn && !selected { sub.style(text::warning) } else { sub };
            button(row![game_icon(g, 32), column![text(&g.name), sub].spacing(2)].spacing(10).align_y(Center))
                .width(Fill)
                .style(if selected { button::primary } else { button::text })
                .on_press(Message::Select(g.root.clone()))
                .into()
        });
        let list: Vec<El<'_>> = items.collect();
        let body: El<'_> = if list.is_empty() {
            container(text(if self.scanning { "Scanning..." } else { "No games found" }).style(text::secondary)).padding(12).into()
        } else {
            scrollable(column(list).spacing(2).padding(8)).height(Fill).into()
        };
        container(body).width(340).height(Fill).into()
    }

    fn details(&self) -> El<'_> {
        let Some(g) = self.selected_game() else {
            return center(text("Select a game, or add one").style(text::secondary)).into();
        };
        let mut col = column![self.game_header(g)].spacing(18).padding(20);
        col = col.push(self.play_section(g));
        col = col.push(self.launchers_section(g));
        if !g.steam.is_empty() {
            col = col.push(self.steam_section(g));
        }
        col = col.push(self.data_section(g));
        col = col.push(self.manage_section(g));
        scrollable(col).width(Fill).height(Fill).into()
    }

    fn game_header(&self, g: &Game) -> El<'_> {
        let mut info = column![text(g.name.clone()).size(26), text(g.root.display().to_string()).size(SMALL).style(text::secondary)].spacing(4);
        for p in g.problems() {
            info = info.push(text(format!("! {p}")).size(SMALL).style(text::warning));
        }
        if g.details.is_none() {
            let note = if !g.network {
                "Checking files..."
            } else if self.checking.contains(&g.root) {
                "On a network drive: checking its files (slow while the drive is busy)..."
            } else {
                "On a network drive: files not checked."
            };
            info = info.push(text(note).size(SMALL).style(text::secondary));
        }
        row![game_icon(g, 64), info].spacing(16).align_y(Center).into()
    }

    fn play_section(&self, g: &Game) -> El<'_> {
        let mut r = row![].spacing(GAP);
        match g.primary_exe() {
            Some(exe) => {
                r = r.push(button("Play").style(button::success).on_press(Message::Play { exe: exe.to_path_buf(), debug: false }));
                r = r.push(button("Play with debug log").style(button::secondary).on_press(Message::Play { exe: exe.to_path_buf(), debug: true }));
            }
            None if !g.is_set_up() => {
                r = r.push(button("Set up").style(button::primary).on_press(Message::OpenAdd(Some(g.root.clone()))));
            }
            None => {}
        }
        for s in &g.steam {
            let label = if g.steam.len() > 1 { format!("Play via Steam ({})", s.appid) } else { "Play via Steam".into() };
            r = r.push(button(text(label)).style(button::secondary).on_press(Message::PlaySteam(s.appid)));
        }
        r.wrap().into()
    }

    fn launchers_section(&self, g: &Game) -> El<'_> {
        let mut col = column![].spacing(6);
        if g.launchers.is_empty() {
            col = col.push(text("No menu entry or Steam shortcut yet.").style(text::secondary));
        }
        for l in &g.launchers {
            let where_ = match &l.kind {
                LauncherKind::Menu { file } => file.file_name().unwrap_or_default().to_string_lossy().into_owned(),
                LauncherKind::Steam { appid, .. } => format!("appid {appid}"),
            };
            let status = text(l.sandbox.label()).size(SMALL);
            let status = match l.sandbox {
                Sandbox::Full => status.style(text::success),
                Sandbox::NetworkOnly => status.style(text::warning),
                Sandbox::None => status.style(text::danger),
            };
            col = col.push(
                row![
                    text(l.kind_label()).width(56),
                    column![
                        text(l.exe.display().to_string()).size(SMALL),
                        row![text(where_).size(SMALL).style(text::secondary), status].spacing(10)
                    ]
                    .spacing(2)
                ]
                .spacing(GAP),
            );
        }
        let mut actions = row![].spacing(GAP);
        if g.sandbox() != Sandbox::Full || !g.missing_proton().is_empty() {
            actions = actions.push(button("Sandbox everything").style(button::primary).on_press(Message::SandboxAll));
        }
        if g.is_set_up() && g.root_exists() == Some(true) && (!g.has_menu() || !g.has_steam()) {
            let label = if g.has_menu() { "Add to Steam" } else if g.has_steam() { "Add to app menu" } else { "Set up" };
            actions = actions.push(button(label).style(button::secondary).on_press(Message::OpenAdd(Some(g.root.clone()))));
        }
        section("Launchers", col.push(actions.wrap()).into())
    }

    fn steam_section(&self, g: &Game) -> El<'_> {
        let mut col = column![].spacing(10);
        for s in &g.steam {
            let is_exe = g.launchers.iter().any(|l| l.appid() == Some(s.appid) && l.is_exe());
            let mut r = row![text(format!("{}", s.appid)).width(110)].spacing(GAP).align_y(Center);
            if is_exe {
                let appid = s.appid;
                let mut tools = self.lib.tools.clone();
                if let Some(t) = &s.tool
                    && !tools.contains(t) {
                        tools.insert(0, t.clone());
                    }
                r = r.push(text("Proton").size(SMALL));
                r = r.push(pick_list(tools, s.tool.clone(), move |tool| Message::SetProton { appid, tool }).placeholder("none").width(220));
            } else {
                r = r.push(text("native (no Proton)").size(SMALL).style(text::secondary));
            }
            let art = if s.art.is_empty() { "no artwork".to_string() } else { format!("{} artwork file(s)", s.art.len()) };
            r = r.push(text(art).size(SMALL).style(text::secondary));
            r = r.push(button("Find artwork").style(button::secondary).on_press(Message::Artwork { appid: s.appid }));
            col = col.push(r);
        }
        section("Steam", col.into())
    }

    fn data_section(&self, g: &Game) -> El<'_> {
        let mut col = column![].spacing(6);
        if g.details.is_none() {
            col = col.push(text("Checking...").size(SMALL).style(text::secondary));
        } else if g.data().is_empty() {
            col = col.push(text("No saves or prefixes yet (they appear after the first launch).").size(SMALL).style(text::secondary));
        }
        for d in g.data() {
            col = col.push(
                row![
                    text(d.label).width(110),
                    text(d.path.display().to_string()).size(SMALL).width(Fill),
                    text(human_size(d.size)).size(SMALL).style(text::secondary),
                    button("Open").style(button::text).on_press(Message::Open(d.path.clone())),
                ]
                .spacing(GAP)
                .align_y(Center),
            );
        }
        let has_saves = !g.data().is_empty();
        let has_log = g.details.as_ref().is_some_and(|d| d.has_log);
        let has_save_dir = g.details.as_ref().is_some_and(|d| d.has_save_dir);
        let backups = pick_list(&self.backups[..], self.backup_choice.as_ref(), Message::BackupChoice).placeholder("no backups").width(260);
        col = col.push(
            row![
                button("Back up saves").style(button::secondary).on_press_maybe(has_saves.then_some(Message::Backup)),
                backups,
                button("Restore").style(button::secondary).on_press_maybe(self.backup_choice.as_ref().map(|_| Message::Restore)),
                button("Wipe saves").style(button::danger).on_press_maybe(has_save_dir.then_some(Message::Wipe)),
                button("Last launch log").style(button::secondary).on_press_maybe(has_log.then_some(Message::ShowLog)),
            ]
            .spacing(GAP)
            .align_y(Center)
            .wrap(),
        );
        section("Saves & data", col.into())
    }

    fn manage_section(&self, g: &Game) -> El<'_> {
        let r = row![
            button("Rename").style(button::secondary).on_press_maybe(g.is_set_up().then_some(Message::OpenRename)),
            button("Change icon").style(button::secondary).on_press_maybe(g.is_set_up().then_some(Message::PickIcon)),
            button("Re-extract icon").style(button::secondary).on_press_maybe((g.is_set_up() && g.primary_exe().is_some()).then_some(Message::ReextractIcon)),
            button("Open game folder").style(button::secondary).on_press_maybe((g.root_exists() == Some(true)).then(|| Message::Open(g.root.clone()))),
            space::horizontal(),
            button("Remove").style(button::danger).on_press(Message::OpenRemove),
        ]
        .spacing(GAP);
        section("Manage", r.into())
    }

    fn status_bar(&self) -> El<'_> {
        let content: El<'_> = if let Some(b) = &self.busy {
            text(format!("{}...", b.label)).size(SMALL).into()
        } else if let Some((ok, log)) = &self.last {
            let first = log.last().cloned().unwrap_or_default();
            let t = text(if *ok { format!("Done: {first}") } else { format!("Error: {}", log.first().cloned().unwrap_or_default()) }).size(SMALL);
            let t = if *ok { t } else { t.style(text::danger) };
            row![t, space::horizontal(), button(text("Details").size(SMALL)).style(button::text).on_press(Message::ShowDetails)].align_y(Center).into()
        } else if !self.lib.errors.is_empty() {
            text(self.lib.errors.join("; ")).size(SMALL).style(text::danger).into()
        } else {
            text(format!("{} games", self.lib.games.len())).size(SMALL).style(text::secondary).into()
        };
        column![rule::horizontal(1), container(content).padding([6, 12]).width(Fill)].into()
    }

    // ------------------------------------------------------------ modals --

    fn modal_view<'a>(&'a self, m: &'a Modal) -> El<'a> {
        let body: El<'a> = match m {
            Modal::Add(f) => self.add_form(f),
            Modal::Settings(f) => self.settings_form(f),
            Modal::Plan { title, plan, sides, .. } => plan_view(title, plan, *sides),
            Modal::Rename { name, .. } => column![
                text("Rename").size(20),
                text("Changes the name in the app menu and in Steam. The Steam appid, artwork and Proton setting stay.").size(SMALL).style(text::secondary),
                text_input("Name", name).on_input(Message::RenameInput).on_submit(Message::RenameSubmit),
                buttons(button("Rename").style(button::primary).on_press(Message::RenameSubmit)),
            ]
            .spacing(12)
            .into(),
            Modal::SteamClose(op) => column![
                text("Steam has to close").size(20),
                text(format!(
                    "{}: this changes Steam's files, and Steam overwrites them when it exits.\n\nClose Steam now, do it, and start Steam again?",
                    op.label()
                )),
                buttons(button("Close Steam and continue").style(button::primary).on_press(Message::SteamConfirmed)),
            ]
            .spacing(12)
            .into(),
            Modal::Confirm { text: t, op } => column![
                text("Are you sure?").size(20),
                text(t.clone()),
                buttons(button("Yes").style(button::danger).on_press(Message::Run(op.clone()))),
            ]
            .spacing(12)
            .into(),
            Modal::Text { title, body } => column![
                text(title.clone()).size(20),
                container(scrollable(text(body.clone()).font(Font::MONOSPACE).size(12)).height(Length::Fixed(420.0)))
                    .padding(8)
                    .style(container::bordered_box)
                    .width(Fill),
                row![space::horizontal(), button("Close").style(button::secondary).on_press(Message::CloseModal)],
            ]
            .spacing(12)
            .into(),
        };
        container(body).padding(20).width(760).style(container::rounded_box).into()
    }

    fn settings_form<'a>(&'a self, f: &'a SettingsForm) -> El<'a> {
        let mut list = column![].spacing(6);
        if f.libraries.is_empty() {
            list = list.push(text("No libraries: only games with a menu entry or Steam shortcut show up.").size(SMALL).style(text::secondary));
        }
        for (i, l) in f.libraries.iter().enumerate() {
            list = list.push(
                row![
                    text_input("/path/to/games", l).on_input(move |v| Message::SettingsEdit(i, v)).width(Fill),
                    button("Remove").style(button::secondary).on_press(Message::SettingsRemove(i)),
                ]
                .spacing(GAP)
                .align_y(Center),
            );
        }
        let mut col = column![
            text("Settings").size(20),
            text("Game libraries").size(17),
            text(
                "Folders scanned for games. Every folder directly inside a library is one game, even before it's set up, \
                 and a game anywhere inside uses that top-level folder as its game folder: writable in the sandbox, \
                 and the name of its save folder.",
            )
            .size(SMALL)
            .style(text::secondary),
            list,
            row![button("Add folder").style(button::secondary).on_press(Message::SettingsBrowse)],
        ]
        .spacing(12);
        let tag = column![
            text("Menu entry and icon tag").size(17),
            text(
                "Marks what GamMa makes for library games: menu entries are named <game>.<tag>.desktop and their \
                 icons go in ~/.local/share/icons/<tag>. Lowercase letters, digits and dashes. Changing it only \
                 affects games added from now on; existing entries keep their names and still work.",
            )
            .size(SMALL)
            .style(text::secondary),
            text_input(gamma::settings::DEFAULT_TAG, &f.tag).on_input(Message::SettingsTag).width(Fill),
        ]
        .spacing(8);
        let launchers = column![
            text("New games get").size(17),
            text(
                "What Add starts with ticked; you can still change it per game. For .exe games the app-menu entry \
                 runs the game through Wine and the Steam shortcut through Proton.",
            )
            .size(SMALL)
            .style(text::secondary),
            pick_list(&AddLaunchers::ALL[..], Some(f.add_launchers), Message::SettingsAddLaunchers).width(260),
        ]
        .spacing(8);
        let key = column![
            text("SteamGridDB API key").size(17),
            text(
                "For the artwork picker. Get one at steamgriddb.com, Preferences, API. \
                 Without it SteamGridDB is skipped; the other sources still work.",
            )
            .size(SMALL)
            .style(text::secondary),
            text_input("no key", &f.steamgriddb_key).on_input(Message::SettingsKey).secure(true).width(Fill),
        ]
        .spacing(8);
        if !f.changes.is_empty() {
            let mut changes = column![
                text("These games get a different game folder, so a new, empty save folder (their current saves stay where they are):")
                    .size(SMALL)
                    .style(text::warning)
            ]
            .spacing(2);
            for c in &f.changes {
                changes = changes.push(text(c.clone()).size(12).font(Font::MONOSPACE));
            }
            col = col.push(changes);
        }
        col = col.push(launchers);
        col = col.push(tag);
        col = col.push(key);
        col = col.push(
            text(format!(
                "Saved to {} (readable by you only). sandbox-game.sh reads its library lines at every launch.",
                self.env.settings_file.display()
            ))
                .size(SMALL)
                .style(text::secondary),
        );
        if let Some(e) = &f.error {
            col = col.push(text(e.clone()).style(text::danger));
        }
        col.push(buttons(button("Save").style(button::primary).on_press_maybe(f.error.is_none().then_some(Message::SettingsSave)))).into()
    }

    fn add_form<'a>(&'a self, f: &'a AddForm) -> El<'a> {
        let mut col = column![text("Add a game").size(20)].spacing(12);
        if !f.candidates.is_empty() {
            let current = f.candidates.iter().find(|c| c.0.to_string_lossy() == f.exe);
            col = col.push(labeled("Found in folder", pick_list(&f.candidates[..], current, Message::AddCandidate).width(Fill).into()));
        }
        col = col.push(labeled(
            "Executable",
            row![
                text_input(&format!("{}/Game/Game.exe", self.env.libraries.first().map(|l| l.display().to_string()).unwrap_or_default()), &f.exe)
                    .on_input(Message::AddExe),
                button("Browse").style(button::secondary).on_press(Message::AddBrowse)
            ]
            .spacing(GAP)
            .into(),
        ));
        if let Some(native) = f.native_note() {
            col = col.push(
                row![
                    text(format!("There's a native Linux launcher, {}. It usually runs better than the .exe.", native.display()))
                        .size(SMALL)
                        .style(text::warning)
                        .width(Fill),
                    button(text("Use it").size(SMALL)).style(button::text).on_press(Message::AddExe(native.to_string_lossy().into_owned())),
                ]
                .align_y(Center),
            );
        }
        col = col.push(labeled("Name", text_input("Display name", &f.name).on_input(Message::AddName).into()));
        col = col.push(labeled("File name", text_input("slug", &f.slug).on_input(Message::AddSlug).into()));
        // an .exe runs through Wine from the menu and Proton from Steam; anything else runs natively from both
        let (menu_label, steam_label) =
            if f.is_exe() { ("App menu entry (Wine)", "Steam shortcut (Proton)") } else { ("App menu entry", "Steam shortcut") };
        let mut opts = row![
            checkbox(f.menu).label(menu_label).on_toggle(Message::AddMenu),
            checkbox(f.steam).label(steam_label).on_toggle(Message::AddSteam),
        ]
        .spacing(20);
        if f.steam {
            opts = opts.push(checkbox(f.artwork).label("Find artwork after").on_toggle(Message::AddArtwork));
        }
        opts = opts.push(checkbox(f.force).label("Overwrite existing menu entry/icon").on_toggle(Message::AddForce));
        col = col.push(opts.wrap());
        if f.steam && f.is_exe() {
            col = col.push(labeled(
                "Proton",
                pick_list(&self.lib.tools[..], f.proton.as_ref(), Message::AddProton).placeholder("Steam default").width(260).into(),
            ));
        }
        if let Some(e) = &f.error {
            col = col.push(text(e.clone()).style(text::danger));
        }
        col.push(buttons(button("Add").style(button::primary).on_press_maybe((!f.exe.trim().is_empty()).then_some(Message::AddSubmit))))
            .into()
    }
}

fn plan_view<'a>(title: &'a str, plan: &'a Plan, sides: bool) -> El<'a> {
    let mut list = column![].spacing(4);
    let mut last = "";
    for (i, item) in plan.items.iter().enumerate() {
        if item.category != last {
            list = list.push(text(item.category).size(SMALL).style(text::secondary));
            last = item.category;
        }
        let size = if item.size > 0 { format!("  ({})", human_size(item.size)) } else { String::new() };
        list = list.push(checkbox(item.selected).label(format!("{}{size}", item.label)).text_size(SMALL).on_toggle(move |on| Message::PlanToggle(i, on)));
        if let Some(d) = &item.detail {
            list = list.push(container(text(d.clone()).size(12).style(text::secondary)).padding(iced::Padding::ZERO.left(28)));
        }
    }
    let n = plan.selected().count();
    let total: u64 = plan.selected().map(|i| i.size).sum();
    let note = if plan.is_empty() {
        "Nothing to do.".to_string()
    } else {
        format!("{n} item(s) selected, {} freed. Steam files are backed up before they're edited.", human_size(total))
    };
    let mut col = column![text(title).size(20)].spacing(12);
    if sides && !plan.is_empty() {
        let side = |label, s| button(text(label).size(SMALL)).style(button::secondary).on_press(Message::PlanSide(s));
        col = col.push(
            row![
                text("Select:").size(SMALL).style(text::secondary),
                side("Steam only", Side::Steam),
                side("Wine only", Side::Wine),
                side("All", Side::All),
            ]
            .spacing(GAP)
            .align_y(Center),
        );
    }
    col.push(column![
        container(scrollable(list.padding(4)).height(Length::Fixed(380.0))).style(container::bordered_box).padding(8).width(Fill),
        text(note).size(SMALL).style(text::secondary),
        buttons(button("Delete selected").style(button::danger).on_press_maybe((n > 0).then_some(Message::PlanApply))),
    ]
    .spacing(12))
    .into()
}

fn dim(_: &iced::Theme) -> container::Style {
    container::Style { background: Some(Color { a: 0.55, ..Color::BLACK }.into()), ..Default::default() }
}

/// The overlay shown while an [`Op`](super::Op) runs: what, which step, an
/// indeterminate bar that sweeps back and forth, and the elapsed time.
fn busy_card(b: &Busy) -> El<'_> {
    const TRACK: u16 = 40; // positions the block can be in
    const BLOCK: u16 = 10; // its width, in the same units
    let range = TRACK - BLOCK;
    let t = (b.tick % (2 * range as u32)) as u16;
    let pos = if t < range { t } else { 2 * range - t }; // bounce
    let bar = container(
        row![
            space::horizontal().width(FillPortion(pos + 1)),
            container(space()).width(FillPortion(BLOCK)).height(6).style(|th: &iced::Theme| container::Style {
                background: Some(th.palette().primary.into()),
                border: iced::border::rounded(3),
                ..Default::default()
            }),
            space::horizontal().width(FillPortion(range - pos + 1)),
        ]
        .width(Fill),
    )
    .padding(2)
    .style(container::bordered_box)
    .width(Fill);
    let secs = b.started.elapsed().as_secs();
    let step = if b.step.is_empty() { "Starting".to_string() } else { b.step.clone() };
    container(
        column![
            text(b.label.clone()).size(20),
            row![text(format!("{step}...")).style(text::secondary).width(Fill), text(format!("{secs} s")).size(SMALL).style(text::secondary)]
                .align_y(Center),
            bar,
        ]
        .spacing(14),
    )
    .padding(24)
    .width(480)
    .style(container::rounded_box)
    .into()
}

fn section<'a>(title: &'a str, body: El<'a>) -> El<'a> {
    column![text(title).size(17).font(Font { weight: iced::font::Weight::Bold, ..Font::DEFAULT }), body].spacing(8).into()
}

fn labeled<'a>(label: &'a str, w: El<'a>) -> El<'a> {
    row![text(label).width(120), w].spacing(GAP).align_y(Center).into()
}

/// Cancel + the given primary action, right-aligned.
fn buttons(primary: iced::widget::Button<'_, Message>) -> El<'_> {
    row![space::horizontal(), button("Cancel").style(button::secondary).on_press(Message::CloseModal), primary].spacing(GAP).into()
}

fn game_icon(g: &Game, size: u32) -> El<'static> {
    match g.icon() {
        Some(p) if p.extension().is_some_and(|e| e == "svg") => svg(svg::Handle::from_path(p)).width(size).height(size).into(),
        Some(p) => image(image::Handle::from_path(p)).width(size).height(size).into(),
        None => {
            let letter = g.name.chars().next().unwrap_or('?').to_uppercase().to_string();
            container(text(letter).size(size as f32 * 0.5))
                .center(size)
                .style(container::rounded_box)
                .into()
        }
    }
}
