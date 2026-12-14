//! `m1f` — a read-only CLI over M1's (m1.com) investment platform.
//!
//! Conforms to the piekstra-cli/1 spec (see cli-common/DESIGN.md). This module
//! owns the clap tree and the exit-code mapping; everything else lives in
//! `client` (GraphQL transport), `graphql` (documents + read-only guard),
//! `config` (non-secret settings), and `commands/*`.
//!
//! M1 publishes no official API. See `docs/api.md` for what is verified and
//! what is not.

mod auth0;
mod browser_profiles;
mod client;
mod commands;
mod config;
mod graphql;
mod mcp;
mod parse;
mod profiles;
mod store;

use std::path::PathBuf;

use clap::{CommandFactory, Parser, Subcommand};
use clap_complete::Shell;
use pk_cli_auth::reset::{Reset, ResetArgs};
use pk_cli_auth::{KeyArgs, LogoutArgs, SetCredentialArgs};
use pk_cli_config::profile::command::ProfilesCommand;
use pk_cli_config::profile::{FlagHelp, Pinned, ProfileFlag, ProfileName};
use pk_cli_config::ConfigStore;
use pk_cli_core::info::{AuthInfo, CliInfo};
use pk_cli_core::{output, CliError, CommonArgs, RangeArgs};
use pk_cli_selfupdate::{SelfUpdateArgs, Updater};

use crate::config::{Config, Settings};
use crate::store::Store;

pub const BIN: &str = "m1f";
pub const REPO: &str = "money-toolbelt/m1-cli";

/// What `--profile` says, and the sign-in `profiles add` names: M1's password login
/// is closed, so the browser one.
pub struct Help;
impl FlagHelp for Help {
    const SIGN_IN: &'static str = "auth login --browser --profile <NAME>";
}

/// Read M1 investment accounts, holdings, activity, and tax documents.
///
/// Unofficial: not affiliated with or endorsed by M1 Holdings. Read-only.
#[derive(Parser, Debug)]
#[command(name = BIN, version, about, long_about = None)]
struct Cli {
    #[command(flatten)]
    common: CommonArgs,

    #[command(flatten)]
    profile: ProfileFlag<Help>,

    /// Account id to act on (see `m1f accounts list`), else the profile's
    /// default account.
    #[arg(short = 'a', long, global = true)]
    account: Option<String>,

    /// Override the config file location.
    #[arg(long, global = true, value_name = "PATH")]
    config: Option<PathBuf>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Credential management and session status.
    #[command(subcommand)]
    Auth(AuthCmd),
    /// The profiles, one for each M1 login: list, add, rename, remove, adopt,
    /// leftovers. `--profile` picks one for a command.
    #[command(subcommand)]
    Profiles(ProfilesCommand),
    /// Non-secret settings.
    #[command(subcommand)]
    Config(ConfigCmd),
    /// Investment accounts.
    #[command(subcommand)]
    Accounts(AccountsCmd),
    /// Positions held in an account (every account when none is selected).
    #[command(subcommand)]
    Holdings(HoldingsCmd),
    /// Positions across every account, family position-list/v1 shape.
    #[command(subcommand)]
    Positions(PositionsCmd),
    /// Dividend payments across every account, family dividend-list/v1 shape.
    #[command(subcommand)]
    Dividends(DividendsCmd),
    /// Account activity: trades, dividends, transfers.
    #[command(subcommand)]
    Activity(ActivityCmd),
    /// Statements and tax forms (documents/v1 profile).
    #[command(subcommand)]
    Documents(DocumentsCmd),
    /// Per-lot cost basis and wash-sale data (Form 8949 detail).
    #[command(subcommand)]
    Lots(LotsCmd),
    /// Normalized per-transaction ledger (FDX), richest for tax work.
    #[command(subcommand)]
    Transactions(TransactionsCmd),
    /// Money movements: deposits, withdrawals, transfers.
    #[command(subcommand)]
    Transfers(TransfersCmd),
    /// Household net worth across every M1 product line.
    NetWorth,
    /// IRA contribution room by year (for an IRA account).
    Ira,
    /// Per-account snapshot: value, cost, unrealized gain %, funding.
    Summary,
    /// Queued orders, auto-invest, next trade window, cash to withdraw and
    /// pending transfers (account-trading/v1).
    ///
    /// Covers the selected account (--account, or the profile's default, as
    /// `holdings list` does), or every account when none is selected.
    /// A figure M1 did not give is null with --json and `-` otherwise, never 0.
    Trading,
    /// M1's own system status — no login required.
    Status,
    /// Raw GraphQL passthrough (read-only).
    #[command(subcommand)]
    Api(ApiCmd),
    /// Update to the latest release from GitHub.
    SelfUpdate(SelfUpdateArgs),
    /// Print a shell completion script.
    Completions { shell: Shell },
    /// Machine-readable capability discovery (cli-info/v1).
    Info,
    /// Serve read-only M1 tools to Claude over MCP (stdio, or --http).
    ///
    /// For Claude Code (`claude mcp add m1 -- m1f mcp --profile <NAME>`), Claude
    /// Desktop and any MCP client. With --http, on 127.0.0.1 behind a bearer
    /// token, for Claude on the web and mobile through your own Cloudflare Worker
    /// and tunnel. The tools act for the profile given at the start, followed
    /// through a rename, with the session `m1f auth login --browser --profile
    /// <NAME>` stored, and never sign in themselves. Without --profile the tools
    /// are listed and every call says to name one.
    Mcp(pk_cli_mcp::McpArgs),
}

