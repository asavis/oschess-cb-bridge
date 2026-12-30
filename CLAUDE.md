# oschess-cb-bridge agent guidance

## Repository

- Keep the `main` worktree of the canonical checkout clean; make every change
  in a dedicated worktree under `.worktrees/<name>` on a feature branch.
- Build in a worktree through `scripts/target_slot.py`: it runs a command with
  its Cargo builds in one of four shared target folders under
  `~/.cache/oschess-cb-bridge/targets`, which that command holds alone until it
  ends. A worktree's own `target/` takes 8 GB, and one target folder shared
  without a lease hands a worktree another worktree's build, whose tests then
  run the other commit's code (#362). The checks below go through it, and so does a session started to
  work in a worktree, such as a review.
- Reuse a review or stress worktree for the next round rather than adding one
  per job, and lock one kept for reuse (`git worktree lock --reason <why>
  <path>`). Remove a worktree once nothing needs it, at the latest when its
  pull request is merged or closed: `python3 scripts/worktrees.py remove
  <name>`. `python3 scripts/worktrees.py` lists the worktrees with their sizes
  and verdicts, and `python3 scripts/worktrees.py clean --apply` removes every
  finished one. Neither removes a worktree with uncommitted changes, one a
  process uses, a locked one, or one whose commit nothing else holds.
- This public repository is independent from the private `oschess` repository.
  Copy no code, prompts, data or configuration from `oschess` into it.
- Keep all GitHub-facing content in English: issues, pull requests, review
  comments, commit messages and release notes.
- Never commit a chess database, a PGN export of one, or anything derived from
  a user's database. `.gitignore` excludes the database extensions; tests use
  records built by hand.
- In anything public (files, code comments, issues, pull requests, commit
  messages, release notes), describe a local database or file only by its
  format and by counts. Never name a publisher, course, book or product it may
  come from, never guess one from its contents, and never say whose it is.
- ChessBase is a trademark of ChessBase GmbH. This project is not affiliated
  with it. Name the format descriptively and never use the trademark as the
  name of a crate, binary or repository.

## Delivery workflow

- Open a focused pull request for every change. Nothing is committed to `main`
  directly.
- Every change is reviewed by the backend — Codex or Claude — that did not
  write it. A review by the implementing backend is self-review whatever
  account it posts under, and never satisfies the gate:

  | Author | Reviewer |
  |---|---|
  | Claude | Codex, effort `high`: its newest Astra model for the first five rounds of a pull request, the usual reviewer model from the sixth |
  | Codex | Claude `sonnet`, effort `high` |

  The number of a round is one more than the reviewer's verdicts already posted
  on the pull request, whatever they say and whichever head they name. A launch
  that ended without a verdict is not counted. The Codex model is resolved when
  the round starts, and the prose review names the model that ran it
  ([docs/review.md](docs/review.md)).

- The implementing session is the delivery owner. It starts the review itself,
  never leaves that to the owner, and supplies only the fixed review contract in
  [docs/review.md](docs/review.md), links to the issue and pull request, and the
  exact head commit. It does not choose the review's crux or focus.
- The reviewer does review work only: it posts findings, `CLEAN` or `BLOCKED`
  in the pull request under its own GitHub identity and changes nothing else.
- Fix every confirmed finding, then ask the same reviewer backend to review the
  new head. The gate is satisfied only by a `CB-REVIEW: CLEAN <sha>` verdict
  for the current head commit, accompanied by a prose review naming the same
  commit. Any push after a clean verdict, a rebase included, needs a new review.
- When the reviewer's usual account is out of quota, rerun the same review at
  once on another account without changing the reviewing backend or its GitHub
  identity, and say which account ran it.
- Once the clean verdict is recorded, the implementing session squash-merges the
  pull request itself with `--match-head-commit <clean sha>`. This is the
  owner's standing authorization: a pull request whose current
  head carries a `CB-REVIEW: CLEAN <sha>` verdict and the prose review naming
  that commit is reviewed, and an agent merges it into `main` without asking
  again.
- A release still needs the owner's explicit release request. Its version is
  assigned by the release workflow under `docs/release.md`, not chosen by the
  owner or agent. Major stays 1 until the owner explicitly directs a change to
  `store-version.json`; never raise it automatically. Do not request a version
  or make a version-only Cargo commit. Publishing a
  draft or submitting to Microsoft Store still needs the corresponding owner
  authorization; implementing release tooling does not itself authorize a release.

## Checks

