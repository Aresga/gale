use std::{
    collections::HashSet,
    fs,
    io::{self, BufWriter, IsTerminal, Write},
    path::PathBuf,
    process,
};

use clap::{Args, CommandFactory, Parser, Subcommand};
use eyre::{Context, OptionExt, Result, eyre};
use serde::Serialize;
use serde_json::json;
use tauri::AppHandle;
use tracing::{error, info};
use uuid::Uuid;

use crate::{
    game, logger,
    profile::{self, ActionResult, import::ImportOptions, install::InstallOptions},
    state::ManagerExt,
    thunderstore::{
        self, Backend, BorrowedMod, FromBackend, ModId, VersionIdent,
        query::{QueryModsArgs, SortBy, SortOrder},
    },
};

pub fn run(args: Vec<String>, app: &AppHandle) {
    info!("running cli with args: {args:?}");

    let no_gui = args.iter().any(|arg| arg == "--no-gui");
    let json_output = args.iter().any(|arg| arg == "--json");
    if no_gui {
        info!("found --no-gui flag, running in headless mode");
    }

    let cli = match Cli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(err) => {
            let err = eyre!(err);
            if no_gui {
                report_error(&err, json_output);
                process::exit(2);
            } else {
                logger::log_webview_err("Failed to run cli", err, app);
                return;
            }
        }
    };

    if cli.shell {
        if !no_gui {
            let err = eyre!("--shell requires --no-gui");
            report_error(&err, json_output);
            process::exit(2);
        }

        if let Err(err) = run_shell(app) {
            report_error(&err, json_output);
            process::exit(1);
        }

        process::exit(0);
    }

    let json_output = cli.json;
    let result = tauri::async_runtime::block_on(cli.run(app));

    if let Err(err) = result {
        if no_gui {
            report_error(&err, json_output);
        } else {
            logger::log_webview_err("Failed to run cli", err, app);
        }

        if no_gui {
            process::exit(1);
        }
    }

    if no_gui {
        process::exit(0);
    }
}

#[derive(Debug, Parser)]
#[command(version)]
struct Cli {
    #[arg(short, long, value_name = "SLUG", global = true)]
    game: Option<String>,

    #[arg(short, long, value_name = "NAME", global = true)]
    profile: Option<String>,

    #[arg(short, long, value_name = "PATH")]
    install: Option<PathBuf>,

    #[arg(short, long)]
    launch: bool,

    #[arg(long)]
    vanilla: bool,

    #[arg(long, global = true)]
    no_gui: bool,

    /// Emit compact JSON instead of pretty JSON.
    #[arg(long, global = true)]
    json: bool,

    /// Keep Gale running and accept commands from stdin.
    #[arg(long, global = true)]
    shell: bool,

    #[command(subcommand)]
    command: Option<Command>,
}

fn run_shell(app: &AppHandle) -> Result<()> {
    let stdin = io::stdin();
    let interactive = stdin.is_terminal();
    let mut line = String::new();

    if interactive {
        println!("Gale shell. Type 'help' for commands or 'exit' to quit.");
    }

    loop {
        if interactive {
            print!("gale> ");
            io::stdout().flush()?;
        }

        line.clear();
        if stdin.read_line(&mut line)? == 0 {
            break;
        }

        let tokens = shell_words::split(line.trim())
            .map_err(|err| eyre!("failed to parse command: {err}"))?;

        if tokens.is_empty() {
            continue;
        }

        match tokens[0].as_str() {
            "exit" | "quit" => break,
            "help" => {
                Cli::command().write_help(&mut io::stdout())?;
                println!();
            }
            "status" => execute_shell_command(["profiles", "list"], app)?,
            "use" => execute_shell_use(&tokens[1..], app)?,
            _ => execute_shell_command(tokens, app)?,
        }
    }

    Ok(())
}