#[derive(Subcommand, Debug)]
enum AuthCmd {
    /// Log in and store the session: in the keychain for a profile adopted from
    /// 0.7, in the vault for others.
    ///
    /// The session of the profile that adopted the sign-in from before profiles
    /// (`m1f profiles adopt`) stays in the keychain items it was in (`tokens`,
    /// service `piekstra.m1f`); any other profile's goes in the vault
    /// (`~/.config/m1f/vault`), encrypted under one keychain item, `vault-key`.
    ///
    /// Since 2026-10-27 M1's Cloudflare front answers the password login with
    /// an HTTP 403 page; M1's own web app signs in through Auth0 instead. So
    /// m1f takes the session the web app keeps:
    ///
    ///   m1f auth login --browser --profile <NAME>
    ///
    /// opens a Chrome window at https://dashboard.m1.com, in a browser profile
    /// m1f keeps for that profile between sign-ins. Sign in there as usual: the password and any
    /// emailed code go to M1's page, never to m1f. Once the dashboard's
    /// localStorage holds a session M1 does not refuse, m1f reads it, closes the
    /// tab at once (so the web app cannot rotate the refresh token it just handed
    /// over) and quits Chrome. It checks the session with one read before storing
    /// it, then renews it on its own. If that read cannot decide (a bot check, M1
    /// throttled or down), m1f stores the session anyway, since the page held the
    /// only copy, and warns even under -q that it is unverified. If reads keep
    /// failing, run `m1f auth login --browser --overwrite --profile <NAME>`; after a bot check, wait
    /// or try another network first, since a new sign-in may not help. The window
    /// waits up to 10 minutes; Ctrl-C cancels. Set M1F_CHROME to a Chrome binary
    /// that is not in a standard place. Pass --overwrite to replace a stored session.
    ///
    /// The kept profile (owner-only, on disk) lets M1 remember this device, so
    /// a later sign-in often needs no input: the window opens, the session is
    /// read and the window closes. It is a full Chrome profile: M1's cookies,
    /// browsing history with full URLs and the HTTP cache stay, after a failed
    /// sign-in too, until `m1f auth logout --profile <NAME>` removes it. The session's tokens do
    /// not: site storage goes before Chrome starts and again once it stops.
    /// --fresh-profile signs in through a scratch profile instead, removed when
    /// the window closes, and leaves the kept one alone.
    ///
    /// Without Chrome, copy the session out of any browser and pipe it in
    /// (--browser-session):
    ///
    ///   1. Open a private (incognito) window at https://dashboard.m1.com and
    ///      sign in as usual (password and any code happen on M1's page).
    ///
    ///   2. Open DevTools (Cmd-Opt-I, or F12) → Console, and run:
    ///
    ///      copy(localStorage[Object.keys(localStorage).find(k => k.startsWith('@@auth0spajs@@::') && k.includes('lens.m1finance.com'))])
    ///
    ///      (Or by hand: Application → Local storage → https://dashboard.m1.com,
    ///      the key starting `@@auth0spajs@@::` and containing
    ///      `lens.m1finance.com`; copy its value. A request's `Authorization:
    ///      Bearer …` header from the Network tab also works, but carries no
    ///      refresh token, so it lasts only until it expires.)
    ///
    ///   3. In a terminal:  pbpaste | m1f auth login --browser-session --stdin --profile <NAME>
    ///
    ///   4. Close the private window without signing out. Auth0 may rotate the
    ///      refresh token on each renewal; a browser still holding the old one
    ///      would use it later, and Auth0 answers that reuse by revoking the
    ///      session for both.
    ///
    /// Both routes store the same session. The password login (neither flag)
    /// is kept for when the edge lets it through again: if M1 answers with a
    /// verification challenge, finish with `m1f auth login --code <CODE> --profile <NAME>`.
    Login(commands::auth::LoginCmdArgs),
    /// Report credential/session state (auth-status/v1).
    ///
    /// Reads the session where it is kept: in the keychain for a profile adopted
    /// from 0.7 (items `tokens` and `pending-challenge`, service `piekstra.m1f`), in
    /// the vault for others (`~/.config/m1f/vault`, under the keychain item
    /// `vault-key`). It makes no request to M1.
    Status,
    /// Clear the profile's session and remove its kept browser profile.
    ///
    /// --forget also removes the profile's username and default account. The
    /// profile stays listed (`m1f profiles remove` takes it off), and the `mcp
    /// --http` connector token, which every profile's server shares, stays. Every
    /// step is attempted even after one fails, also on a config that does not read
    /// (the profile is then found in its `profiles` section where it can be) or for
    /// a name it does not know (nothing to clear, and it says so); --profile is still
    /// required. Then this says what is cleared and what remains, and exits with the first failure's code. While Chrome is using
    /// the kept profile that is exit 1, with the rest already cleared and only the
    /// profile left.
    Logout(LogoutArgs),
    /// Raw keychain write for rotation / headless setup.
    SetCredential(SetCredentialArgs),
    /// Read every keychain item this profile's commands can need, and say what the
    /// keychain did (auth-key/v1). Run it at the screen after an update and answer each
    /// dialog with Always Allow, so that none is left for a run nobody watches.
    Key(KeyArgs),
    /// Remove every entry of the vault and its key, of every profile, and the keychain
    /// items of the session from before profiles (auth-reset/v1): for a key that is
    /// lost.
    ///
    /// The items (`tokens`, `pending-challenge`) are the session the adopted profile
    /// and m1f 0.7 read; that profile signs in again after. Asks first: --force skips
    /// the question, and without a terminal or --force it is exit 6 with nothing
    /// removed.
    Reset(ResetArgs),
}

