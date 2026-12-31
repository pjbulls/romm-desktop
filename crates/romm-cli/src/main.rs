use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use romm_core::api::RommClient;
use romm_core::config::{AppDirs, Config};
use romm_core::login::{self, Credentials};
use romm_core::report::TransferReport;
use romm_core::resolve::Resolver;
use romm_core::session::{GameOutcome, SyncCtx};
use romm_core::state::State;
use romm_core::sync::ConflictPolicy;
use romm_core::states::{self, StateOptions, StateStatus};
use romm_core::{library, platforms, profiles, session, unit, xbox};

#[derive(Parser)]
#[command(name = "romm", version, about = "Sync ROMs, BIOS files and saves with RomM and launch them in your emulators")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Clone, Copy, ValueEnum)]
enum OnConflict {
    /// Archive your local save on the server, then take the server's (default)
    KeepBoth,
    /// Take the server's save (local is backed up)
    Server,
    /// Overwrite the server's save with yours
    Device,
    /// Don't resolve; just report
    Ask,
}

impl From<OnConflict> for ConflictPolicy {
    fn from(o: OnConflict) -> Self {
        match o {
            OnConflict::KeepBoth => ConflictPolicy::KeepBoth,
            OnConflict::Server => ConflictPolicy::ServerWins,
            OnConflict::Device => ConflictPolicy::DeviceWins,
            OnConflict::Ask => ConflictPolicy::Ask,
        }
    }
}

#[derive(Subcommand)]
enum XboxCmd {
    /// List the title folders (E:\\UDATA\\<id>) on an xemu hard-disk image
    Titles {
        /// The xemu HDD image (a .qcow2). Close xemu first: the image is read without any lock
        image: PathBuf,
    },
    /// Write one title's save as Argosy's zip (<ID>/...). With --disc, signed as hakuX signs it, which is
    /// how RomM stores it; without, the files are copied as xemu signed them
    Export {
        image: PathBuf,
        /// Eight hex digits, e.g. 4D530004
        title: String,
        /// Where to write the zip (default: <ID>.zip here)
        #[arg(short, long)]
        output: Option<PathBuf>,
        #[command(flatten)]
        signing: XboxSigning,
    },
    /// Say whether an image can be read and written right now (is xemu holding it open?)
    Status { image: PathBuf },
    /// Put a save zip (<ID>/..., as `export` writes) into the image, replacing that game's UDATA folder.
    /// All or nothing: a failure, or a crash, leaves the image exactly as it was. Close xemu first,
    /// and keep a copy of the image if it matters: this changes it
    Import {
        image: PathBuf,
        /// The save zip
        zip: PathBuf,
        /// The title id it is for (default: the zip's root folder)
        #[arg(long)]
        title: Option<String>,
        #[command(flatten)]
        signing: XboxSigning,
    },
}

/// What it takes to re-sign a save for the other side of the xemu boundary.
#[derive(clap::Args)]
struct XboxSigning {
    /// The game's XISO or default.xbe: re-sign between xemu's keys and hakuX's
    #[arg(long)]
    disc: Option<PathBuf>,
    /// xemu's EEPROM (default: eeprom.bin beside the image)
    #[arg(long, requires = "disc")]
    eeprom: Option<PathBuf>,
}

impl XboxSigning {
    /// `None` without --disc.
    fn keys(&self, image: &Path, title: &str) -> Result<Option<xbox::seal::Keys>> {
        let Some(disc) = &self.disc else { return Ok(None) };
        let id = unit::identify(disc, "xbox");
        if !id.save_id.eq_ignore_ascii_case(title) {
            return Err(anyhow!("{} is not the disc of title {title}", disc.display()));
        }
        let eeprom = self.eeprom.clone().unwrap_or_else(|| image.with_file_name("eeprom.bin"));
        let keys = xbox::seal::Keys::new(&id.xbox_signature_key, &eeprom)
            .ok_or_else(|| anyhow!("no signing key could be read from {}", disc.display()))?;
        if keys.xemu.hd.is_none() {
            eprintln!("warning: {} couldn't be read, so console-locked signatures aren't converted", eeprom.display());
        }
        Ok(Some(keys))
    }
}