fn execute_shell_use(tokens: &[String], app: &AppHandle) -> Result<()> {
    let (kind, values) = tokens
        .split_first()
        .ok_or_else(|| eyre!("usage: use game <slug> or use profile <name>"))?;
    let value = values
        .first()
        .ok_or_else(|| eyre!("usage: use game <slug> or use profile <name>"))?;

    match kind.as_str() {
        "game" => execute_shell_command(
            ["games", "select"]
                .into_iter()
                .map(String::from)
                .chain(std::iter::once(value.clone()))
                .collect::<Vec<_>>(),
            app,
        ),
        "profile" => execute_shell_command(
            ["profile", "select"]
                .into_iter()
                .map(String::from)
                .chain(std::iter::once(value.clone()))
                .collect::<Vec<_>>(),
            app,
        ),
        _ => Err(eyre!("unknown context '{kind}'")),
    }
}

fn execute_shell_command<I, S>(tokens: I, app: &AppHandle) -> Result<()>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut args = vec!["gale".to_string(), "--no-gui".to_string()];
    args.extend(tokens.into_iter().map(Into::into));

    let cli = match Cli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(err) => {
            eprintln!("{err}");
            return Ok(());
        }
    };

    let json_output = cli.json;
    if let Err(err) = tauri::async_runtime::block_on(cli.run(app)) {
        report_error(&err, json_output);
    }

    Ok(())
}

#[derive(Clone, Debug, Subcommand)]
enum Command {
    Games {
        #[command(subcommand)]
        command: GamesCommand,
    },
    Profiles {
        #[command(subcommand)]
        command: ProfilesCommand,
    },
    Profile {
        #[command(subcommand)]
        command: ProfileCommand,
    },
    Mods {
        #[command(subcommand)]
        command: ModsCommand,
    },
    Mod {
        #[command(subcommand)]
        command: ModCommand,
    },
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
    Launch(LaunchArgs),
}

#[derive(Clone, Debug, Subcommand)]
enum GamesCommand {
    List,
    Select { slug: String },
    Favorite { slug: String },
}

#[derive(Clone, Debug, Subcommand)]
enum ProfilesCommand {
    List,
}

#[derive(Clone, Debug, Subcommand)]
enum ProfileCommand {
    List,
    Create {
        name: String,
        #[arg(long, value_name = "PATH")]
        path: Option<PathBuf>,
    },
    Delete {
        reference: String,
    },
    Select {
        name: String,
    },
    Rename {
        name: String,
    },
    Duplicate {
        name: String,
    },
    Export {
        #[arg(value_name = "DIRECTORY", default_value = ".")]
        directory: PathBuf,
    },
    Import {
        path: PathBuf,
        #[arg(long)]
        merge: bool,
        #[arg(long)]
        ignore_missing_mods: bool,
    },
}

#[derive(Clone, Debug, Subcommand)]
enum ModsCommand {
    List(ModListArgs),
    Search(ModSearchArgs),
    Update(ModUpdateArgs),
}

#[derive(Clone, Debug, Args)]
struct ModListArgs {
    #[arg(long)]
    include_disabled: bool,

    #[arg(long)]
    only_disabled: bool,

    #[arg(long, default_value_t = 500)]
    max: usize,
}

#[derive(Clone, Debug, Args)]
struct ModSearchArgs {
    query: String,

    #[arg(long, default_value_t = 50)]
    max: usize,
}

#[derive(Clone, Debug, Args)]
struct ModUpdateArgs {
    #[arg(value_name = "MOD")]
    mods: Vec<String>,

    #[arg(long)]
    include_ignored: bool,
}

#[derive(Clone, Debug, Subcommand)]
enum ModCommand {
    Inspect {
        reference: String,
    },
    Install {
        reference: String,
    },
    InstallLocal {
        path: PathBuf,
    },
    Remove {
        reference: String,
        #[arg(long, short = 'y')]
        yes: bool,
    },
    Enable {
        reference: String,
    },
    Disable {
        reference: String,
    },
    Toggle {
        reference: String,
        #[arg(long, short = 'y')]
        yes: bool,
    },
}

#[derive(Clone, Debug, Subcommand)]
enum ConfigCommand {
    List,
    ResetFile { file: PathBuf },
    DeleteFile { file: PathBuf },
}

#[derive(Clone, Debug, Args)]
struct LaunchArgs {
    #[arg(long)]
    args: Option<String>,
}