#[derive(Subcommand, Debug)]
enum AccountsCmd {
    /// List investment accounts (account-list/v1).
    #[command(visible_alias = "ls")]
    List(RangeArgs),
}

#[derive(Subcommand, Debug)]
enum HoldingsCmd {
    /// List positions held in an account, or in every account when none is
    /// selected (holding-list/v1).
    #[command(visible_alias = "ls")]
    List(RangeArgs),
}

#[derive(Subcommand, Debug)]
enum PositionsCmd {
    /// List positions across accounts (position-list/v1). Spans every account
    /// unless --account names one; the profile's default account is not used.
    #[command(visible_alias = "ls")]
    List(commands::positions::ListArgs),
}

#[derive(Subcommand, Debug)]
enum DividendsCmd {
    /// List dividend payments, newest first (dividend-list/v1). Spans every
    /// account unless --account names one; the profile's default is not used.
    #[command(visible_alias = "ls")]
    List(RangeArgs),
}

#[derive(Subcommand, Debug)]
enum ActivityCmd {
    /// List account activity, newest first (activity-list/v1).
    #[command(visible_alias = "ls")]
    List(RangeArgs),
}

#[derive(Subcommand, Debug)]
enum LotsCmd {
    /// List tax lots for an account (lot-list/v1).
    #[command(visible_alias = "ls")]
    List(commands::lots::LotsArgs),
}

#[derive(Subcommand, Debug)]
enum TransactionsCmd {
    /// List account transactions, newest first (transaction-list/v1).
    #[command(visible_alias = "ls")]
    List(RangeArgs),
}

#[derive(Subcommand, Debug)]
enum TransfersCmd {
    /// List money movements, newest first (transfer-list/v1).
    #[command(visible_alias = "ls")]
    List(RangeArgs),
}

#[derive(Subcommand, Debug)]
enum DocumentsCmd {
    /// List statements and tax forms (document-list/v1).
    #[command(visible_alias = "ls")]
    List(commands::documents::ListArgs),
    /// Download a document by id, or every one with --all.
    #[command(visible_alias = "get")]
    Download(commands::documents::DownloadArgs),
}

#[derive(Subcommand, Debug)]
enum ApiCmd {
    /// Send a read-only GraphQL query document.
    ///
    /// Pass `-` to read the document from stdin. `mutation` and
    /// `subscription` operations are refused: this CLI is read-only.
    Query(commands::api::QueryArgs),
}

