# Resolving the published issues

How to resolve a batch of GitHub issues in less time without checking less. It is
what was done with #443 to #457 on 2026-12-31: 15 issues in 5.2 hours, when 15 had
taken 15 the day before. [AGENTS.md](../AGENTS.md) has the rules; here are the
order to work in and the reasons for it.

Three things made the difference:

1. **The issues are a batch, not a queue.** All are read before any code is
   touched, those that share a mechanism are fixed together, and what each fix
   needs once (docs, gate, commit) is done once for all of them.
2. **Nothing is waited for alone.** Both browsers and both versions are checked
   at once, and what takes over a minute runs in the background, beside the next
   issue.
3. **The review comes before the whole run,** which is then made once.

## The steps

### 1. Read them all

```sh
git switch -c fix/<version>-issues
cargo build && cp target/debug/browser-control-mcp target/bcm-<version>
python3 -I tests/regressions/fetch.py --issue 443 --issue 444    # and the others
python3 -I tests/regressions/run.py --bin target/bcm-<version> --issue 443 --issue 444
```

Read the text and the comments of every issue in one step (`gh issue view`), and
save their reproductions. Each must show its bug with the published version, whose
binary is kept: it is the "before" of every check from here on.

The alerts of the repository's "Security and quality" tab, when they are asked for
too, are one group more (`gh api 'repos/{owner}/{repo}/code-scanning/alerts?state=open'`).
GitHub closes them once the fix is on `master`, but the same CodeQL says here, in two
minutes, whether it will: the bundle of the version they name is in the releases of
`github/codeql-action`, and `tree` is a `git archive` of the branch.

```sh
codeql database create db --language=javascript --source-root=tree
codeql database analyze db --format=sarif-latest --output=alerts.sarif \
    codeql/javascript-queries:codeql-suites/javascript-code-scanning.qls
```

### 2. Group them by mechanism

The 15 were eight groups: six issues of `profile_page_performance`, two of a page
that is still coming, two of how Chrome is launched, and five alone. The code of a
group is read once, its issues are fixed at once, and they make one commit. The
second issue of a family ends the family (rule 13).

Leave for the end, alone, the one that changes what everything uses: #443 took 2 of
the 5.2 hours. Have an `explore` subagent map every place it touches from the start,
while you fix the others.

One issue may be a family by itself. #463 told of one click, said to be covered as a
breakpoint had paused the page; what it met was every input tool, at every moment at
which a page may stop. That one took nearly all of the 12 hours of 1 and 2 January. So
ask first what else the mechanism reaches, write that matrix before the first fix (each
tool, at each moment, on each browser), run it with the published version, and tell the
human how much it is before you go on.

### 3. Fix a group

- Read all its code in one step, write the failing tests and the fixes of all its
  issues, and only then build.
- Add its cells to the matrix of the family. In one run they must fail with the
  published version and pass with the fix:

  ```sh
  python3 -I tests/differential/run.py --bin target/bcm-<version> \
      --bin target/debug/browser-control-mcp "snap_matrix.py --only carousel"
  ```

- Run a cell alone, and after the others: what a failed one leaves (a pause, a button
  held) fails the next, or hides what it has.
- Run every matrix with a cell of the tool, not its family's alone: what the bug left out
  of a reply is seen there for the first time. Two cells had compared empty lists of
  elements until #467 was fixed, and hid a bug of their own, which only the whole e2e told.
