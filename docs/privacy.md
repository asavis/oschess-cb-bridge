# Privacy

The bridge collects no information about you, and about your databases and your
computer only what a failure report below holds.

It opens ChessBase databases read-only. It changes a PGN file only when oschess,
or another program that has the pairing code, adds, replaces or deletes a game
in it.

It serves your databases only to programs on the same computer, over the
loopback addresses `127.0.0.1` and `::1`, and only to one that has the pairing
code. Of the web pages in a browser it answers only oschess's own and those of
sites you allow under `origins` in `bridge.toml`. Any other program on your
computer that has the pairing code can do what the oschess page can: read your
databases and write to your PGN files.

It goes online for these things alone. As with any connection, the server sees
your internet address.

- **Its own updates**, a minute after it starts, every six hours after that, and
  when you ask. The Store's copy asks Windows, which asks the Microsoft Store;
  the other copy looks at this repository's releases on GitHub. The requests
  carry nothing about you or your databases. «Update automatically» turns the
  automatic looks off.
- **Stockfish**, when you ask for it, and at the same times while «Update
  Stockfish automatically» is on, and when you turn that on: the bridge asks
  GitHub which release is the newest and downloads the official build once it is
  a week old, or the build named in the bridge's own release. The requests carry
  nothing about you or your databases.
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
  - A report holds the time, what failed and where, how far and how fast a
    window that failed had opened, the versions of the bridge, Windows and
    WebView2, whether the bridge is the Store's copy, the app's language, how
    long the bridge had run, and the last 100 lines of its log.
  - It can name your chess engine: by its name, or by the file name of its
    program without the folder and the extension.
  - It can say what went wrong with a database, such as why it could not be
    opened. It gives the database by a code made from its path. The code stays
    the same while the database stays where it is, so reports about one database
    can be matched by it.
  - It names no other file of yours, and no database, game or query.
  - It has no account, no user or computer name, and no number that stands for
    you or your copy of the bridge. Before it leaves, the bridge also takes out
    anything shaped like a path, the names of your databases and your pairing
    code. The message about a window that did not open shows the report's own
    code, to quote to oschess.
  - It waits in the `reports` folder of the data folder until it goes, at most
    20 of them, so several can go together once there is a network. Of the same
    failure, each version of the bridge makes one report a day (by UTC) at most.
    Those you send yourself are not counted.

Opening a database kept only in the cloud makes Windows download its files from
your cloud storage, as in any program; the bridge itself connects nowhere for
it.