#[derive(Subcommand, Debug)]
enum ConfigCmd {
    /// Print the resolved config file path.
    Path,
    /// Show the effective configuration.
    Show,
    /// Set a config key: username or account for the profile of --profile
    /// (`config set account 1234 --profile home`), base_url or auto_login for
    /// every profile.
    Set { key: String, value: String },
    /// Remove a config key.
    Unset { key: String },
}

fn main() {
    let cli = Cli::parse();
    if let Err(e) = run(&cli) {
        std::process::exit(output::fail(&e, cli.common.json));
    }
}

fn run(cli: &Cli) -> Result<(), CliError> {
    let config = ConfigStore::new(BIN).with_override(cli.config.clone());
    if reads_config(&cli.command) {
        put_profiles_back(&config, cli.common.quiet);
    }
    let result = dispatch(cli, &config);
    if writes_config(&cli.command) {
        if let Err(e) = config::keep_profiles_copy(&config) {
            if !cli.common.quiet {
                eprintln!(
                    "warning: the copy a release before profiles leaves alone was not kept: {e}"
                );
            }
        }
    }
    result
}

/// A release before profiles wrote the config since this one did: put the profiles
/// back, keeping what it wrote. A failure here stops nothing; the command says what the
/// file does.
fn put_profiles_back(config: &ConfigStore, quiet: bool) {
    match config::restore_profiles(config) {
        Ok(true) if !quiet => eprintln!(
            "note: a release before 0.8.0 rewrote or removed the config; its profiles are back \
             from config.json.profiles, with the settings that release left"
        ),
        Err(e) if !quiet => eprintln!("warning: the profiles were not put back: {e}"),
        _ => {}
    }
}

/// Whether a command reads the config, and so wants its profiles back first.
fn reads_config(command: &Command) -> bool {
    !matches!(
        command,
        Command::Completions { .. } | Command::Info | Command::SelfUpdate(_)
    )
}

/// Whether a command can write the config: the profiles, a setting, a sign-in's
/// username, a logout's `--forget`.
fn writes_config(command: &Command) -> bool {
    matches!(
        command,
        Command::Profiles(_)
            | Command::Config(ConfigCmd::Set { .. } | ConfigCmd::Unset { .. })
            | Command::Auth(AuthCmd::Login(_) | AuthCmd::Logout(_) | AuthCmd::Reset(_))
    )
}

fn dispatch(cli: &Cli, config: &ConfigStore) -> Result<(), CliError> {
    let common = &cli.common;
    let read =
        |command: &dyn Fn(&commands::Ctx) -> Result<(), CliError>| as_profile(cli, config, command);
    match &cli.command {
        Command::Profiles(cmd) => pk_cli_config::profile::command::run(
            cmd,
            &profiles::Host {
                config,
                store: &Store::open()?,
            },
            common,
        ),
        Command::Config(cmd) => config_cmd(cli, cmd, config),
        Command::Auth(AuthCmd::Reset(args)) => reset(common, args, config),
        Command::Auth(AuthCmd::Logout(args)) => logout(cli, config, args),
        Command::Auth(cmd) => read(&|ctx| auth_cmd(ctx, cmd)),
        Command::Accounts(AccountsCmd::List(range)) => {
            read(&|ctx| commands::accounts::list(ctx, range))
        }
        Command::Holdings(HoldingsCmd::List(range)) => {
            read(&|ctx| commands::holdings::list(ctx, range))
        }
        Command::Positions(PositionsCmd::List(args)) => {
            read(&|ctx| commands::positions::list(ctx, args))
        }
        Command::Dividends(DividendsCmd::List(range)) => {
            read(&|ctx| commands::dividends::list(ctx, range))
        }
        Command::Activity(ActivityCmd::List(range)) => {
            read(&|ctx| commands::activity::list(ctx, range))
        }
        Command::Documents(cmd) => read(&|ctx| match cmd {
            DocumentsCmd::List(args) => commands::documents::list(ctx, args),
            DocumentsCmd::Download(args) => commands::documents::download(ctx, args),
        }),
        Command::Lots(LotsCmd::List(args)) => read(&|ctx| commands::lots::list(ctx, args)),
        Command::Transactions(TransactionsCmd::List(range)) => {
            read(&|ctx| commands::transactions::list(ctx, range))
        }
        Command::Transfers(TransfersCmd::List(range)) => {
            read(&|ctx| commands::transfers::list(ctx, range))
        }
        Command::NetWorth => read(&commands::networth::show),
        Command::Ira => read(&commands::ira::show),
        Command::Summary => read(&commands::summary::show),
        Command::Trading => read(&commands::trading::show),
        Command::Status => commands::status::show(common, &config.load()?),
        Command::Api(ApiCmd::Query(args)) => read(&|ctx| commands::api::query(ctx, args)),
        Command::Mcp(args) => serve(
            cli,
            args,
            ConfigStore::new(BIN).with_override(cli.config.clone()),
        ),
        Command::SelfUpdate(args) => Updater {
            repo: REPO.into(),
            binary: BIN.into(),
            target: env!("BUILD_TARGET").into(),
            current: env!("CARGO_PKG_VERSION").into(),
        }
        .run_noting(
            args,
            cli.common.json,
            cli.common.quiet,
            &pk_cli_mcp::restart_note(BIN),
        ),
        Command::Completions { shell } => {
            clap_complete::generate(*shell, &mut Cli::command(), BIN, &mut std::io::stdout());
            Ok(())
        }
        Command::Info => {
            let info = CliInfo::new(
                BIN,
                env!("CARGO_PKG_VERSION"),
                &format!("https://github.com/{REPO}"),
                AuthInfo {
                    required: true,
                    method: "browser-session".into(),
                    login_hint: Some(auth0::LOGIN.into()),
                },
                &[
                    "profiles",
                    "accounts",
                    "holdings",
                    "positions",
                    "dividends",
                    "activity",
                    "documents",
                    "lots",
                    "transactions",
                    "transfers",
                    "net-worth",
                    "ira",
                    "summary",
                    "trading",
                    "status",
                    "api",
                    "mcp",
                ],
            )
            .with_profiles(&[pk_cli_documents::PROFILE]);
            output::json(&serde_json::to_value(&info).unwrap());
            Ok(())
        }
    }
}