- Measure what a browser does instead of guessing it, with a function for
  `tests/differential/probe.py`. Give it a limit of a minute. An order, or a time, is
  measured with 24 at once too: which of two messages of Chrome came first told whether
  the page got a click on an idle machine, and not on a loaded one (#463).
- What is asked of the page after an action is tried on one that leaves for a slow
  server, on one that something blocks as it loads, and on one left while it is paused.
- Try what is kept of a page on one that comes back: of its own site and of another,
  restored and loaded again, drawn anew, after a crash. #467 told of a page loaded 11
  times; one drawn anew, one gone back to from another site, and the one after a crash
  had their issues wrong too.
- A wait is tested at each moment at which what it waits for may come, the last one
  included, on tokio's paused clock (`outcome_as` in `webmcp/invoke_tool.rs`). Two fixes
  of #466 in a row lost an answer at one of them.
- Undo each part of the fix and see a test fail: some tests passed without what they were
  written for. `tests/undo.py` does it with the list of the parts that you write, in four
  copies of the tree at once: 120 parts in a quarter of an hour. What only a browser runs
  (a snippet) is undone in a build, for its cell to fail.

  ```sh
  python3 -I tests/undo.py parts.py --only "a part" --only "another"
  ```

- Go on to the next group. The docs, the gate and the commits come in step 4.

### 4. Close the groups together

One pass over `CHANGELOG.md` and `docs/BEHAVIOUR.md`, one `make check`, and one
commit for each group, with its reproductions. When several groups changed a file,
stage the hunks of each (`git diff -U0 <file>`, then
`git apply --cached --unidiff-zero`). Each commit must pass the gate by itself,
which is checked in the background, in a tree of its own:

```sh
git worktree add --detach target/wt HEAD
CARGO_TARGET_DIR=$PWD/target/wt-build git -C target/wt rebase --exec 'make check' master
git worktree remove --force target/wt; rm -rf target/wt-build
```

It stops at a commit that fails: amend that one there, and go on with
`GIT_EDITOR=true git -C target/wt rebase --continue`.

Then the group left for the end goes through steps 3 and 4.

### 5. Have it reviewed

- Two read-only reviewers at once, each with the commits, AGENTS.md and what to look
  for: one for the change that everything uses, one for the rest; or one for each
  browser, when the change is in both. What one finds in its browser, look for at once in
  the other: some of what the second round found in #463 was that.
- Reproduce a finding before you fix it, and give it its cell. Of the 15 of the
  first round one was wrong, and another, fixed without being measured, made
  `profile_page_performance` give wrong figures.
- Ask the same reviewers about what changed since, until a round finds nothing. The
  second found five defects and the third two; six of those seven were in the fixes
  of the round before. In #465 to #469 they found three each, four of them there.
- Read again what you fixed after the last round, before step 6: it had one more.
- A fix that tells two things apart by how they look is where a review finds most:
  three rounds in a row found in #460 what Firefox took for the server's and was the
  page's, or the other way round. What ended it was to ask for what tells them (the
  whole stack, which the page itself gives), not a fourth rule.
- Reading the code does not show what depends on timing. A probe that makes calls at
  random, on a page that throws all the time, found in two minutes what four rounds had
  not: a question that nobody answered held back every pause of the tab for 10 s.

### 6. Run it all, once

On the last commit, in the background, with nothing else running:

```sh
python3 -I tests/regressions/run.py --bin target/bcm-<version> --issue 443 --issue 444
make e2e            # 7 minutes
make regressions    # 3 minutes, the reproductions of the batch included
```

Explain a check that fails before you run anything else. Run it alone, many times at
once and with both binaries (`run.py --repeat 24 --bin ... --bin ...`): what fails as
often with the published version does not come from the batch.

### 7. Report

Give the before and after of each issue, the totals of the runs, what was found and
is not fixed, and what the human has to decide. Push, release and close issues only
when asked to (rule 11). Remove the binaries, trees and profiles you made.

## Where the time went

Minutes of each day, from the log of its session: every second is the model's, or of
the command it waited for.

| | 29 December | 30 December | 31 December |
|---|---|---|---|
| Issues | 4 | 15 | 15 |
| The model | 179 | 328 | 130 |
| Probes and reproductions | 280 | 147 | 22 |
| Matrices while fixing | 123 | 168 | 80 |
| Whole `make e2e` and `make regressions` | 41 | 126 | 43 |
| cargo, CI and the rest | 153 | 129 | 36 |
| **In all** | **776** | **898** | **311** |
| **For each issue** | **194** | **60** | **21** |

A third of what was saved from the 30th to the 31st is the model's own time (198 of
587 minutes): 489 steps instead of 1062, as each place was read once and 14 issues
were closed together. Most of the rest is checks that ran at once.

The figures are a guide, not a benchmark. The issues of each day were different, and
those of the 30th came in two batches with a release each (50 minutes went to CI).
The 31st released nothing, but it includes making the tools these steps use: the
checks that run at once, and `probe.py`. The model worked at the same effort (`max`)
on the three days; which version it was is not recorded.

## What can still be better

- 35 calls of more than a minute ran in the foreground, where the model does nothing
  but wait: 82 of the 311 minutes. Three of them, loops of a slow check that said
  nothing until their end, took 24.
- The whole e2e ran four times at the end, not once. The first failed as containers
  started and ended beside it (such checks now run again by themselves), and by a new
  cell that asked of Firefox what it does not promise. The second failed by a check
  that compared captures byte by byte. The third passed, but the last fix was only
  read again while it ran, and had a defect.
- The effort of the model is chosen by the human as the session starts. On 26
  December 12 issues, not as hard, took 3.4 hours at `high`.
