//! `gamma add|remove|list|leftovers`: the command-line front end.
//! No logic of its own beyond prompting; everything else is in the library.

use anyhow::{Result, bail};
use clap::{Parser, Subcommand};
use std::io::{IsTerminal, Write};
use std::path::PathBuf;

use gamma::env::Env;
use gamma::ops::{self, AddOptions, Plan};
use gamma::{library, steam, util};

#[derive(Parser)]
#[command(name = "gamma", version, about = "GamMa, the game manager. Run without a command for the GUI.")]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Cmd>,
    /// GUI: start with the first game whose name contains this selected
    /// (for screenshots and testing)
    #[arg(long, hide = true)]
    pub select: Option<String>,
    /// GUI: run a fake 12-second task that changes nothing, to see the
    /// progress overlay (for screenshots and testing)
    #[arg(long, hide = true)]
    pub demo_busy: bool,
    /// GUI: open a dialog after the first scan: `settings`, `leftovers`, or
    /// `artwork` (the picker for the selected game) (for screenshots and testing)
    #[arg(long, hide = true)]
    pub open: Option<String>,
}

#[derive(Subcommand)]
pub enum Cmd {
    /// Set up a game to run sandboxed: icon, app-menu entry, Steam shortcut + Proton.
    ///
    /// Running it again on a game that already has a shortcut updates that
    /// shortcut (launch options, Proton, icon) instead of adding a duplicate.
    Add {
        /// Game executable (.exe, .sh or native binary)
        exe: PathBuf,
        /// Display name (default: from the folder name)
        #[arg(long)]
        name: Option<String>,
        /// File name for the menu entry/icon (default: from the name)
        #[arg(long)]
        slug: Option<String>,
        /// Don't create an app-menu entry
        #[arg(long)]
        no_menu: bool,
        /// Don't add a Steam shortcut
        #[arg(long)]
        no_steam: bool,
        /// Steam compatibility tool for .exe games (default: newest custom tool)
        #[arg(long)]
        proton: Option<String>,
        /// Steam userdata id (default: most recently used)
        #[arg(long)]
        steam_user: Option<String>,
        /// Close and restart Steam without asking
        #[arg(long)]
        restart_steam: bool,
        /// Overwrite an existing menu entry / icon
        #[arg(long)]
        force: bool,
    },
    /// Remove a game folder plus every launcher/Steam trace pointing at it.
    ///
    /// Default is a dry run that only lists what would be removed.
    Remove {
        folder: PathBuf,
        /// Actually delete (default: dry run)
        #[arg(long)]
        yes: bool,
        /// Also delete the saves and the Wine / Proton prefixes (which hold saves too)
        #[arg(long)]
        purge_saves: bool,
        /// Remove launchers and Steam traces but leave the game folder
        #[arg(long)]
        keep_folder: bool,
        /// Close and restart Steam if it's running
        #[arg(long)]
        restart_steam: bool,
    },
    /// List the games GamMa sees.
    ///
    /// Games on a network mount (NFS, SMB, sshfs, ...) aren't checked for
    /// missing files unless --network is given, since a busy server can take
    /// many seconds to answer.
    List {
        /// Also check games (and list game libraries) on network mounts
        #[arg(long)]
        network: bool,
    },
    /// List (or with --yes delete) saves, prefixes, icons and Steam data no game uses any more.
    Leftovers {
        #[arg(long)]
        yes: bool,
        /// Close and restart Steam if it's running
        #[arg(long)]
        restart_steam: bool,
    },
}

fn ask(question: &str, default: bool) -> bool {
    if !std::io::stdin().is_terminal() {
        return default;
    }
    print!("{question} [{}] ", if default { "Y/n" } else { "y/N" });
    let _ = std::io::stdout().flush();
    let mut a = String::new();
    if std::io::stdin().read_line(&mut a).is_err() {
        return default;
    }
    let a = a.trim().to_lowercase();
    if a.is_empty() { default } else { a.starts_with('y') }
}

/// Decide up front whether Steam has to be closed, before anything changes.
fn steam_gate(needed: bool, restart_flag: bool) -> Result<bool> {
    if !needed || !steam::is_running() {
        return Ok(false);
    }
    if !std::io::stdin().is_terminal() && !restart_flag {
        bail!("Steam is running. Close it first, or pass --restart-steam.");
    }
    if restart_flag || ask("Steam is running and has to be closed for this. Close it now and start it again afterwards?", true) {
        return Ok(true);
    }
    bail!("Not touching Steam. Run again with Steam closed.")
}

fn with_steam_closed<T>(restart: bool, f: impl FnOnce() -> Result<T>) -> Result<T> {
    if restart && steam::is_running() {
        println!("Closing Steam...");
        steam::shutdown()?;
    }
    let r = f();
    if restart {
        println!("Starting Steam again...");
        steam::start()?;
    }
    r
}