/// Run `command` for the login of `--profile`, which must be given and configured:
/// the first thing of every command that touches an account, before the keychain is
/// read.
fn as_profile(
    cli: &Cli,
    config: &ConfigStore,
    command: &dyn Fn(&commands::Ctx) -> Result<(), CliError>,
) -> Result<(), CliError> {
    refuse_account_variable(std::env::var_os(ACCOUNT_VAR))?;
    let cfg: Config = config.load()?;
    let name = cli.profile.require(&cfg.profiles, BIN)?;
    let profile = cfg.profiles.stored(&name)?;
    let store = Store::open()?;
    command(&commands::Ctx {
        common: &cli.common,
        cfg: &cfg,
        config,
        store: &store,
        profile,
        account_override: cli.account.as_deref(),
    })
    .map_err(|e| named(e, &name))
}

fn auth_cmd(ctx: &commands::Ctx, cmd: &AuthCmd) -> Result<(), CliError> {
    match cmd {
        AuthCmd::Login(args) => commands::auth::login(ctx, args),
        AuthCmd::Status => commands::auth::status(ctx),
        AuthCmd::Logout(_) => unreachable!("served before the config is required"),
        AuthCmd::SetCredential(args) => commands::auth::set_credential(ctx, args),
        AuthCmd::Key(args) => {
            let keys = ctx.store.check_keys(&ctx.profile, args)?;
            match keys.emit(ctx.common.json) {
                0 => Ok(()),
                // The document is out; an error returned would print another.
                code => std::process::exit(code),
            }
        }
        AuthCmd::Reset(_) => unreachable!("needs no profile"),
    }
}