impl Cli {
    async fn run(self, app: &AppHandle) -> Result<()> {
        self.select_context(app).await?;
        let json_output = self.json;
        let command = self.command.clone();

        let result = match command {
            Some(command) => self.run_command(command, app).await?,
            None => self.run_legacy(app).await?,
        };

        emit(result, json_output)
    }

    async fn select_context(&self, app: &AppHandle) -> Result<()> {
        if let Some(slug) = &self.game {
            ensure_game(slug, app)?;
        }

        if let Some(name) = &self.profile {
            select_profile(name, app).await?;
        }

        Ok(())
    }

    async fn run_legacy(&self, app: &AppHandle) -> Result<serde_json::Value> {
        if let Some(path) = &self.install {
            install_local_mod(path.clone(), app).await?;
        }

        if self.launch {
            launch_game(app, self.vanilla, None).await?;
        }

        Ok(json!({
            "operation": "legacy",
            "installed": self.install.is_some(),
            "launched": self.launch,
        }))
    }

    async fn run_command(&self, command: Command, app: &AppHandle) -> Result<serde_json::Value> {
        match command {
            Command::Games { command } => match command {
                GamesCommand::List => Ok(serde_json::to_value(
                    game::list().map(game_summary).collect::<Vec<_>>(),
                )?),
                GamesCommand::Select { slug } => {
                    ensure_game(&slug, app)?;
                    Ok(json!({ "selected": slug }))
                }
                GamesCommand::Favorite { slug } => {
                    command_result(profile::commands::favorite_game(slug.clone(), app.clone()))?;
                    Ok(json!({ "favorite_toggled": slug }))
                }
            },
            Command::Profiles { command } => match command {
                ProfilesCommand::List => Ok(serde_json::to_value(profile_summaries(app)?)?),
            },
            Command::Profile { command } => self.run_profile_command(command, app).await,
            Command::Mods { command } => self.run_mods_command(command, app).await,
            Command::Mod { command } => self.run_mod_command(command, app).await,
            Command::Config { command } => self.run_config_command(command, app),
            Command::Launch(args) => {
                launch_game(app, self.vanilla, args.args).await?;
                Ok(json!({ "launched": true, "vanilla": self.vanilla }))
            }
        }
    }

    async fn run_profile_command(
        &self,
        command: ProfileCommand,
        app: &AppHandle,
    ) -> Result<serde_json::Value> {
        match command {
            ProfileCommand::List => Ok(serde_json::to_value(profile_summaries(app)?)?),
            ProfileCommand::Create { name, path } => {
                command_result(profile::commands::create_profile(
                    name.clone(),
                    path,
                    app.clone(),
                ))?;
                Ok(json!({ "created": name }))
            }
            ProfileCommand::Delete { reference } => {
                let id = profile_id(&reference, app)?;
                command_result(profile::commands::delete_profile(id, app.clone()))?;
                Ok(json!({ "deleted": id }))
            }
            ProfileCommand::Select { name } => {
                select_profile(&name, app).await?;
                Ok(json!({ "selected": name }))
            }
            ProfileCommand::Rename { name } => {
                command_result(profile::commands::rename_profile(name.clone(), app.clone()))?;
                Ok(json!({ "renamed": name }))
            }
            ProfileCommand::Duplicate { name } => {
                command_result(profile::commands::duplicate_profile(
                    name.clone(),
                    app.clone(),
                ))?;
                Ok(json!({ "duplicated": name }))
            }
            ProfileCommand::Export { directory } => export_profile(directory, app).await,
            ProfileCommand::Import {
                path,
                merge,
                ignore_missing_mods,
            } => {
                wait_for_packages(app).await?;
                let data = profile::import::read_file_from(path, &app.lock_thunderstore())?;
                let options = ImportOptions::default()
                    .merge(merge)
                    .ignore_missing_mods(ignore_missing_mods);
                let profile_id =
                    profile::import::import_profile(data, options, InstallOptions::default(), app)
                        .await?;

                Ok(json!({ "imported": profile_id }))
            }
        }
    }