pub fn run(cmd: Cmd) -> Result<()> {
    let env = Env::detect();
    match cmd {
        Cmd::Add { exe, name, slug, no_menu, no_steam, proton, steam_user, restart_steam, force } => {
            let exe = ops::validate_exe(&env, &exe)?;
            if let Some(native) = ops::native_alternative(&exe) {
                println!(
                    "Note: there's a native Linux launcher, {}. It usually runs better than\n      the .exe (no Proton needed): gamma add {:?}\n",
                    native.display(),
                    native
                );
                if !ask("Continue with the .exe anyway?", true) {
                    return Ok(());
                }
            }
            let mut o = AddOptions::for_exe(&env, &exe);
            if let Some(n) = name {
                o.slug = gamma::naming::slugify(&n);
                o.name = n;
            }
            if let Some(s) = slug {
                o.slug = s;
            }
            o.menu = !no_menu;
            o.steam = !no_steam;
            o.proton = proton;
            o.force = force;
            o.steam_user = steam_user;
            let root = gamma::naming::game_root(&exe, &env.library_roots());
            println!("Game:   {}\nExe:    {}\nFolder: {} (writable inside the sandbox)\n", o.name, exe.display(), root.display());

            let restart = steam_gate(o.steam, restart_steam)?;
            let report = with_steam_closed(restart, || ops::add(&env, &o))?;
            for l in &report.log {
                println!("{l}");
            }

            if report.appid.is_some() {
                println!("\nArtwork: use the game's Find artwork button in the GUI, or run `arfi find --shortcut {:?}`.", o.name);
            }
            Ok(())
        }
        Cmd::Remove { folder, yes, purge_saves, keep_folder, restart_steam } => {
            let folder = util::resolve(&folder);
            if !folder.is_dir() && !keep_folder {
                bail!("not a directory: {} (use --keep-folder to clean up traces of a deleted game)", folder.display());
            }
            let plan = ops::remove_plan(&env, &folder, purge_saves, !keep_folder)?;
            println!("{}: {}\n", if yes { "REMOVING" } else { "DRY RUN for" }, folder.display());
            print_plan(&plan);
            if !yes {
                println!("\nDry run only. Run again with --yes to apply.");
                return Ok(());
            }
            let restart = steam_gate(plan.needs_steam_closed(), restart_steam)?;
            let log = with_steam_closed(restart, || plan.apply(&env))?;
            println!();
            for l in log {
                println!("{l}");
            }
            Ok(())
        }
        Cmd::List { network } => {
            let mut lib = library::scan(&env);
            if network {
                let found = library::network_library_games(&env, &lib);
                lib.games.extend(found);
                lib.games.sort_by_key(|g| g.name.to_lowercase());
                for g in lib.games.iter_mut().filter(|g| g.details.is_none()) {
                    g.details = Some(library::check(&env, g));
                }
            }
            for e in &lib.errors {
                eprintln!("warning: {e}");
            }
            for g in &lib.games {
                let mut tags = Vec::new();
                if g.has_menu() {
                    tags.push("menu".to_string());
                }
                for s in &g.steam {
                    tags.push(format!("steam {}{}", s.appid, s.tool.as_ref().map(|t| format!(" ({t})")).unwrap_or_default()));
                }
                if !g.is_set_up() {
                    tags.push("not set up".into());
                }
                if g.network {
                    tags.push(if g.details.is_some() { "network drive" } else { "network drive, not checked" }.into());
                }
                println!("{}  [{}]\n    {}", g.name, tags.join(", "), g.root.display());
                for p in g.problems() {
                    println!("    ! {p}");
                }
            }
            if !lib.leftovers.is_empty() {
                println!("\n{} leftover(s): run `gamma leftovers`", lib.leftovers.len());
            }
            Ok(())
        }
        Cmd::Leftovers { yes, restart_steam } => {
            let lib = library::scan(&env);
            let plan = ops::leftovers_plan(&lib);
            if plan.is_empty() {
                println!("No leftovers.");
                return Ok(());
            }
            print_plan(&plan);
            if !yes {
                println!("\nDry run only. Run again with --yes to delete the [x] items.");
                return Ok(());
            }
            let restart = steam_gate(plan.needs_steam_closed(), restart_steam)?;
            for l in with_steam_closed(restart, || plan.apply(&env))? {
                println!("{l}");
            }
            Ok(())
        }
    }
}

fn print_plan(plan: &Plan) {
    if plan.is_empty() {
        println!("  nothing found");
    }
    let mut last = "";
    for i in &plan.items {
        if i.category != last {
            println!("[{}]", i.category);
            last = i.category;
        }
        let size = if i.size > 0 { format!("  ({})", util::human_size(i.size)) } else { String::new() };
        println!("  [{}] {}{size}", if i.selected { "x" } else { " " }, i.label);
        if let Some(d) = &i.detail {
            println!("        {d}");
        }
    }
}
