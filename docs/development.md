# Development

How to run the bridge and its tools by hand, for work on this repository. The
[README](../README.md) is for those who use the bridge or its reader,
[CLAUDE.md](../CLAUDE.md) has the rules for a change, and [api.md](api.md)
specifies what the bridge serves.

## Building

`cargo build --release` puts `cbtool` and `oschess-bridge`, the bridge in a
console, in `target/release`. The tray app (`crates/app`) runs on Windows only
and builds as a stub elsewhere; `scripts/clippy-windows.sh` checks it on Linux
for `x86_64-pc-windows-gnu`, a target `rust-toolchain.toml` installs, without
linking. Its windows are plain HTML, CSS and JavaScript in `crates/app/ui`, and
`crates/app/icons/generate.py` draws the tray marks and the app icon from the
logo.

## The tools

A database path names the `.2cbh` or `.cbh` file, or the common stem of its
files, which is read as 2CBH when a `.2cbh` file has it.

- `cbtool info`, `verify` and `pgn` take a 2CBH or a classic database. `--lang`
  chooses the language of comments stored in several, in order of preference;
  English is the default.
- `cbtool info` and `verify` also read a PGN file as the bridge does: they build
  its header index and play every game's main line as written, printing counts.
  `--code-page N` reads text that is not UTF-8 in Windows code page N; the
  bridge uses the computer's.
- `cbtool databases "path/to/Documents/ChessBase"` prints the databases
  ChessBase lists.

Examples compare databases with each other. Each prints counts only, and its
own head comment says what it checks:

| `cargo run --release` … | Compares |
|---|---|
| `-p cbformat --example pgn_pairs -- <db.2cbh> <export.pgn>` | a database with its PGN export, field by field and move by move |
| `-p cbformat --example full_form_census -- <database>…` | the annotations decoded with those the full PGN form gives back |
| `-p bridge --example pgn_index_pairs -- <db.2cbh> <export.pgn> <dir>` | the position indexes of the two |
| `-p bridge --example classic_pairs -- <scratch dir> <a.cbh> <a.2cbh> …` | what the bridge serves for the classic and the 2CBH copy of a database; it fails on any difference the classic format does not explain |
| `-p bridge --example index_oracle -- <db.2cbh> <index dir>` | a position index with a brute-force count, timing the build's phases |

## The bridge in a console

```
target/release/oschess-bridge --database "path/to/Database.2cbh" --show-token
```

`cbtool bridge` runs the same bridge with the same options. It listens on
`127.0.0.1:39581` and keeps `bridge.toml` and its pairing token in its data
folder (`%APPDATA%\oschess-bridge` on Windows). `--show-token` prints the
pairing link that connects oschess to it, and `--new-token` replaces the token.
`web` in `bridge.toml` points that link at another allowed site, such as
`https://staging.oschess.org`.

It serves the databases ChessBase's database window shows, read from
`DBItems.cbini` in `Documents\ChessBase`, wherever Windows says the Documents
folder is. Databases, or folders with them at any depth, listed under
`databases` in `bridge.toml`, and `--database`, add more. The list is read again
when those files change.

| Variable | What it sets |
|---|---|
| `OSCHESS_BRIDGE_HOME` | the data folder |
| `OSCHESS_BRIDGE_DOCUMENTS` | the Documents folder; outside Windows only this gives one |
| `OSCHESS_BRIDGE_THREADS` | the number of search workers: one per core and at most 16 unless set |
| `OSCHESS_BRIDGE_SEARCH_MIB` | the memory of searches and index builds, 1 GiB unless set ([api.md](api.md#search-memory)) |
| `OSCHESS_BRIDGE_BACKGROUND_MODE` | how a background index build runs on Windows: `lowcpu`, the default, at the lowest processor priority; `background` in Windows's background mode, which lowers its disk and memory priority too, for a computer where other programs' disk work matters more than how soon the index is ready |

## Timing the bridge

```
target/release/cbtool profile "path/to/Database.2cbh" --index "path/to/scratch"
```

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

### The README's figures

The README's table of [how fast](../README.md#how-fast-it-reads-and-searches)
the bridge reads and searches was measured over HTTP, one question at a time, on
the version 6 database of 12.6 million games and the computer it names:

- **The reading and the index** are medians of three builds, each with the
  database dropped from the file cache before it. The reading is the build's
  stream pass. It also writes the moves it played to disk, for the searches, and
  leaves out the 6,136 games of Chess960, which the index does not hold.
- **The searches** are medians of five rounds, each on a bridge just started:
  102 positions of four openings, 12 players from the one with the most games to
  one with a few, six of those players in 52 positions each, and the material of
  a rook ending. A search answers with the number of games found and the first
  50 of them.
- **The longer first times** are 12 players asked for in a position with no
  search for them before, and the first search by material after each of the
  three builds.
