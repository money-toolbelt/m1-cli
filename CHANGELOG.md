# Changelog

## Unreleased

- Licensed under AGPL-3.0-only, from MIT. Releases up to and including v0.8.0
  keep MIT.

## v0.8.0 — unreleased

**Breaking**

- **Every command that touches an M1 login needs `--profile <NAME>`**: the `auth`
  commands but `auth reset`, every read, `api`, and `config set|unset
  username|account`. There is no default, no variable and no config value that picks
  one, also with one profile. Without it a command is exit 2, `error.reason`
  `profile_required`, and lists the names. `info`, `status`, `completions`,
  `self-update`, `config path|show`, `config set|unset base_url|auto_login`,
  `profiles …`, `auth reset` and `mcp --list-tools` need none.
- **Run `m1f profiles adopt <NAME>` once**, then `m1f auth key --profile <NAME>` at the
  screen. It names the session, the username, the default account and the browser
  profile from before profiles; none of them moves. Until then an account command says
  to adopt. Callers must pass `--profile` before 0.8.0 is installed: see "Upgrading" in
  the README.
- `m1f mcp` acts for the profile given with `--profile` at the start, followed through
  a rename; without one, `tools/list` works and every call says to name one. The Claude
  Desktop extension has a required **m1f profile** setting, passed as `--profile`.