/// `auth logout`: the one account command that runs on a config it cannot parse, or
/// for a name the config does not know, so what a sign-in left can always be cleared.
/// `--profile` is still required (exit 2 without it).
fn logout(cli: &Cli, config: &ConfigStore, args: &LogoutArgs) -> Result<(), CliError> {
    refuse_account_variable(std::env::var_os(ACCOUNT_VAR))?;
    let loaded: Result<Config, CliError> = config.load();
    let name = logout_target(&loaded, cli.profile.profile.as_deref())?;
    let (cfg, note) = match loaded {
        Ok(cfg) => (cfg, None),
        Err(broken) => {
            // The profiles section alone, when that still reads: it says where the
            // session and the browser profile are.
            let profiles = profiles_leniently(config).unwrap_or_default();
            let note = format!(
                "warning: {}; the logout found this profile in its `profiles` section where it \
                 could, and a step that needs the whole file fails until it is fixed",
                broken.message()
            );
            let cfg = Config {
                profiles,
                ..Config::default()
            };
            (cfg, Some(note))
        }
    };
    if !cli.common.quiet {
        if let Some(note) = &note {
            eprintln!("{note}");
        }
    }
    let found = cfg.profiles.stored(&name);
    if let (Err(_), Some(_)) = (&found, &note) {
        let path = config.path()?;
        return Err(CliError::Other(format!(
            "{} does not read, and its `profiles` section does not name `{name}`, so nothing \
             was found to clear",
            path.display()
        ))
        .with_remedy(format!(
            "fix or move {}, then run `{BIN} auth logout --profile {name}` again",
            path.display()
        )));
    }
    let Ok(profile) = found else {
        if !cli.common.quiet {
            eprintln!(
                "note: `{name}` is not a configured profile{}, so nothing is kept for it that \
                 m1f can find by its name; `m1f profiles leftovers` lists what earlier profiles \
                 left",
                match cfg.profiles.is_empty() {
                    true => String::new(),
                    false => format!(
                        " (profiles: {})",
                        cfg.profiles
                            .names()
                            .map(|n| n.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                }
            );
        }
        return Ok(());
    };
    let store = Store::open()?;
    commands::auth::logout(
        &commands::Ctx {
            common: &cli.common,
            cfg: &cfg,
            config,
            store: &store,
            profile,
            account_override: None,
        },
        args,
    )
    .map_err(|e| named(e, &name))
}

/// The profile `auth logout` acts on: `--profile`, which it needs even when the config
/// does not read, and which may name a profile the config does not know.
fn logout_target(
    loaded: &Result<Config, CliError>,
    flag: Option<&str>,
) -> Result<ProfileName, CliError> {
    match (flag.filter(|f| !f.is_empty()), loaded) {
        (None, Ok(cfg)) => cli_require(None, cfg),
        (None, Err(_)) => Err(CliError::Usage(format!(
            "`{BIN} auth logout` acts on one profile and needs `--profile <NAME>`; there is \
             no default profile (the config file does not read, so the profiles cannot be listed)"
        ))
        .because(pk_cli_core::Reason::ProfileRequired)),
        (Some(given), _) => ProfileName::parse(given),
    }
}

/// `require`'s error for no `--profile`, which lists the profiles.
fn cli_require(given: Option<&str>, cfg: &Config) -> Result<ProfileName, CliError> {
    pk_cli_config::profile::require(given, &cfg.profiles, BIN)
}

/// The config's `profiles` section alone, for a file whose other settings do not read.
fn profiles_leniently(config: &ConfigStore) -> Result<pk_cli_config::profile::Profiles, CliError> {
    let path = config.path()?;
    let text = std::fs::read_to_string(&path)
        .map_err(|e| CliError::Other(format!("reading {}: {e}", path.display())))?;
    let raw: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| CliError::Other(format!("parsing {}: {e}", path.display())))?;
    let section = raw
        .get("profiles")
        .cloned()
        .unwrap_or(serde_json::json!({}));
    serde_json::from_value(section)
        .map_err(|e| CliError::Other(format!("parsing {}: {e}", path.display())))
}

/// `auth reset`: for a vault whose key is lost, so no profile is asked for.
fn reset(common: &CommonArgs, args: &ResetArgs, config: &ConfigStore) -> Result<(), CliError> {
    let store = Store::open()?;
    let profiles = || Ok(config.load::<Config>()?.profiles);
    let items = || store.delete_items();
    Reset::new(BIN, "M1", &store.vault, &store.lock)
        .profiles(&profiles)
        .count_as("sessions_removed")
        .also_as(
            "items_removed",
            "the keychain items of the session from before profiles (`tokens`, \
             `pending-challenge`), which the profile that adopted it and m1f 0.7 read: sign \
             that profile in again with `m1f auth login --browser --overwrite --profile <NAME>`",
            &items,
        )
        .run(args, common)
}

/// `m1f mcp`: the tools act for the profile `--profile` named at the start, followed
/// through a rename and refused once removed (`Pinned`). Without one the tools are
/// still listed, and every call says to name one.
fn serve(cli: &Cli, args: &pk_cli_mcp::McpArgs, config: ConfigStore) -> Result<(), CliError> {
    refuse_account_variable(std::env::var_os(ACCOUNT_VAR))?;
    let pinned = Pinned::at_start(cli.profile.profile.as_deref(), || {
        Ok(config.load::<Config>()?.profiles)
    });
    pk_cli_mcp::run(
        args,
        mcp::M1Tools::new(mcp::LiveSource::new(&cli.common, config, pinned)),
    )
}

/// The variable that picked the account before 0.8.0.
const ACCOUNT_VAR: &str = "M1F_ACCOUNT";

/// `M1F_ACCOUNT` chose the account before 0.8.0, and chooses nothing now: a command
/// that ran with it set would read every account where its caller meant one. So an
/// account command refuses to run while it is set, even empty (exit 2), naming what
/// replaces it.
fn refuse_account_variable(value: Option<std::ffi::OsString>) -> Result<(), CliError> {
    if value.is_none() {
        return Ok(());
    }
    Err(CliError::Usage(format!(
        "{ACCOUNT_VAR} is set, and m1f no longer reads it: pass the account with \
         -a/--account <ID>, or keep a default with `m1f config set account <ID> --profile \
         <NAME>`, and unset {ACCOUNT_VAR}"
    ))
    .with_remedy(format!(
        "unset {ACCOUNT_VAR}, then pass -a/--account <ID> or set the profile's account"
    )))
}

/// `e` with the profile's name where a message has `<NAME>`: what the reads and
/// the sign-in say is written without knowing the profile.
pub fn named(e: CliError, profile: &ProfileName) -> CliError {
    let fill = |s: &str| s.replace("<NAME>", profile.as_str());
    let (reason, remedy) = (e.reason(), e.remedy().map(fill));
    let mut named = match e.into_base() {
        CliError::Usage(m) => CliError::Usage(fill(&m)),
        CliError::Auth(m) => CliError::Auth(fill(&m)),
        CliError::NotFound(m) => CliError::NotFound(fill(&m)),
        CliError::Upstream(m) => CliError::Upstream(fill(&m)),
        CliError::ConfirmationRequired(m) => CliError::ConfirmationRequired(fill(&m)),
        CliError::Keychain(m) => CliError::Keychain(fill(&m)),
        CliError::Other(m) => CliError::Other(fill(&m)),
        other => other,
    };
    if let Some(reason) = reason {
        named = named.because(reason);
    }
    match remedy {
        Some(remedy) => named.with_remedy(remedy),
        None => named,
    }
}

fn config_cmd(cli: &Cli, cmd: &ConfigCmd, store: &ConfigStore) -> Result<(), CliError> {
    match cmd {
        ConfigCmd::Path => {
            println!("{}", store.path()?.display());
            Ok(())
        }
        ConfigCmd::Show => {
            let cfg: Config = store.load()?;
            let v = serde_json::to_value(&cfg).unwrap_or_default();
            if cli.common.json {
                output::json(&v);
            } else {
                output::render(&v);
            }
            Ok(())
        }
        ConfigCmd::Set { key, value } => change(cli, store, key, Some(value)),
        ConfigCmd::Unset { key } => change(cli, store, key, None),
    }
}

/// `config set` and `config unset`: one locked read, change and write. `username`
/// and `account` are the profile's own and need `--profile`; for the profile that
/// adopted the session from before profiles they are also written at the top level,
/// where the release before profiles reads them. The others are every profile's and
/// take no `--profile`.
fn change(
    cli: &Cli,
    store: &ConfigStore,
    key: &str,
    value: Option<&String>,
) -> Result<(), CliError> {
    let text = || value.cloned();
    let per_profile = Config::PROFILE_KEYS.contains(&key);
    if !Config::KEYS.contains(&key) {
        return Err(unknown_key(key));
    }
    if !per_profile && cli.profile.profile.is_some() {
        return Err(CliError::Usage(format!(
            "`{key}` is shared by every profile, so it takes no --profile"
        )));
    }
    let flag = match key {
        "auto_login" => value.map(|v| parse_bool(v)).transpose()?,
        _ => None,
    };
    store.update(|cfg: &mut Config| {
        match key {
            "base_url" => cfg.base_url = text(),
            "auto_login" => cfg.auto_login = flag,
            _ => {
                let name = cli.profile.require(&cfg.profiles, BIN)?;
                let adopted = cfg.profiles.legacy_credential(&name).is_some();
                let mut settings: Settings = cfg.profiles.settings(&name)?;
                match key {
                    "username" => settings.username = text(),
                    _ => settings.account = text(),
                }
                if adopted {
                    match key {
                        "username" => cfg.username = text(),
                        _ => cfg.account = text(),
                    }
                }
                cfg.profiles.set_settings(&name, &settings)?;
            }
        }
        Ok(())
    })
}

fn unknown_key(key: &str) -> CliError {
    CliError::Usage(format!(
        "unknown config key `{key}` (known: {})",
        Config::KEYS.join(", ")
    ))
}

fn parse_bool(raw: &str) -> Result<bool, CliError> {
    match raw.to_ascii_lowercase().as_str() {
        "true" | "yes" | "on" | "1" => Ok(true),
        "false" | "no" | "off" | "0" => Ok(false),
        other => Err(CliError::Usage(format!(
            "expected a boolean (true/false), got `{other}`"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clap_tree_is_valid() {
        // Catches flag collisions (e.g. a subcommand flag shadowing a global
        // like -q) at test time rather than at runtime.
        Cli::command().debug_assert();
    }

    fn login_args(extra: &[&str]) -> Result<commands::auth::LoginCmdArgs, clap::Error> {
        let argv = ["m1f", "auth", "login"].iter().chain(extra);
        match Cli::try_parse_from(argv)?.command {
            Command::Auth(AuthCmd::Login(args)) => Ok(args),
            other => panic!("parsed as {other:?}"),
        }
    }

    /// `--profile` has no short flag and no variable, and is global.
    #[test]
    fn the_profile_flag_is_global_and_long_only() {
        let cli = Cli::try_parse_from(["m1f", "accounts", "list", "--profile", "home"]).unwrap();
        assert_eq!(cli.profile.profile.as_deref(), Some("home"));
        let cli = Cli::try_parse_from(["m1f", "--profile", "home", "accounts", "list"]).unwrap();
        assert_eq!(cli.profile.profile.as_deref(), Some("home"));
        let flag = Cli::command()
            .get_arguments()
            .find(|a| a.get_id() == "profile")
            .cloned()
            .unwrap();
        assert!(flag.get_short().is_none() && flag.get_env().is_none());
        let account = Cli::command()
            .get_arguments()
            .find(|a| a.get_id() == "account")
            .cloned()
            .unwrap();
        assert!(account.get_env().is_none(), "M1F_ACCOUNT chooses nothing");
    }

    /// `--browser` is the browser-session login, alone or beside
    /// `--browser-session`; `--browser-session` alone is the piped route.
    #[test]
    fn browser_implies_the_browser_session() {
        for flags in [&["--browser"][..], &["--browser", "--browser-session"]] {
            let args = login_args(flags).unwrap();
            assert!(
                args.browser.browser && args.is_browser_session(),
                "{flags:?}"
            );
        }
        let piped = login_args(&["--browser-session", "--stdin"]).unwrap();
        assert!(piped.is_browser_session() && !piped.browser.browser);
        assert!(!login_args(&[]).unwrap().is_browser_session());
        // The flags that keep their meaning beside it.
        let kept = login_args(&["--browser", "--overwrite", "--no-verify"]).unwrap();
        assert!(kept.base.overwrite && kept.base.no_verify);
    }

    /// The browser is the session's only source: a second source, or the
    /// password login's flags, is refused at parse time (exit 2).
    #[test]
    fn browser_refuses_other_sources_and_the_password_flags() {
        for extra in [
            &["--stdin"][..],
            &["--from-env", "M1F_SESSION"],
            &["--username", "owner@example.invalid"],
            &["--code", "000000"],
        ] {
            let flags: Vec<&str> = ["--browser"].iter().chain(extra).copied().collect();
            let err = login_args(&flags).unwrap_err();
            assert_eq!(
                err.kind(),
                clap::error::ErrorKind::ArgumentConflict,
                "{flags:?}"
            );
            assert_eq!(err.exit_code(), 2, "{flags:?}");
        }
    }

    /// A set `M1F_ACCOUNT`, empty too, stops the command and names `-a/--account`.
    #[test]
    fn a_set_account_variable_is_refused() {
        assert!(refuse_account_variable(None).is_ok());
        for value in ["acct-1", ""] {
            let e = refuse_account_variable(Some(value.into())).unwrap_err();
            assert_eq!(e.exit_code(), 2);
            assert!(e.to_string().contains("-a/--account"), "{e}");
        }
    }

    #[test]
    fn booleans_accept_the_usual_spellings() {
        assert!(parse_bool("true").unwrap());
        assert!(parse_bool("YES").unwrap());
        assert!(!parse_bool("off").unwrap());
        assert_eq!(parse_bool("maybe").unwrap_err().exit_code(), 2);
    }

    #[test]
    fn unknown_config_key_lists_the_known_ones() {
        let e = unknown_key("nope");
        assert_eq!(e.exit_code(), 2);
        assert!(e.to_string().contains("username"), "{e}");
        assert!(e.to_string().contains("auto_login"), "{e}");
    }
}