    async fn run_mods_command(
        &self,
        command: ModsCommand,
        app: &AppHandle,
    ) -> Result<serde_json::Value> {
        match command {
            ModsCommand::List(args) => {
                let query = QueryModsArgs {
                    max_count: Some(args.max),
                    search_term: None,
                    include_categories: HashSet::new(),
                    exclude_categories: HashSet::new(),
                    include_nsfw: false,
                    include_deprecated: false,
                    include_disabled: args.include_disabled || !args.only_disabled,
                    include_enabled: !args.only_disabled,
                    sort_by: SortBy::Custom,
                    sort_order: SortOrder::Ascending,
                };

                Ok(serde_json::to_value(command_result(
                    profile::commands::query_profile(query, app.clone()),
                )?)?)
            }
            ModsCommand::Search(args) => {
                wait_for_packages(app).await?;
                let query = QueryModsArgs {
                    max_count: Some(args.max),
                    search_term: Some(args.query),
                    include_categories: HashSet::new(),
                    exclude_categories: HashSet::new(),
                    include_nsfw: false,
                    include_deprecated: false,
                    include_disabled: false,
                    include_enabled: true,
                    sort_by: SortBy::Downloads,
                    sort_order: SortOrder::Descending,
                };

                Ok(serde_json::to_value(
                    thunderstore::commands::query_thunderstore(query, app.clone()),
                )?)
            }
            ModsCommand::Update(args) => {
                wait_for_packages(app).await?;
                let uuids = if args.mods.is_empty() {
                    app.lock_manager()
                        .active_profile()
                        .mods
                        .iter()
                        .map(|profile_mod| profile_mod.uuid())
                        .collect()
                } else {
                    args.mods
                        .iter()
                        .map(|reference| installed_uuid(reference, app))
                        .collect::<Result<Vec<_>>>()?
                };

                command_result(
                    profile::update::commands::update_mods(
                        uuids,
                        !args.include_ignored,
                        app.clone(),
                    )
                    .await,
                )?;

                Ok(json!({ "updated": true }))
            }
        }
    }

    async fn run_mod_command(
        &self,
        command: ModCommand,
        app: &AppHandle,
    ) -> Result<serde_json::Value> {
        match command {
            ModCommand::Inspect { reference } => inspect_mod(&reference, app).await,
            ModCommand::Install { reference } => {
                wait_for_packages(app).await?;
                let id = remote_mod_id(&reference, app)?;
                command_result(profile::install::commands::install_mod(id, app.clone()).await)?;
                Ok(json!({ "installed": reference }))
            }
            ModCommand::InstallLocal { path } => {
                install_local_mod(path.clone(), app).await?;
                Ok(json!({ "installed_local": path }))
            }
            ModCommand::Remove { reference, yes } => {
                let uuid = installed_uuid(&reference, app)?;
                let action = command_result(profile::commands::remove_mod(uuid, app.clone()))?;

                match action {
                    ActionResult::Done => Ok(json!({ "removed": reference })),
                    ActionResult::Confirm { .. } if !yes => Err(eyre!(
                        "removing this mod affects dependants; rerun with --yes"
                    )),
                    ActionResult::Confirm { .. } => {
                        command_result(profile::commands::force_remove_mods(
                            vec![uuid],
                            app.clone(),
                        ))?;
                        Ok(json!({ "removed": reference }))
                    }
                }
            }
            ModCommand::Enable { reference } => set_mod_state(&reference, true, app),
            ModCommand::Disable { reference } => set_mod_state(&reference, false, app),
            ModCommand::Toggle { reference, yes } => {
                let uuid = installed_uuid(&reference, app)?;
                let action = command_result(profile::commands::toggle_mod(uuid, app.clone()))?;

                match action {
                    ActionResult::Done => Ok(json!({ "toggled": reference })),
                    ActionResult::Confirm { .. } if !yes => Err(eyre!(
                        "toggling this mod affects dependencies; rerun with --yes"
                    )),
                    ActionResult::Confirm { .. } => {
                        command_result(profile::commands::force_toggle_mods(
                            vec![uuid],
                            app.clone(),
                        ))?;
                        Ok(json!({ "toggled": reference }))
                    }
                }
            }
        }
    }