- `M1F_ACCOUNT` chooses nothing any more: while it is set, every account command and
  `mcp` exit 2 naming `-a/--account` and the profile's `account` setting (`m1f config
  set account <ID> --profile <NAME>`), so a script that set it learns why rather than
  reading every account.
- `auth logout --forget` keeps the config file, which holds the profiles, and the
  `mcp --http` connector token, which every profile's server shares. It clears the
  profile's username and default account, and the vault's key once no entry is left.
  `m1f mcp --new-token --overwrite` replaces the connector token.
- `auth logout` still needs `--profile`. On a config that does not read it finds the
  profile in the `profiles` section where it can and clears what it finds; only
  `--forget`'s settings step fails. For a name the config does not know it clears
  nothing and says so.
- `M1F_KEYCHAIN_SERVICE` and `M1F_BASE_URL` are gone. The tests' keychain in files
  (`M1F_TEST_KEYS`) and their host (`M1F_TEST_PORTAL`) are only in a build with the
  cargo feature `test-keys`; `make smoke` and the release job stop if a shipped binary
  holds either name.

**New**

- Several M1 logins side by side: `m1f profiles list|add|rename|remove|adopt|leftovers`.
  A new profile's session is in an encrypted vault (`~/.config/m1f/vault`) under one
  keychain item, `vault-key`, and its browser profile is its own.
- `auth key` reads every keychain item the profile's commands can need, so each dialog
  of a new build is answered at once. `auth reset` removes every entry of the vault and
  its key, for a key that is lost, and the keychain items `tokens` and
  `pending-challenge` of the session from before profiles (`items_removed`), so every
  profile signs in again. It asks first (`--force`; exit 6 when it cannot ask).
- A keychain read without a terminal ends after 60 seconds with exit 3 (`key_not_read`)
  where it waited for ever. Do not run the command again at once, since each run raises
  another dialog. `M1F_KEYCHAIN_WAIT` sets another wait in seconds, `0` for none.
- A renewal stops (exit 3, `account_mismatch`) when the profile was signed in to another
  M1 login while the command ran, and sends nothing for it.
- A sign-in stores nothing for a profile removed while it ran, and a `--browser`
  sign-in forgets the browser profile it made for one.
- cli-common v0.57.0, up from v0.27.0. The MCP output schemas leave out the page
  `warnings` v0.34.0 declares, which no tool records, to stay inside the 8,000
  characters the definitions share.

**Rolling back to 0.7.0**

Install 0.7.0; nothing else. It reads `config.json` as 0.8.0 leaves it: it ignores
`profiles`, and the top-level `username` and `account` are the adopted profile's, kept
current there. It reads that profile's session (the keychain items `tokens` and
`pending-challenge`) and its browser profile where they always were, and renews the
session in place. It does not see profiles added on 0.8.0. A launchd agent that passes
`--profile` loses the argument for 0.7.0. If another M1 login signed in meanwhile, run
`m1f accounts list` first and sign in again when the login changed.

**Way back**

Install 0.8.0; nothing else. 0.7.0 drops `profiles` when it writes the config and
deletes the file on `auth logout --forget`, so every 0.8.0 write that can change the
profiles first writes their copy, `config.json.profiles` (`0600`, written atomically),
in the same locked step as the config, and deletes it with the last profile. A copy
that cannot be written stops the change with exit 5 and the config unchanged. When 0.8.0 then finds `config.json`
without profiles and the copy with them, it puts the copy's `profiles` back into the
file as 0.7.0 left it, keeping every setting 0.7.0 wrote; it never puts the copy in
place of the file. Run `m1f auth status --profile <NAME>` first. To leave 0.8.0 for
good, `m1f profiles remove` each profile added on it (not the adopted one), then install
0.7.0 and delete `config.json.profiles` and `config.json.before-storage-names`.

## v0.7.0 — 2026-11-04

Adds `m1f trading` and the `m1_trading` tool. Both are verified against M1's schema and have not
yet run against a live account.

- `m1f trading` (`account-trading/v1`) shows each account's queued sell orders, buy orders and
  rebalances, its estimated trades, the auto-invest setting, the next trade window, cash available
  for withdrawal, total value and pending transfers. A figure M1 did not give is null, never 0, and
  an empty list means nothing is queued. It covers the selected account, or every account when none
  is selected, as `holdings list` does.
- Auto-invest reads as on when `maxCashThreshold` is non-null. That comes from the schema's
  description and is not yet confirmed on a real account.
- `m1f mcp` serves five read-only tools. `m1_trading` returns the same data with amounts as decimal
  strings, without account or transfer ids, without a transfer's `title`, and with only the `type`
  of each side of a transfer. Over 32,000 characters it cuts estimated rows, keeps each account's
  orders, transfers, totals and row counts, and sets `truncated` and a `hint`.
- All five definitions fit in 8,000 characters through shorter text on the list tools' `limit`,
  `cursor` and `response_format`, a shorter `m1_portfolio` title and description, and a shorter
  `m1_documents` description.

## v0.6.1 — 2026-11-03

Moves to cli-common v0.27.0.

- `auth logout --forget` removes the connector token `mcp-http-token`, and says what that does not
  end, even when another step fails: a running `m1f mcp --http` keeps the token it started with.
- `m1_activity`, `m1_documents` and `m1_realized_gains` page by position, so a row that arrives
  between pages repeats nothing and skips nothing. Rows of the same day now run in a fixed order of
  their own. A cursor from an earlier version still works, as the count of rows it holds.
- A tool call waits 45 seconds for the one before it, then says so, where it used to wait without
  limit behind a keychain prompt. It holds its turn for the whole call, however many accounts it
  reads.
- A password and a refresh token stay on the host they were for. reqwest re-sends a body on a 307
  or 308, so the token request and the login and renewal mutations refuse a redirect to another
  host.
- On Windows, a session too long for one credential is split and read back as one.

## v0.6.0 — 2026-11-03

A browser sign-in now runs in a profile `m1f` keeps, where it used to run in a
scratch profile deleted after every sign-in. Moves to cli-common v0.20.0.

- `m1f auth login --browser` keeps its Chrome profile on disk, owner-only
  (`0700`), at `~/Library/Application Support/piekstra.m1f/browser-profile` on
  macOS and under `$XDG_DATA_HOME` (or `~/.local/share`) on Linux, so M1's own
  cookies carry over and a later sign-in often needs no password, code or bot
  check. Other systems still use a scratch profile every time.
- The trade: it is a full Chrome profile, so it also holds browsing history with full
  URLs, query strings included, and the HTTP cache. Chrome's cookie encryption does
  not cover those; `0700` is their only protection, and ordinary backups usually include the directory.
  On Linux with no desktop keyring Chrome encrypts the cookies with a fixed, publicly
  known key, so there the session cookie has only `0700` too. SECURITY.md has the
  details.
- `m1f auth login --browser --fresh-profile` runs one sign-in in a scratch
  profile, and leaves the kept one alone.
- `m1f auth logout` also removes the kept profile, as its last step, and now attempts
  every step even after one fails, or when the config cannot be parsed. If one fails
  it says what is cleared and what remains, and exits with the first failure's code.
  While a sign-in or a Chrome is
  using the profile, or when the path is a symlink or another user's, that is exit 1
  with only the profile remaining.
- Every failure once the window has opened now says the kept profile stays and that
  `m1f auth logout` removes it: a timeout, a closed window, Ctrl-C, M1 throttled or
  down during the check, a keychain write that fails.
- `m1f auth status` reports whether a profile is kept (`browser_profile` with
  `--json`, a `Browser:` line otherwise), not whether anything is signed in there.
- While `M1F_KEYCHAIN_SERVICE` names another service, `m1f auth logout` leaves the
  kept profile and the config in place and says so, a sign-in writes no config, and
  `--browser` signs in through a scratch profile.
- The profile keeps no tokens between runs. Its site storage, where M1's page holds
  them, is removed before Chrome starts and again once Chrome has stopped; after a
  crash or a second Ctrl-C, the next launch removes it. Its cookies stay, and Chrome
  now quits over its debug port, so a fresh one reaches the disk.
- The capture now takes a session only once it has not expired and M1 has not refused
  it (`viewer.isAuthenticated`), and a session from the window is never renewed at
  login. That is its one read: it goes straight to the keychain afterwards. A token M1
  refused with a 401 or its own JSON is not sent again, and a timeout says what M1
  answered.
- If that read cannot decide (a Cloudflare page, a throttle, an outage, a dropped
  connection, an answer with no verdict), the sign-in is kept: the session is stored,
  the exit is 0, `--json` says `verified: false`, and a warning says why, even under
  `-q`, that it is unverified, and that if reads keep failing, `m1f auth login --browser
  --overwrite` is the way out.
- After a Cloudflare page or a 403 with no JSON, that warning says a new sign-in may not
  help, because the block is on the client rather than the session: wait or try another
  network, and only if reads still fail after that, run `m1f auth login --browser
  --overwrite`. An ordinary read's error, a renewal's and the MCP tools' fix say the same.
- An HTML page on an ordinary read is now exit 5, where it was exit 3, and it no longer
  renews the session: it is not M1's own refusal, and a renewal would rotate the refresh
  token for nothing. A 401 whatever its body is exit 3 after one renewal, as M1's own JSON
  refusal is. A 401 with neither JSON nor HTML was exit 5.
- The MCP tools' sign-in fix names `m1f auth login --browser --overwrite`, because a
  lapsed session is still stored and the command refuses without the flag.
- A login result under `--json` now always carries `verified`, a boolean: `true` when a
  read accepted the session and `false` otherwise. `--no-verify` on `--browser` or
  `--browser-session` and the password login say `false`. So does `auth set-credential`,
  which printed no result under `--json` before and now prints this one; its stderr line
  now says the session is stored unverified. The field is cli-common's
  `AuthStatus::verified`, and `auth status` leaves it off.
- Before going back to an older release, run `m1f auth logout`. An older release does
  not know the kept profile and its logout leaves it behind; otherwise delete
  `~/Library/Application Support/piekstra.m1f/browser-profile` (on Linux, under
  `$XDG_DATA_HOME` or `~/.local/share`) by hand afterwards.
- A 429 or a 5xx with an HTML body is now exit 5, like any other 429 or 5xx, and no
  longer reads as a refused session (exit 3) on any command.
