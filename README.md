# oschess-cb-bridge

Read ChessBase chess databases with open-source code, on the machine that
holds them: the ChessBase 2 format (`.2cbh`, `.2cbg`, `.2lid`, …, written by
ChessBase 17 and later) and the classic format (`.cbh`, `.cbg`, `.cba`, …).
PGN files (`.pgn`) are read as databases too.

It is made for [oschess](https://oschess.org): the bridge brings the databases
and chess engines of your computer to the oschess library and analysis board.

The repository is a Cargo workspace:

| Crate | What it is |
|---|---|
| [`cbformat`](crates/cbformat) | A reader library for both formats: game headers, players and tournaments, the full move tree of every game, checked move by move on a board, and its annotations. PGN output. A PGN file read as a database through a header index (`pgnfile`). `view::Base` reads every format the same way. |
| [`cbtool`](crates/cbtool) | A command-line tool over the library: `info`, `verify`, `pgn`, `databases`, `profile` to time the bridge's flows, and `bridge` to run the bridge in a console. |
| [`chesscore`](crates/chesscore) | A dependency-free chess core: positions, legal moves, FEN, Chess960 and the Polyglot position key, tested against published perft counts and a `cozy-chess` oracle. |
| [`bridge`](crates/bridge) | `oschess-bridge`: serves the databases and chess engines of this machine to the [oschess](https://oschess.org) web app over a loopback-only HTTP API, specified in [docs/api.md](docs/api.md). |
| [`app`](crates/app) | The bridge for Windows as a tray app built with [Tauri 2](https://tauri.app): the bridge's state in the tray, a status flyout, settings and a first-run wizard. Released as `oschess-bridge.exe` and its installer. Windows only; elsewhere it builds as a stub. |

## Install

The bridge runs on Windows 10 and 11. Your databases stay on your computer:
the bridge serves them only to the oschess page in a browser on the same
computer.

The simplest way is the
[Microsoft Store](https://apps.microsoft.com/detail/9P65J7XR0RPZ): Microsoft
signs that package, so Windows neither warns about it nor blocks it. Start at
step 4 once the Store has installed and opened it. The first three steps are
for a computer without the Store. Install one copy or the other, not both:
they use the same port.

1. Open the [latest release](https://github.com/asavis/oschess-cb-bridge/releases/latest)
   and download `oschess-bridge-setup.exe`. Your browser may warn that the file
   is not commonly downloaded; keep it. The release notes give its SHA-256,
   which `Get-FileHash .\oschess-bridge-setup.exe` in PowerShell prints too.
2. Run it. These releases are unsigned, so Windows SmartScreen says «Windows
   protected your PC»: choose **More info**, then **Run anyway**. Where Smart
   App Control is on (Windows 11, Windows Security → App & browser control),
   Windows blocks unsigned programs outright and offers no way past it; such
   a computer needs the copy from the Microsoft Store.
3. The installer needs no administrator: it installs for your Windows user
   into `%LOCALAPPDATA%\oschess bridge`, in Ukrainian or English after the
   Windows display language. Choose **Next** through its pages and
   **Install**; if Windows lacks Microsoft's WebView2 runtime, the installer
   downloads it first. On the last page leave «Run oschess bridge» ticked and
   choose **Finish**. Should that download fail, the bridge opens no window:
   it says that the WebView2 runtime is missing and where Microsoft offers
   it. Once it is installed, quit the bridge and start it again.
4. The bridge starts in the tray, as the oschess mark by the clock, and shows
   the «Let's set up the bridge» wizard: Databases, Engine and Start-up.
   Everything it found is already chosen, so **Next** is usually all it takes.
   Its last screen, «All set», opens your default browser on the oschess
   Library with the pairing link.
5. The browser asks whether oschess may reach other programs on your computer.
   Choose **Allow**: the bridge is one, and this lets the page reach it. The
   Library's ChessBase section connects, and the tray mark's tooltip says how
   many databases are ready.

If you chose **Block**, or take the permission back later, the ChessBase
section says so. Allow it again in the site's settings (the icon to the left of
the address → Site settings → Local network access), and the page connects
without pairing again. If the page did not open or did not connect, the
wizard's last screen shows the pairing code, and so does «Pairing code…» in
the tray menu: in oschess, open the Library → ChessBase → «Paste the code by
hand».

Browsers: Chrome and Microsoft Edge 142 or later.

Right-click the tray mark for the menu: open oschess (it pairs the browser it
opens, so another browser or profile connects with nothing to copy), the
settings, the pairing code, reporting a problem, «Start with Windows» (on
after the wizard's Start-up step unless you switch it off there), checking for
updates, and quitting. Updates install by themselves while the bridge is idle, unless
«Update automatically» is off in the settings. Idle means that no database is
downloading or opening, no position index is being built, no Stockfish is
being installed, and no analysis began less than five minutes ago; an
analysis left running longer does not hold an update back. The Stockfish the
bridge installed is kept up to date as well, from Stockfish's GitHub
releases, unless «Update Stockfish automatically» is off in the settings: a
release is taken once it is a week old, so that a build put in its place on
GitHub would likely be found first; its build downloads at once and replaces
the old one when the bridge is idle.
An engine from ChessBase or Fritz is never replaced; the engine page offers
the new Stockfish instead. A version whose settings say
«This build does not check for updates» is replaced by running the next
installer by hand. To remove the bridge, use
Settings → Apps → Installed apps → oschess bridge → Uninstall. Its data folder,
`%APPDATA%\oschess-bridge`, stays: the settings (`bridge.toml`), the pairing
code, the log (`bridge.log`) and any Stockfish the bridge installed
(`engines`). So do the position indexes, in `%LOCALAPPDATA%\oschess
bridge\index`, some 4 GB for the Mega Database. Delete the folders by hand to
remove them too. The log says what went wrong, naming a
database by its id and never by its name or path, so you can attach it to an
issue as it is; past 1 MiB, the bridge moves it to `bridge.log.1` when it
starts. It also says when a window of the bridge's own did not open and how
far it got (the bridge then tells you so in a message), when the tray stopped
answering and what it was busy with, and every error of the windows' scripts.

The copy from the Microsoft Store uses the same folders, but Windows keeps the
ones it creates inside the package:
`%LOCALAPPDATA%\Packages\<package>\LocalCache\Roaming\oschess-bridge` and
`…\LocalCache\Local\oschess bridge`. Uninstalling it removes them. A folder
that already existed before the Store copy, from an earlier installation of
the bridge, stays where it is and is used there.

The release also has `oschess-bridge.exe`, the same app without the installer.
Updates come as the installer, so they install the bridge for your user as
above.

## Status

The reader decodes every game of a Mega Database 2026 — 11,964,285 games and
963 million plies, including Chess960 games, set-up positions, variations and
null moves — with every move checked for legality and for the piece it
captures. Annotations are decoded for all
423,390 annotated games of that database. Comments, symbols, coloured squares
and arrows go into the PGN for reading; the full PGN form
(`annotations=full`, [docs/api.md](docs/api.md)) also keeps every other
annotation type, such as training questions, clocks and evaluations.

The format is undocumented by its vendor. This reader is written from the
reverse-engineered description in the
[Morphy project](https://github.com/Yarin78/morphy/tree/master/format/v2);
[docs/format-notes.md](docs/format-notes.md) records where real databases
differ from that description.

## Use

```
cargo build --release
target/release/cbtool info   "path/to/Database.2cbh"
target/release/cbtool verify "path/to/Database.2cbh"
target/release/cbtool pgn    "path/to/Database.2cbh" --out games.pgn
target/release/cbtool pgn    "path/to/Database.2cbh" --lang de,en --out games.pgn
target/release/cbtool databases "path/to/Documents/ChessBase"   # the databases ChessBase lists
target/release/oschess-bridge --database "path/to/Database.2cbh" --show-token
target/release/cbtool bridge --database "path/to/Database.2cbh"   # the same bridge
target/release/cbtool profile "path/to/Database.2cbh" --index "path/to/scratch"   # timings
```

`cbtool info`, `verify` and `pgn` also take a classic database
(`Database.cbh`), and the bridge serves one like a 2CBH database
([docs/api.md](docs/api.md#classic-databases)). `--lang` chooses the language
of comments stored in several languages, in order of preference; English is
the default.

`cbtool info` and `verify` also read a PGN file as the bridge does: they build
its header index and play every game's main line as written, printing counts.
`--code-page N` reads text that is not UTF-8 in Windows code page N; the
bridge uses the computer's. The bridge serves a PGN file like a 2CBH database
once it has read it ([docs/api.md](docs/api.md#pgn-files)). `cargo run
--release -p cbformat --example pgn_pairs -- <db.2cbh> <export.pgn>` compares a
database with its PGN export field by field and move by move, and `cargo run
--release -p bridge --example pgn_index_pairs -- <db.2cbh> <export.pgn> <dir>`
compares their position indexes; both print counts only.

`cbtool profile` times the bridge's flows against one database (#83). It
serves the database from a bridge in a child process, on a free port, and asks
it over HTTP as oschess does:

- the first answers after the start;
- the first sort by each key, then cached;
- windows of 500 rows at the start, middle and end of the list, with and
  without `line=60`;
- player suggestions for one to three letters, then searches by player,
  colour, event and date, cold and cached;
- one game as PGN, the first one and the most annotated of the first 50,000,
  in both forms;
- the position index's build in the `--index` folder, which must be new or
  empty so that the build is measured, with the sizes of its two files and
  the most its index folder held while it was built, then where its time
  went, a row a phase: the stream pass, the tree's passes and the deep
  section's, each pass's replay and writes, the index file's end and the
  renames; a lookup per move along the most played line, how many of the
  notable games those lookups name are their `/games` row whole, and opening
  it again in a new bridge;
- when `--engine <exe>` names a UCI engine, a 5-second search: the time to its
  first line, and the lines a second;
- a small answer over a kept and over a new connection.

With `--background`, the first bridge keeps its indexes as a serving bridge
does while oschess is used (#149, #365): the database, the largest one ready,
has its position index built unasked from the bridge's start, while the flows
run. Each sort and
search row says whether the build still ran, and the time from the bridge's
start to the index ready, with the mode it ran in
(`OSCHESS_BRIDGE_BACKGROUND_MODE`), how long it gave way to the flows at most
at a time, and its phases, replaces the build the first explorer request
starts. Timed with and without it, the sorts and searches show what a
background build costs them.

The `--index` folder stands for the bridge's data folder: every index the
child bridge builds, a PGN file's header index included, goes there as it
would in the data folder, the position indexes in its `index` folder, and
nothing goes into the data folder or the index folder themselves, so another
run starts cold again with a new folder. The bridges after the first read the
files the ones before wrote there, each started once the one before has
ended, and the output records their lives among its rows: `bridge N started`
before the Nth bridge starts, and `bridge N ended` once it has ended (#239).

It prints only timings and counts, and for a failed answer its status and the
bridge's error code; never a name, game, query or path, so its output can go
into an issue as it is. The child bridge's own messages are discarded. A failed
answer is left out of the times, and any failure makes the command exit with
status 1. Run it on the computer the bridge serves,
against the database's own folder: on Windows from a WSL mount the file
reads, not the bridge, set the times.

`oschess-bridge` listens on `127.0.0.1:39581` and keeps `bridge.toml` and its
pairing token in its data folder (`%APPDATA%\oschess-bridge` on Windows).
`--show-token` prints the pairing link that connects oschess to it, and
`--new-token` replaces the token. `cbtool bridge` runs the same bridge with the
same options, for development. `web` in `bridge.toml` points the pairing link
at another allowed site, such as `https://staging.oschess.org`.

Searches use the oschess Library's grammar
([docs/search-grammar.md](docs/search-grammar.md)) and read the headers on
workers that all searches share, one per core and at most 16;
`OSCHESS_BRIDGE_THREADS` sets another number. Their memory stays within 1 GiB,
or `OSCHESS_BRIDGE_SEARCH_MIB` ([docs/api.md](docs/api.md#search-memory)).

The first request for a database's positions builds its position index in the
background, on all of those workers but two and never fewer than half of them,
within the same memory, and keeps it
in its index folder (`%LOCALAPPDATA%\oschess bridge\index` on Windows, the data
folder's `index` elsewhere): the games, results, moves and notable games of
every position the games reach in their first 20 plies, and every game's main
line, from which the positions past them are found. For the Mega Database it
takes about half a minute and some 4 GB, and no other room while it is built.
Once kept, the index answers from the first request after the bridge starts,
until the database changes. While oschess is used, that is, until 10 minutes
after the last request the bridge served (#365), the bridge keeps the indexes
of the databases in use up to date by itself (#149): those whose index is
kept, or whose positions were asked for since it started, and the largest
ready database from the start. A bridge nobody uses looks at no database and
builds nothing. Such a database's index is built in the background, on half of
the workers, at a low priority
and not while the computer runs on battery, once the database has not changed
for a minute; a request for another database's positions goes first. It gives
way to the answers a user waits for: while a search, a sort, a list of games,
a game, suggestions or an explorer answer runs, the build's threads wait
between their batches until none runs, for at most half a second at a time,
so that the build still ends if they never stop. A requested build never
gives way. On Windows a background build runs at the lowest processor
priority, below requested builds and the engine, and reads and writes at the
normal disk and memory priority (`OSCHESS_BRIDGE_BACKGROUND_MODE=lowcpu`, the
default). `OSCHESS_BRIDGE_BACKGROUND_MODE=background` runs it in Windows's
background mode instead, which lowers its disk and memory priority too, for a
computer where other programs' disk work matters more than how soon the index
is ready: the build's gigabytes of reads and writes give way to theirs, and
it takes longer. The mode applies to background builds on Windows alone.
`cargo run --release -p bridge
--example index_oracle -- <db.2cbh> <index dir>` builds one, timing each of
its phases and passes, and checks it against a brute-force count, printing
numbers only. `cargo run --release -p
bridge --example classic_pairs -- <scratch dir> <a.cbh> <a.2cbh> …` serves the
classic and the 2CBH copy of each database given and compares their rows,
searches, sorts, suggestions and explorer answers field by field, printing
counts only; it fails on any difference the classic format does not explain.

It serves the databases ChessBase's database window shows, read from
`DBItems.cbini` in `Documents\ChessBase`. The Documents folder is the one
Windows reports, wherever it has been moved; `OSCHESS_BRIDGE_DOCUMENTS` names
another one, and outside Windows only that variable gives one. Databases or
folders of databases listed under `databases` in `bridge.toml`, and
`--database`, add more; a folder gives the databases in every folder below it
too. The list is read again when those files change. A
database kept only in the cloud is not read while it is listed; opening it in
oschess downloads it first ([docs/api.md](docs/api.md#cloud-only-databases)).

A database path may name the `.2cbh` or `.cbh` file, or the common stem of its
files, which is read as 2CBH when a `.2cbh` file has it.
ChessBase databases are opened read-only and read with positional reads. A
PGN file is changed only when you save a game into it in oschess
([docs/api.md](docs/api.md#writing-games)); no other file of yours is
written, and nothing from your databases leaves the machine except what the
bridge serves to the oschess page on this computer. The update checks and
failure reports that do go out are listed under
[Code signing policy](#code-signing-policy).

## The Windows app

`crates/app` wraps the bridge in a tray app. The oschess logo in the tray takes
the colour of the bridge's state: the taskbar's own colour when the databases
are ready; amber while one opens or downloads, or when one cannot be opened or
is not found; red when the bridge cannot serve at all, such as with its port
in use. The tooltip says which. A click opens a flyout with the running
version, state and databases, and so does a start by hand, such as from the
Start menu, as the mark is often hidden behind the arrow beside the clock. A
start by Windows at sign-in or after an update opens nothing. The right-click
menu opens oschess, the settings (extra database folders, the port, the pairing
code, starting with Windows, updates), checks for updates or quits. Checking from the menu opens General settings, where
the progress and last result stay visible even when Windows notifications are
off. Closing and reopening Settings keeps that result; repeated clicks share
a check already in progress. The result distinguishes no update offered by the
current channel, cancellation, failure and the Store fallback. Downloads and
installs show their stage, including waiting for the bridge to be safe to restart.
The app uses Ukrainian when the Windows display language is Ukrainian or
Russian, and English for any other display language until you choose one in
Settings → General → Language. The choice is saved in `app.json` and applies
to windows, the tray menu and subsequent notifications immediately, without
restarting the bridge or interrupting its work. The windows are plain HTML, CSS and
JavaScript in `crates/app/ui`; `crates/app/icons/generate.py` draws the tray
marks and the app icon from the logo.

The app runs on Windows only. On Linux, `scripts/clippy-windows.sh` checks
it for `x86_64-pc-windows-gnu`, a target `rust-toolchain.toml` installs,
without linking.

A collaborator dispatch on `main` assigns the version and builds the release:
`oschess-bridge.exe`, its per-user NSIS installer, the Microsoft Store package
and their SHA-256, as a draft, published only on the owner's order
([docs/release.md](docs/release.md)). The app's updater reads the newest
release's `latest.json` and installs only an installer that carries the
signature of the updater key, whose public half is in
`crates/app/tauri.conf.json`. That signature is the updater's own check, not
Windows code signing.

## Contributing

See [CLAUDE.md](CLAUDE.md) for the repository rules, including the
cross-model review every change goes through.

## Code signing policy

The copy from the Microsoft Store is signed by Microsoft. The copy from this
repository's releases, `oschess-bridge.exe` and its installer, is not
code-signed: Windows warns about it as the [install steps](#install) say, and
the release notes give each file's SHA-256.

`.github/workflows/release.yml` builds both on GitHub's runners from an
owner-requested dispatch on `main`, with an automatic version. A release is
published only on the owner's order ([docs/release.md](docs/release.md)).

Roles:

- Committers and reviewers: [@asavis](https://github.com/asavis), the owner,
  and the owner's two automated contributors,
  [@oschess-claude-bot](https://github.com/oschess-claude-bot) (Claude) and
  [@oschess-codex-bot](https://github.com/oschess-codex-bot) (Codex). A
  change written by one of the two is reviewed by the other before it is
  merged ([docs/review.md](docs/review.md)).
- Releases: [@asavis](https://github.com/asavis), on whose order each one is
  published.

Privacy: the bridge collects no information about you or your databases, and
about your computer only what a failure report below names. It opens
ChessBase databases read-only, changes a PGN file only
when you save a game into it in oschess, and serves your databases only to the
oschess page in a browser on the same computer, over the loopback address
`127.0.0.1`, and only to a browser that holds the pairing code. Beyond this
computer, what it connects to depends on where you got it:

- The copy from this repository's releases looks on GitHub for a new release
  of the bridge, and downloads it from there when there is one. The request
  asks for the newest release's `latest.json` and carries nothing about you or
  your databases. Its installer downloads Microsoft's WebView2 runtime from
  Microsoft when Windows lacks it.
- The copy from the Microsoft Store asks Windows whether the Microsoft Store
  has an update for it, and updates through the Store. Windows makes these
  requests as it does for any app installed from the Store; the bridge adds
  nothing about you or your databases to them.
- Either copy downloads the official Stockfish build from Stockfish's GitHub
  releases when you ask for it in the settings or the first-run wizard: it
  asks GitHub's API which release is the newest, and downloads that one's
  build once the release is a week old, else the build pinned in the bridge's
  own release. While «Update Stockfish automatically» is on, it also asks a minute
  after it starts and every six hours after that, and downloads the newest
  build when the Stockfish the bridge installed is older. These requests carry
  nothing about you or your databases.
- Either copy sends a failure report to oschess's error tracker,
  `glitchtip.oschess.org`, when it fails: when one of its windows does not
  open, when it stops responding, on an error in its own code, when
  something fails that should not while it works normally, such as an
  engine that does not start or stops in the middle of an analysis, or a
  file of its own it cannot write, and when you choose «Report a problem» in
  its menu. A failure that ordinary conditions explain, such as no network,
  is not reported. A report holds what failed and
  where, the versions of the bridge, Windows and WebView2, the app's
  language, how long the bridge had run, and the last 100 lines of its log,
  which name no database, game, query or file of yours. Before a report
  leaves, the bridge takes out anything shaped like a path, and the names of
  your databases, your pairing code and your user and computer names. A
  report has no account, no user or computer name, and nothing it could tell
  you apart by; the message about a window that did not open shows the
  report's code, so that you can quote it to oschess. A window failure
  includes `extra.opening` with milliseconds from the request to failure,
  when the bridge received a window handle and when WebView2 creation ended,
  if observed. It also includes the age of the last event-loop reply, when
  known. The flyout adds its observed page startup steps and the bundled
  document's response status, when available. «Send failure reports»
  in the settings, on unless you turn it off, stops all of them but the one
  you send from the menu. A report waits in the `reports` folder of the data
  folder until it goes, at most 20 of them, and the same failure goes at
  most once a day.

Either copy looks for updates a minute after it starts, every six hours after
that, and when you ask from the menu or the settings; «Update automatically»
in the settings turns the automatic looks off. Each of these connections shows
the server your internet address, as any connection does. Opening a database
kept only in the cloud makes Windows download its files from your cloud
storage, as opening them in any program does; the bridge itself connects
nowhere for it.

## Legal

Licensed under the GNU Affero General Public License, version 3 only
(`AGPL-3.0-only`); see [LICENSE](LICENSE). Whoever distributes a program built
from this code must release it under the same licence, with its source, and a
modified version that people use over a network, as a service, must offer them
its source too. Releases up to and including v1.0.3 were published under the
MIT licence, and those releases keep it.

The oschess name and logo, in `crates/app/icons` and `crates/app/ui/img`, are
not covered by the AGPL-3.0 licence; see
[crates/app/icons/NOTICE](crates/app/icons/NOTICE). ChessBase is a trademark of ChessBase
GmbH. This project is not affiliated with, endorsed by or sponsored by
ChessBase GmbH, and contains no ChessBase code or data.