    fn run_config_command(
        &self,
        command: ConfigCommand,
        app: &AppHandle,
    ) -> Result<serde_json::Value> {
        match command {
            ConfigCommand::List => Ok(serde_json::to_value(command_result(
                crate::config::commands::get_config_files(app.clone()),
            )?)?),
            ConfigCommand::ResetFile { file } => {
                command_result(crate::config::commands::get_config_files(app.clone()))?;
                command_result(crate::config::commands::reset_config_file(
                    &file,
                    app.clone(),
                ))?;
                Ok(json!({ "reset": file }))
            }
            ConfigCommand::DeleteFile { file } => {
                command_result(crate::config::commands::get_config_files(app.clone()))?;
                command_result(crate::config::commands::delete_config_file(
                    &file,
                    app.clone(),
                ))?;
                Ok(json!({ "deleted": file }))
            }
        }
    }
}

async fn install_local_mod(path: PathBuf, app: &AppHandle) -> Result<()> {
    profile::import::import_local_mod(path, None, app, InstallOptions::default()).await
}

async fn wait_for_packages(app: &AppHandle) -> Result<()> {
    command_result(thunderstore::commands::trigger_mod_fetch(app.clone()))?;
    thunderstore::wait_for_fetch(app).await;
    Ok(())
}

fn ensure_game(slug: &str, app: &AppHandle) -> Result<()> {
    game::from_slug(slug).ok_or_else(|| eyre!("unknown game slug '{slug}'"))?;
    command_result(profile::commands::set_active_game(slug, app.clone()))
}

async fn select_profile(name: &str, app: &AppHandle) -> Result<()> {
    let index = app
        .lock_manager()
        .active_game()
        .find_profile_index(name)
        .ok_or_else(|| eyre!("unknown profile '{name}'"))?;

    command_result(profile::commands::set_active_profile(index, app.clone()).await)
}

fn profile_id(reference: &str, app: &AppHandle) -> Result<i64> {
    let manager = app.lock_manager();
    let game = manager.active_game();

    if let Ok(id) = reference.parse() {
        if game.profiles.iter().any(|profile| profile.id == id) {
            return Ok(id);
        }
    }

    game.profiles
        .iter()
        .find(|profile| profile.name == reference)
        .map(|profile| profile.id)
        .ok_or_else(|| eyre!("unknown profile '{reference}'"))
}

fn installed_uuid(reference: &str, app: &AppHandle) -> Result<Uuid> {
    let manager = app.lock_manager();
    let profile = manager.active_profile();

    if let Ok(uuid) = reference.parse() {
        if profile
            .mods
            .iter()
            .any(|profile_mod| profile_mod.uuid() == uuid)
        {
            return Ok(uuid);
        }
    }

    profile
        .mods
        .iter()
        .find(|profile_mod| {
            profile_mod.full_name() == reference
                || profile_mod.full_name().eq_ignore_ascii_case(reference)
        })
        .map(|profile_mod| profile_mod.uuid())
        .ok_or_else(|| eyre!("mod '{reference}' is not installed"))
}

fn remote_mod_id(reference: &str, app: &AppHandle) -> Result<ModId> {
    let thunderstore = app.lock_thunderstore();

    if let Ok(uuid) = reference.parse::<Uuid>() {
        if let Ok(package) = thunderstore.get_package(uuid, FromBackend::Any) {
            return Ok(BorrowedMod::latest(package).into());
        }

        if let Some(mod_ref) = thunderstore
            .latest()
            .find(|mod_ref| mod_ref.version.uuid == uuid)
        {
            return Ok(mod_ref.into());
        }
    }

    if let Ok(ident) = reference.parse::<VersionIdent>() {
        return thunderstore
            .find_ident(&ident, FromBackend::Any)
            .map(BorrowedMod::into);
    }

    let package = thunderstore.find_package(reference, FromBackend::Any)?;
    Ok(BorrowedMod::latest(package).into())
}