This repository is public, so anyone can open a pull request, and nobody else
may trigger tests or builds. The check workflow,
`.github/workflows/ci.yml`, runs after a merge: on a push to `main`, which only
collaborators can make. Its Linux leg runs on our own runner (`bridge-local`).
Its Windows leg runs on GitHub's hosted Windows runners, which are free for a
public repository, since the workstation that hosted `bridge-windows` moved to
Linux (owner decision on #391, 2026-11-29). `.github/workflows/stress.yml` runs
`scripts/stress.py` at night on `bridge-local`, on a schedule, and only when
`main` has moved past the last commit a night covered (#235); a collaborator can also start it by hand on `main`. Never add a
workflow, trigger or job
that a pull request, an issue, a comment or a fork can start. Linux jobs stay
on our own runner. Windows jobs run on GitHub's hosted Windows runners: the
`ci.yml` leg above, and `.github/workflows/release.yml` (#23), which runs only
on a collaborator dispatch on `main`, where SignPath would need every
job before a signing request to run if signing were switched on
([docs/release.md](docs/release.md)). Before a merge, every check runs on our
own hosts, started by us: by the author before every push and by the reviewer
on the reviewed commit.

Before every push, in the pull request's worktree:

```
cargo fmt --all --check
python3 scripts/target_slot.py cargo clippy --all-targets -- -D warnings
python3 scripts/target_slot.py scripts/clippy-windows.sh
python3 scripts/target_slot.py cargo test
```

`scripts/clippy-windows.sh` runs clippy for `x86_64-pc-windows-gnu`, which
checks the Windows-only code without linking it (rustup installs that target
with the toolchain, from `rust-toolchain.toml`). It stands in a stub for the
Windows resource compiler that the app's build script calls. Say in the pull
request what could not be run, such as tests of Windows-only behaviour.

Windows-only behaviour, such as a window that does not open, WebView2 or the
tray icon, can be run on the development host's Windows 10 virtual machine,
which runs a released Store package with the WebView2 Runtime (#401):
`~/.local/share/oschess/bridge-winvm/README.md` says what it holds and how to
start it. It is never left running, so stop it after the test. Its guest
reaches nothing outside the host. It runs builds that exist: a release's
package, or the tray app that `ci.yml` uploads on every push to `main`. A pull
request that is not merged has no Windows build. Its files are kept on the
host, not in this repository.

A change to the reader is also run with `cbtool verify` over every local
database available, and the counts go in the pull request body. A reader change
that has not decoded real databases is not ready.

A test that fails now and then, or a change to connections, threads, time-outs
or waits, is run with `scripts/stress.py` on Linux, which loads the machine
itself (#217, #235). A fix of a load failure is accepted in three steps, which
its pull request reports:

1. The cause is named, with the code it comes from, and reproduced
   deterministically through a seam, a hook or an injected delay: the
   reproduction fails on the old code every time and passes on the new one, and
   stays in the suite when the seam is cheap.
2. Every test binary the change touches, under load:
   `python3 scripts/target_slot.py python3 scripts/stress.py --bin <binary>
   --runs 200 --jobs 4 --min-slowdown 5`, and all 200 runs pass. A campaign
   whose loaded runs took less than five times the run without the load is void
   (exit status 2) and runs again under a harder load (`--hogs`,
   `--hog-nice 0`).
3. The whole suite, as a smoke test:
   `python3 scripts/target_slot.py python3 scripts/stress.py --runs 16 --jobs 8
   --fail-fast`.

A failure in a test the change does not touch gets its own ticket and resets no
count. The ticket gives the test, the commit, the message and the kept log; the
stress command, the load average and the slowdown; whether the product, the
test's design or the harness failed, and whether a user could meet it; and the
cause with its reproduction, or the instrumentation that will name it.

## Code

- Treat every database file as untrusted input: no panics, no unchecked
  indexing on file-derived values, bounded allocation.
- Findings about the format that differ from the published description go in
  [docs/format-notes.md](docs/format-notes.md) with the evidence counts.
- The Windows app carries the licence notices of every crate it links in
  `crates/app/ui/third-party-notices.txt`, which `crates/app/tests/notices.rs`
  builds from `Cargo.lock` (#395). After a change to `Cargo.lock`, write it
  with `UPDATE_NOTICES=1 python3 scripts/target_slot.py cargo test -p app
  --test notices`; `cargo test` fails until then. A crate whose published
  archive holds no licence file takes its texts from
  `crates/app/notices/<name>-<version>/`, fetched from the commit its
  `.cargo_vcs_info.json` names. A toolchain bump renews
  `crates/app/notices/rust-<channel>/` from the new toolchain: its
  `share/doc/rust/COPYRIGHT-library.html` and `licenses/`; under `library/`,
  the licence files that rust-lang/rust's `library/` holds at the new tag for
  `compiler-builtins` (and its `libm`), `portable-simd`'s `core_simd` and
  `stdarch`'s `core_arch`; and under `crates/`, a folder of texts for each
  crate from crates.io whose rlib `lib/rustlib/x86_64-pc-windows-msvc/lib`
  holds and the executable links.

## API contract

`docs/api.md` is the contract with oschess, and every change to it costs a
release, a Store certification, and changes to the oschess client and its
fake bridge. Its "Compatibility" section holds the rules; in short:

- Send every record whole and as decoded: a game any answer names is a
  `/games` row with all its fields. Never trim a record for one screen.
- Only add fields. A removal or a new meaning is `/v2`.
- Acknowledge in the answer every parameter that narrows it, so that a
  client can tell an older bridge that ignored it.
- Make a count or a depth that a screen might want to change a bounded
  parameter, not a constant.

A pull request that changes `docs/api.md` names the rule each change follows.