#[derive(Subcommand)]
enum Cmd {
    /// Inspect saves inside an xemu disk image, or put one back
    Xbox {
        #[command(subcommand)]
        cmd: XboxCmd,
    },
    /// Connect to a RomM server (use the 8-digit pairing code from RomM's web UI, or a token)
    Login {
        #[arg(long)]
        server: String,
        /// Pairing code from Profile → Client API Tokens → Pair
        #[arg(long, conflicts_with = "token")]
        code: Option<String>,
        /// An existing rmm_… Client API Token
        #[arg(long)]
        token: Option<String>,
        /// Accept self-signed HTTPS certificates
        #[arg(long)]
        insecure: bool,
        /// Name shown in RomM's device list
        #[arg(long)]
        device_name: Option<String>,
    },
    /// Forget the saved token (from the OS keychain and any token file) and the server connection
    Logout,
    /// List platforms on the server
    Platforms,
    /// List games
    Games {
        /// Platform slug, e.g. psx, ps2, psp, ngc, wii, snes
        #[arg(long)]
        platform: Option<String>,
        #[arg(long)]
        search: Option<String>,
        #[arg(long, default_value_t = 50)]
        limit: i64,
    },
    /// Download a game
    Install { rom_id: i64 },
    /// Download BIOS/firmware for a platform into the right emulator folder
    Bios { platform: String },
    /// Show detected emulators, their data folders, and which platforms they handle
    Emulators,
    /// Tell romm where an emulator's executable is
    EmulatorSet { id: String, path: PathBuf },
    /// Pull saves, launch the game, push saves afterwards
    Play {
        rom_id: i64,
        #[arg(long, value_enum)]
        on_conflict: Option<OnConflict>,
        /// Skip save states this time
        #[arg(long)]
        no_states: bool,
    },
    /// Sync saves and save states for installed games without launching anything
    Sync {
        rom_id: Option<i64>,
        #[arg(long, value_enum)]
        on_conflict: Option<OnConflict>,
        /// Skip save states this time
        #[arg(long)]
        no_states: bool,
    },
    /// Show a game's save states and how they compare with the server
    States { rom_id: i64 },
}

struct App {
    dirs: AppDirs,
    cfg: Config,
}

impl App {
    fn load() -> Result<App> {
        let dirs = AppDirs::discover()?;
        let cfg = Config::load(&dirs)?;
        Ok(App { dirs, cfg })
    }

    fn client(&self) -> Result<RommClient> {
        self.cfg.client(&self.dirs).map_err(|e| anyhow!("{e}; run `romm login --server <url> --code <code>`"))
    }

    fn state(&self) -> Result<State> {
        Ok(State::load_for(&self.dirs.state_file(), self.cfg.server_url.as_deref())?)
    }

    fn resolver(&self) -> Resolver<'_> {
        Resolver::new(&self.cfg)
    }

    fn state_opts(&self, skip: bool) -> Option<StateOptions> {
        if skip { None } else { self.cfg.state_options() }
    }

    fn policy(&self, flag: Option<OnConflict>) -> ConflictPolicy {
        flag.map(Into::into).unwrap_or(self.cfg.conflict_policy)
    }
}