async fn inspect_mod(reference: &str, app: &AppHandle) -> Result<serde_json::Value> {
    if let Ok(uuid) = installed_uuid(reference, app) {
        let manager = app.lock_manager();
        let profile_mod = manager
            .active_profile()
            .mods
            .iter()
            .find(|profile_mod| profile_mod.uuid() == uuid)
            .ok_or_eyre("mod disappeared while inspecting")?;

        return Ok(serde_json::to_value(profile_mod)?);
    }

    wait_for_packages(app).await?;

    if reference.parse::<Uuid>().is_ok() {
        let mod_id = remote_mod_id(reference, app)?;
        let thunderstore = app.lock_thunderstore();
        return Ok(serde_json::to_value(mod_id.borrow(&thunderstore)?)?);
    }

    let thunderstore = app.lock_thunderstore();

    if let Ok(ident) = reference.parse::<VersionIdent>() {
        return Ok(serde_json::to_value(
            thunderstore.find_ident(&ident, FromBackend::Any)?,
        )?);
    }

    Ok(serde_json::to_value(
        thunderstore.find_package(reference, FromBackend::Any)?,
    )?)
}

fn set_mod_state(reference: &str, enable: bool, app: &AppHandle) -> Result<serde_json::Value> {
    let uuid = installed_uuid(reference, app)?;
    let current = app
        .lock_manager()
        .active_profile()
        .mods
        .iter()
        .find(|profile_mod| profile_mod.uuid() == uuid)
        .is_some_and(|profile_mod| profile_mod.enabled);

    if current != enable {
        command_result(profile::commands::force_toggle_mods(
            vec![uuid],
            app.clone(),
        ))?;
    }

    Ok(json!({
        "state": if enable { "enabled" } else { "disabled" },
        "mod": reference,
    }))
}

fn profile_summaries(app: &AppHandle) -> Result<Vec<ProfileSummary>> {
    let manager = app.lock_manager();

    Ok(manager
        .games
        .values()
        .flat_map(|managed_game| {
            managed_game.profiles.iter().map(|profile| ProfileSummary {
                id: profile.id,
                name: profile.name.clone(),
                game: managed_game.game.slug.to_string(),
                path: profile.path.clone(),
                mod_count: profile.mods.len(),
                active: manager.active_game == managed_game.game
                    && manager.active_game().active_profile_id == profile.id,
                missing: profile.missing,
            })
        })
        .collect())
}

fn game_summary(game: game::Game) -> GameSummary {
    GameSummary {
        name: game.name,
        slug: game.slug.to_string(),
        mod_loader: game.mod_loader.as_str(),
        platforms: game
            .platforms
            .iter()
            .map(|platform| platform.to_string())
            .collect(),
        backends: game.backends.clone(),
    }
}

async fn launch_game(app: &AppHandle, vanilla: bool, args: Option<String>) -> Result<()> {
    command_result(profile::launch::commands::launch_game(app.clone(), vanilla, args).await)
}

async fn export_profile(directory: PathBuf, app: &AppHandle) -> Result<serde_json::Value> {
    let (profile_id, path) = {
        let manager = app.lock_manager();
        let profile = manager.active_profile();
        let mut path = directory;
        path.push(&profile.name);
        path.set_extension("r2z");
        (profile.id, path)
    };

    let file =
        fs::File::create(&path).with_context(|| format!("failed to create {}", path.display()))?;
    profile::export::export_zip(app, profile_id, BufWriter::new(file)).await?;

    Ok(json!({ "exported": path }))
}

fn command_result<T>(result: crate::util::cmd::Result<T>) -> Result<T> {
    result.map_err(|err| err.into_report())
}

fn emit<T: Serialize>(value: T, compact: bool) -> Result<()> {
    let value = json!({
        "ok": true,
        "data": serde_json::to_value(value)?,
    });

    let output = if compact {
        serde_json::to_string(&value)?
    } else {
        serde_json::to_string_pretty(&value)?
    };

    println!("{output}");
    Ok(())
}

fn report_error(error: &eyre::Report, json_output: bool) {
    if json_output {
        eprintln!(
            "{}",
            serde_json::to_string(&json!({
                "ok": false,
                "error": format!("{error:#}"),
            }))
            .unwrap_or_else(|_| format!("{{\"ok\":false,\"error\":\"{error}\"}}"))
        );
    } else {
        error!("failed to run cli: {error:#}");
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct GameSummary {
    name: &'static str,
    slug: String,
    mod_loader: &'static str,
    platforms: Vec<String>,
    backends: Vec<Backend>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProfileSummary {
    id: i64,
    name: String,
    game: String,
    path: PathBuf,
    mod_count: usize,
    active: bool,
    missing: bool,
}
