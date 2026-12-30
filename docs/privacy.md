# Privacy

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
    log. It can name your chess engine: by its name, or by the file name of its
    program without the folder and the extension. It names no other file of
    yours, and no database, game or query.
  - It has no account, no user or computer name, and nothing it could tell you
    apart by. Before it leaves, the bridge also takes out anything shaped like a
    path, the names of your databases and your pairing code. The message about a
    window that did not open shows the report's code, to quote to oschess.
  - It waits in the `reports` folder of the data folder until it goes, at most
    20 of them. The same failure goes at most once a day.

Opening a database kept only in the cloud makes Windows download its files from
your cloud storage, as in any program; the bridge itself connects nowhere for
it.