fn progress_printer(label: String) -> impl FnMut(u64, Option<u64>) {
    let mut last_pct = u64::MAX;
    move |done, total| {
        let pct = total.filter(|t| *t > 0).map(|t| done * 100 / t);
        if pct != Some(last_pct) {
            last_pct = pct.unwrap_or(0);
            match pct {
                Some(p) => eprint!("\r{label}: {p:>3}%"),
                None => eprint!("\r{label}: {} KiB", done / 1024),
            }
            let _ = std::io::stderr().flush();
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Saves,
    States,
}

fn print_report(r: &TransferReport, kind: Kind) {
    let (what, noun) = match kind {
        Kind::Saves => ("", "copy"),
        Kind::States => ("state ", "state"),
    };
    for f in &r.uploaded {
        println!("  ↑ {what}uploaded   {f}");
    }
    for f in &r.downloaded {
        println!("  ↓ {what}downloaded {f}");
    }
    for f in &r.archived {
        println!("  ⎘ archived your local {noun} on the server as {f}");
    }
    for c in &r.conflicts {
        println!("  ! {what}conflict   {} ({})", c.file_name, c.reason.as_deref().unwrap_or("both sides changed"));
    }
    for f in &r.skipped {
        println!("  – {what}skipped (too large) {f}");
    }
    for f in &r.managed {
        println!("  – {what}left alone (held by a RomM sync channel) {f}");
    }
    for f in &r.failed {
        println!("  ✗ {what}failed     {f}");
    }
    if kind == Kind::Saves && r.uploaded.is_empty() && r.downloaded.is_empty() && r.conflicts.is_empty() && r.failed.is_empty() {
        println!("  saves are up to date");
    }
}

fn xbox_cmd(cmd: XboxCmd) -> Result<()> {
    if let XboxCmd::Import { image, zip, title, signing } = &cmd {
        let bytes = std::fs::read(zip).with_context(|| format!("reading {}", zip.display()))?;
        let id = match title {
            Some(t) => t.to_ascii_uppercase(),
            None => xbox::zip_title_id(&bytes).ok_or_else(|| anyhow!("can't tell which game this zip is for, provide --title"))?,
        };
        let bytes = match signing.keys(image, &id)? {
            Some(keys) => xbox::seal::resign_zip(&bytes, &keys.hakux, &keys.xemu)?.zip,
            None => bytes,
        };
        let s = xbox::import_save(image, &id, &bytes).with_context(|| format!("importing into {}", image.display()))?;
        println!("{id}: {} file(s), {} folder(s), {} bytes written", s.files, s.dirs, s.bytes);
        return Ok(());
    }
    if let XboxCmd::Status { image } = &cmd {
        println!("image: {}", image.display());
        match xbox::image_in_use(image) {
            Some(why) => println!("open elsewhere:  YES, {why}"),
            None => println!("open elsewhere:  no"),
        }
        match xbox::check_writable(image) {
            Ok(()) => println!("can be written:  yes"),
            Err(e) => println!("can be written:  NO, {e}"),
        }
        println!("interrupted write pending: {}", if xbox::qcow2::journal_path(image).exists() { "YES, it is undone the next time the image is opened" } else { "no" });
        return Ok(());
    }
    let image = match &cmd {
        XboxCmd::Titles { image } | XboxCmd::Export { image, .. } => image,
        XboxCmd::Import { .. } | XboxCmd::Status { .. } => unreachable!("handled above"),
    };
    if let Some(why) = xbox::image_in_use(image) {
        eprintln!("warning: the image is in use ({why}). Close xemu first");
    }
    let mut hdd = xbox::FileHdd::open(image).with_context(|| format!("reading {}", image.display()))?;
    if hdd.device().is_dirty() {
        eprintln!("warning: QEMU marked this image dirty (not closed cleanly, or xemu is running it)");
    }
    match cmd {
        XboxCmd::Titles { .. } => {
            let titles = hdd.titles()?;
            for t in &titles {
                match hdd.export_save(&t.save_id) {
                    Ok(Some(save)) => {
                        let age = save.modified.map_or("no usable date".to_string(), |m| format!("saved {}", chrono::DateTime::<chrono::Local>::from(m).format("%Y-%m-%d %H:%M")));
                        println!("{}  UDATA\\{}  (zip {} bytes, {age})", t.save_id, t.dir_name, save.zip.len());
                    }
                    Ok(None) => println!("{}  UDATA\\{}  (no save files)", t.save_id, t.dir_name),
                    Err(e) => println!("{}  UDATA\\{}  (unreadable: {e})", t.save_id, t.dir_name),
                }
            }
            println!("{} title folder(s)", titles.len());
        }
        XboxCmd::Export { image, title, output, signing } => {
            let id = title.to_ascii_uppercase();
            let mut zip = hdd.export_zip(&id)?.ok_or_else(|| anyhow!("{id} has no save files on this disk"))?;
            if let Some(keys) = signing.keys(&image, &id)? {
                zip = xbox::seal::resign_zip(&zip, &keys.xemu, &keys.hakux)?.zip;
            }
            let out = output.unwrap_or_else(|| PathBuf::from(format!("{id}.zip")));
            std::fs::write(&out, &zip).with_context(|| format!("writing {}", out.display()))?;
            println!("{}  {} bytes  content_hash {}", out.display(), zip.len(), unit::content_hash(&zip));
        }
        XboxCmd::Import { .. } | XboxCmd::Status { .. } => unreachable!("handled above"),
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    if let Cmd::Xbox { cmd } = cli.cmd {
        return xbox_cmd(cmd);
    }
    let mut app = App::load()?;

    match cli.cmd {
        Cmd::Xbox { .. } => unreachable!("handled before the app config is loaded"),
        Cmd::Login { server, code, token, insecure, device_name } => {
            let credentials = Credentials::from_inputs(code.as_deref(), token.as_deref())?;
            let connected = login::connect(&server, credentials, insecure).await?;
            let client = &connected.client;
            let mut state = match app.state() {
                Ok(state) => Some(state),
                Err(e) => {
                    eprintln!("note: couldn't read the sync records ({e}), so whether they are of this server wasn't checked.");
                    None
                }
            };
            let done = connected.commit(&app.dirs, &mut app.cfg, state.as_mut(), insecure, device_name)?;
            for note in &done.notes {
                eprintln!("note: {note}");
            }
            for w in &done.warnings {
                eprintln!("warning: {w}");
            }
            let id = app.cfg.ensure_device_id(&app.dirs, client).await?;
            println!("Connected to {} (device {id})", client.base_url());
        }

        Cmd::Logout => {
            match login::sign_out(&app.dirs, &mut app.cfg)? {
                None => println!("Signed out: the saved token has been removed."),
                Some(warning) => {
                    println!("Signed out.");
                    eprintln!("warning: {warning}");
                }
            }
        }

        Cmd::Platforms => {
            let c = app.client()?;
            for p in c.platforms().await? {
                println!("{:<24} {:<28} {:>5} games  {:>2} BIOS files", p.slug, p.title(), p.rom_count, p.firmware.len());
            }
        }

        Cmd::Games { platform, search, limit } => {
            let c = app.client()?;
            let state = app.state()?;
            let pid = match &platform {
                Some(slug) => Some(
                    c.platforms()
                        .await?
                        .into_iter()
                        .find(|p| &p.slug == slug)
                        .ok_or_else(|| anyhow!("no platform with slug '{slug}' (see `romm platforms`)"))?
                        .id,
                ),
                None => None,
            };
            let page = c.roms(pid, search.as_deref(), limit, 0).await?;
            for r in &page.items {
                let mark = if state.roms.contains_key(&r.id) { "✓" } else { " " };
                println!("{mark} {:>6}  {:<12} {}", r.id, r.platform_slug, r.title());
            }
            if let Some(t) = page.total {
                println!("({} of {t})", page.items.len());
            }
        }

        Cmd::Install { rom_id } => {
            let c = app.client()?;
            let rom = c.rom(rom_id).await?;
            let mut p = progress_printer(format!("Downloading {}", rom.title()));
            let local = library::install_rom(&c, &rom, &app.cfg.rom_dir(), &mut p).await?;
            eprintln!();
            let mut state = app.state()?;
            println!("Installed to {}", local.path.display());
            state.roms.insert(rom_id, local);
            state.save(&app.dirs.state_file())?;
        }

        Cmd::Bios { platform } => {
            let c = app.client()?;
            let mut p = progress_printer("Downloading BIOS".into());
            let (dir, res) = library::install_platform_bios(&c, &app.resolver(), &platform, &mut p).await?;
            eprintln!();
            for r in res {
                println!("  {:?}: {}", r.status, r.file);
            }
            println!("BIOS folder: {}", dir.display());
        }

        Cmd::Emulators => {
            for p in profiles::builtin() {
                match app.resolver().emu_env(&p.id) {
                    Ok((env, inst)) => {
                        println!("✓ {:<12} {}\n    data: {}", p.name, inst.describe(), env.data_root.display());
                        if let Some(l) = &env.retroarch {
                            if l.sort_saves_by_core == Some(true) || l.sort_saves_by_content {
                                println!("    note: RetroArch sorts saves into subfolders");
                            }
                        }
                    }
                    Err(_) => println!("✗ {:<12} not found, set it with `romm emulator-set {} <path>`", p.name, p.id),
                }
                let claims = platforms::handled_by(&p);
                if !claims.is_empty() {
                    println!("    plays: {}", claims.join(", "));
                }
            }
        }

        Cmd::EmulatorSet { id, path } => {
            app.cfg.set_emulator_path(&id, Some(path))?;
            app.cfg.save(&app.dirs)?;
            println!("Saved, run `romm emulators` to check.");
        }

        Cmd::Play { rom_id, on_conflict, no_states } => {
            let c = app.client()?;
            let device = app.cfg.ensure_device_id(&app.dirs, &c).await?;
            let mut state = app.state()?;
            let rom = state
                .roms
                .get(&rom_id)
                .cloned()
                .ok_or_else(|| anyhow!("game {rom_id} isn't installed, run `romm install {rom_id}`"))?;
            let prepared = app.resolver().prepare(&rom)?;
            let (env, cmd, tuning) = (prepared.env, prepared.command, prepared.tuning);

            println!("Syncing saves, then launching {} in {}…", rom.name, env.profile.name);
            let st_opts = app.state_opts(no_states);
            let backups = app.dirs.backups_dir();
            let cx = SyncCtx { client: &c, device_id: &device, backup_dir: &backups, policy: app.policy(on_conflict), states: st_opts.as_ref() };
            let out = session::play(&cx, &mut state, &app.dirs.state_file(), &rom, &env, cmd, || {
                for note in tuning.apply(&app.dirs.emulator_config_backups()) {
                    println!("({note})");
                }
            })
            .await?;

            if let Some(note) = out.pull_note() {
                println!("{note}");
            } else if let Some(r) = &out.pull {
                print_report(r, Kind::Saves);
            }
            if let Some(r) = &out.state_pull {
                print_report(r, Kind::States);
            }
            println!("Played for {}s", out.elapsed.as_secs());
            if let Some(note) = out.push_note() {
                println!("{note}");
            } else if let Some(r) = &out.push {
                print_report(r, Kind::Saves);
            }
            if let Some(r) = &out.state_push {
                print_report(r, Kind::States);
            }
            if let Some(note) = out.states_note() {
                println!("{note}");
            }
            for note in &out.local_notes {
                println!("{note}");
            }
        }

        Cmd::Sync { rom_id, on_conflict, no_states } => {
            let c = app.client()?;
            let device = app.cfg.ensure_device_id(&app.dirs, &c).await?;
            let mut state = app.state()?;
            let roms: Vec<_> = state.roms.values().filter(|r| rom_id.is_none_or(|id| id == r.rom_id)).cloned().collect();
            if roms.is_empty() {
                bail!("nothing installed to sync");
            }
            let (backups, state_opts) = (app.dirs.backups_dir(), app.state_opts(no_states));
            let resolver = app.resolver();
            let ctx = SyncCtx { client: &c, device_id: &device, backup_dir: &backups, policy: app.policy(on_conflict), states: state_opts.as_ref() };
            let mut any_failed = false;
            if roms.len() > 1 {
                c.prefetch_rom_files(&roms.iter().map(|r| r.rom_id).collect::<Vec<_>>()).await;
            }
            for rom in roms {
                let outcome = session::sync_installed(&ctx, &resolver, &mut state, &rom).await;
                match &outcome {
                    GameOutcome::NothingToSync(why) if rom_id.is_some() => println!("{}: nothing to sync ({why})", rom.name),
                    GameOutcome::NothingToSync(_) => {}
                    GameOutcome::Skipped(why) => println!("{}: skipped ({why})", rom.name),
                    GameOutcome::Synced { saves, states } => {
                        println!("{}", rom.name);
                        match saves {
                            Ok(r) => print_report(r, Kind::Saves),
                            Err(e) => println!("  ✗ {e}"),
                        }
                        print_report(states, Kind::States);
                    }
                }
                any_failed |= outcome.failed();
                state.save(&app.dirs.state_file())?;
            }
            if any_failed {
                std::process::exit(1);
            }
        }

        Cmd::States { rom_id } => {
            let c = app.client()?;
            let state = app.state()?;
            let rom = state.roms.get(&rom_id).cloned().ok_or_else(|| anyhow!("game {rom_id} isn't installed"))?;
            let (env, _) = app.resolver().env_for_platform(&rom.platform_slug)?;
            let (views, unreachable) = states::overview_or_local(Some(&c), &state, &rom, &env).await?;
            if let Some(why) = unreachable {
                println!("(server unreachable: {why}; showing local files only)");
            }
            if views.is_empty() {
                println!("No save states for {} yet.", rom.name);
            }
            for v in views {
                let label = match v.status {
                    StateStatus::InSync => "in sync",
                    StateStatus::LocalNewer => "local is newer",
                    StateStatus::ServerNewer => "server is newer",
                    StateStatus::LocalOnly => "local only",
                    StateStatus::ServerOnly => "server only",
                    StateStatus::Conflict => "CONFLICT",
                    StateStatus::Unverified => "not compared yet",
                    StateStatus::Managed => "local is newer, but a RomM sync channel holds the server's",
                };
                println!("  {:<40} {label}", v.name);
            }
        }
    }
    Ok(())
}
