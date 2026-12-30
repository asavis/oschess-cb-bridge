# oschess-cb-bridge

An open-source reader for ChessBase databases, and the Windows app that opens
them in [oschess](https://oschess.org).

- **You play or coach chess:** [install the bridge](#install), a small Windows
  app. The databases and chess engines of your computer open in the library and
  on the analysis board of oschess, and the databases are not uploaded.
- **You write chess software:** [use the reader](#use-the-reader-in-your-program),
  a Rust library with no dependency from outside this repository, or
  [`cbtool`](#command-line), its command line. The reader has decoded 12.6
  million games of ChessBase '27, every move checked for legality, with
  [no failure](#how-well-it-reads).

![The Library of oschess with a ChessBase database open: a list of historical games with their players, results, openings, tournaments and dates](docs/img/library.webp)

## What it reads

The databases of **ChessBase '27**, Mega Database 2027 included, and those of
the versions before it:

| Format | Files | Written by |
|---|---|---|
| 2CBH, format version 6 | `.2cbh`, `.2cbg`, `.2cba`, `.2lid` | ChessBase '27 |
| 2CBH, format version 5 | the same | ChessBase 17 to '26 |
| Classic | `.cbh`, `.cbg`, `.cba`, … | ChessBase before 17 |
| PGN | `.pgn` | any program |

ChessBase databases are only read, never changed. A PGN file changes only when
you save a game into it in oschess.

## Install

You need Windows 10 or 11, and Chrome or Microsoft Edge 142 or later.

**From the [Microsoft Store](https://apps.microsoft.com/detail/9P65J7XR0RPZ)**,
the simplest way: Microsoft signs that copy, so Windows neither warns about it
nor blocks it. Install and open it, then go to step 3.

**Without the Store**, from this repository. Install one copy or the other, not
both: they use the same port.

1. Download `oschess-bridge-setup.exe` from the
   [latest release](https://github.com/asavis/oschess-cb-bridge/releases/latest).
   The browser may warn that the file is not commonly downloaded; keep it. The
   release notes give its SHA-256.
2. Run it. The file is unsigned, so Windows SmartScreen says «Windows protected
   your PC»: choose **More info**, then **Run anyway**. Where Smart App Control
   is on, Windows blocks unsigned programs outright, and only the Store's copy
   will do. The installer needs no administrator. If Windows lacks Microsoft's
   WebView2 runtime, the installer downloads it.

Then, with either copy:

3. The bridge shows the «Let's set up the bridge» wizard. Everything it found is
   already chosen, so **Next** is usually all it takes. The last screen opens
   the oschess Library in your default browser.
4. The browser asks whether oschess may reach other programs on your computer.
   Choose **Allow**. The Library's ChessBase section connects.

If you chose **Block**, allow it again in the site's settings: the icon to the
left of the address → Site settings → Local network access. If the page did not
connect, copy the code from «Pairing code…» in the tray menu into oschess:
Library → ChessBase → «Paste the code by hand».

## Everyday use

The bridge lives in the tray, by the clock. The oschess mark there is amber
while a database opens or cannot be opened, and red when the bridge cannot
serve at all. A click shows its state and databases; a right click opens the
menu with oschess, the settings, the pairing code, updates and «Report a
problem».

- **Databases.** The bridge serves those in ChessBase's database window. Add
  folders with more of them in the settings. One kept only in the cloud is
  downloaded when you open it.
- **Engine.** It finds the engines of ChessBase and Fritz, or installs the
  official Stockfish.
- **Updates.** The bridge and the Stockfish it installed update themselves while
  the bridge is idle. The settings turn either off.
- **Language.** Ukrainian or English, in Settings → General.
- **Your data.** The settings, the pairing code, the log (`bridge.log`) and
  Stockfish are in `%APPDATA%\oschess-bridge`, and the position indexes in
  `%LOCALAPPDATA%\oschess bridge\index`, some 4 GB for the Mega Database. The
  Store's copy keeps the folders it creates inside its package,
  `%LOCALAPPDATA%\Packages\<package>\LocalCache`. The log names no database,
  game or path, so it can go into an issue as it is. Versions up to 1.2612.3001
  could in rare cases write a path, so look through a log of theirs first.
- **Removing it.** Settings → Apps → Installed apps → oschess bridge →
  Uninstall. The Store's copy takes the folders inside its package with it. The
  two folders outside it, of the other copy or an earlier one, you delete by
  hand.

## Use the reader in your program

The library is the crate `cbformat`. It is not on crates.io, so Cargo takes it
from this repository; it needs Rust 1.98.1 or later:

```text
cargo add cbformat --git https://github.com/asavis/oschess-cb-bridge
```

This prints every game of a database as PGN to read, with its variations and
its comments in one language:

```rust,no_run
use cbformat::Limits;
use cbformat::game::{Head, RecordKind};
use cbformat::pgn::Options;
use cbformat::view::Base;

fn main() -> cbformat::Result<()> {
    let base = Base::open("path/to/Database.2cbh")?; // or a classic .cbh
    for id in 1..=base.record_count() {
        let header = base.header(id)?;
        if header.kind() == RecordKind::Game {
            let game = base.pgn(id, &Options::default(), Limits::default())?;
            println!("{}", game.pgn);
        }
    }
    Ok(())
}
```

That form leaves out the comments in other languages and what PGN has no usual
form for, such as the time spent on a move. To keep every annotation, pass
`Options { full: true, ..Options::default() }`, which writes the rest as
`[%…]` commands ([docs/api.md](docs/api.md#the-full-form) lists them).

`Base` also gives a game's players and tournament, its move tree and its
annotations as data, and reads many games at once with `batch`. The interface
may change from one release to the next, so pin a release with `--tag`.

The library is licensed under the AGPL-3.0, which covers a program that links
it too: see [Legal](#legal).

### How well it reads

Every move of every game was checked for legality, and for the piece it
captures, over whole databases:

| Format | Games | Moves by one side, variations included | Failures |
|---|---|---|---|
| 2CBH version 6 | 12,643,364 | 1,009 million | 0 |
| 2CBH version 5 | 11,964,285 | 963 million | 0 |

Every annotation of both was decoded too. The vendor does not document the
format. This reader is written from the reverse-engineered description in the
[Morphy project](https://github.com/Yarin78/morphy/tree/master/format/v2), and
[docs/format-notes.md](docs/format-notes.md) records what real databases add to
it.

### How fast it reads and searches

The version 6 database above, 12.6 million games, in the bridge:

| | Time |
|---|---|
| Read the main lines of all games of standard chess from disk and play them, 994 million moves | 6.2 s, 159 million moves a second |
| Build the position index, that pass included, once after the database changes | 15 s |
| Show the opening tree of a position | 1.3 ms |
| Find all games of a player | 27 ms |
| Find a player's games in a position | 1.6 ms |
| Find the 1.2 million games that reach a rook ending | 111 ms |

Medians of three index builds and five rounds of searches, on Linux with an AMD
Ryzen 9 9950X3D2 (16 cores, 32 threads) and an NVMe SSD. The reading pass also
writes the moves it played to disk, for the searches. It leaves out the 6,136
games of Chess960, which the index does not hold. A search answers with the
number of games found and the first 50 of them. Two things take longer the
first time: a player's first position, 27 ms, and the first search by material
after the index is built, one to three seconds. `cbtool profile` times your own
database ([docs/development.md](docs/development.md#timing-the-bridge)).

### Command line

`cbtool` reads databases without the app, on Linux too. `cargo build --release`
puts it in `target/release`, on Windows as `cbtool.exe`.

```text
target/release/cbtool info   "path/to/Database.2cbh"                   # counts
target/release/cbtool verify "path/to/Database.2cbh"                   # check every game
target/release/cbtool pgn    "path/to/Database.2cbh" --out games.pgn   # export
target/release/cbtool bridge --database "path/to/Database.2cbh" --show-token   # the bridge in a console
```

Each takes a classic `.cbh` database too, and all but `pgn` a `.pgn` file.
[docs/development.md](docs/development.md) has the rest: the bridge's options,
timing it, and the tools that compare databases.

### The code

| Crate | What it is |
|---|---|
| [`cbformat`](crates/cbformat) | The reader library: headers, players and tournaments, move trees, annotations and PGN output, the same way for every format. |
| [`chesscore`](crates/chesscore) | A chess core without dependencies: positions, legal moves, FEN, Chess960. |
| [`bridge`](crates/bridge) | The bridge: a loopback-only HTTP API over databases and engines, specified in [docs/api.md](docs/api.md). |
| [`app`](crates/app) | The Windows tray app around it, built with [Tauri 2](https://tauri.app). |
| [`cbtool`](crates/cbtool) | The command-line tool. |

[CLAUDE.md](CLAUDE.md) has the rules for a change, and
[docs/release.md](docs/release.md) says how a release is made.

## Code signing policy

The copy from the Microsoft Store is signed by Microsoft. The copy from this
repository's releases, `oschess-bridge.exe` and its installer, is not
code-signed; the release notes give each file's SHA-256. Both are built from
`main` on GitHub's runners by
[`release.yml`](.github/workflows/release.yml), and published only on the
owner's order.

- Committers and reviewers: [@asavis](https://github.com/asavis), the owner,
  and the owner's two automated contributors,
  [@oschess-claude-bot](https://github.com/oschess-claude-bot) (Claude) and
  [@oschess-codex-bot](https://github.com/oschess-codex-bot) (Codex). A change
  written by one of the two is reviewed by the other before it is merged
  ([docs/review.md](docs/review.md)).
- Releases: [@asavis](https://github.com/asavis).

### Privacy

The bridge collects no information about you or your databases, and about your
computer only what a failure report below names. It opens ChessBase databases
read-only and changes a PGN file only when you save a game into it in oschess.
It serves your databases only to the oschess page in a browser on the same
computer, over the loopback address `127.0.0.1`, and only to a browser that
holds the pairing code.

It goes online for these things alone. As with any connection, the server sees
your internet address.

- **Its own updates**, a minute after it starts, every six hours after that, and
  when you ask. The Store's copy asks Windows, which asks the Microsoft Store;
  the other copy looks at this repository's releases on GitHub. The requests
  carry nothing about you or your databases. «Update automatically» turns the
  automatic looks off.
- **Stockfish**, when you ask for it, and at the same times while «Update
  Stockfish automatically» is on: the bridge asks GitHub which release is the
  newest and downloads the official build once it is a week old, or the build
  named in the bridge's own release. The requests carry nothing about you or
  your databases.
- **WebView2**: the installer from this repository downloads Microsoft's runtime
  from Microsoft when Windows lacks it.
- **Failure reports** to oschess's error tracker, `glitchtip.oschess.org`. They
  are on unless you turn off «Send failure reports» in the settings, and then
  only those you send yourself with «Report a problem» go.
  - The bridge sends one when something of its own fails that should not: a
    window that does not open, a bridge that stops responding, an error in its
    code, an engine that does not start or stops in the middle of an analysis, a
    file of its own it cannot write. A failure that ordinary conditions explain,
    such as no network, is not reported.
  - A report holds what failed and where, how far and how fast a window that
    failed had opened, the versions of the bridge, Windows and WebView2, the
    app's language, how long the bridge had run, and the last 100 lines of its
    log, which name no database, game, query or file of yours.
  - It has no account, no user or computer name, and nothing it could tell you
    apart by. Before it leaves, the bridge also takes out anything shaped like a
    path, the names of your databases and your pairing code. The message about a
    window that did not open shows the report's code, to quote to oschess.
  - It waits in the `reports` folder of the data folder until it goes, at most
    20 of them. The same failure goes at most once a day.

Opening a database kept only in the cloud makes Windows download its files from
your cloud storage, as in any program; the bridge itself connects nowhere for
it.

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
