# Plan

The current list of work, one item per step. People pick from it, and a later import command turns it into board tasks. The [roadmap](roadmap.md) keeps the order of the releases and the reasons; this file keeps the steps. The order comes from [ADR 0054](adr/0054-release-order.md). The older [plan to 0.2.0-alpha.1](plan-0.2.0-alpha.1.md) and [plan to 0.1.0](plan-0.1.0.md) stay as records.

**Picking the next item.** Take the first item, from the top, that is not ticked, has every item it depends on ticked, and that nobody is working on already (look at the open pull requests and the branches). An item that starts with "Decide" ends in a written decision, which the owner accepts where it is the owner's to make.

**Ticking.** The pull request that finishes an item ticks its box. Ticking needs no one's OK. Adding, removing or rewording an item needs the owner's OK.

**IDs.** An ID is an area word, a dash and a number, such as `LINK-3`. A new item takes the next number never used in its area. An ID is not changed or used again. A new area gets a new word of two or more letters.

## 0.2.0-alpha.3

No date. The rest of the one-machine features, then the runs and the release.

### A limit on workers per repository

- [x] **LIMIT-1. Keep a limit for each repository.**
  The store keeps how many tasks of a repository may be claimed at once, and backup files carry it.
  Done in #129 ([ADR 0129](adr/0129-table-of-repo-limits-in-schema-3.md)).
  _Depends on: nothing._

- [x] **LIMIT-2. Refuse a claim over the limit.**
  A claim or takeover in a full repository is refused as `repo_full`, also when many arrive at once.
  Done in #130 ([ADR 0066](adr/0066-a-repo-can-limit-its-claims.md)).
  _Depends on: LIMIT-1._

- [x] **LIMIT-3. Set and list the limits.**
  The server gets requests to set a limit and to list repositories, and the program gets the commands
  `set-repo-limit` and `list-repos`. The skill says not to change a limit.
  Done when tests run both commands against a real server on Turso, MVCC and Postgres.
  _Depends on: LIMIT-2._

- [x] **LIMIT-4. Hint at a repository name that may be a mistake.**
  Proposed. When a new task names a repository that is new beside others, the reply says so, in the
  client library and the MCP tool too. The task is still made.
  Done when tests show the hint for a new name and none for a known one.
  _Depends on: LIMIT-3._

### A task for someone

- [x] **ASSIGN-1. Keep a task for the one it is addressed to.**
  A claim by anyone else is refused as `not_for_you`, and the store can change whom a task is for.
  Done in #120 ([ADR 0065](adr/0065-a-task-for-someone-is-kept-for-them.md)).
  _Depends on: nothing._

- [x] **ASSIGN-2. Assign a task over the wire.**
  The request `assign_task` in the server and the client library.
  Done when tests show that it works on an open task and on an ended claim, and changes nothing otherwise.
  _Depends on: ASSIGN-1._

- [x] **ASSIGN-3. Assign a task from an agent.**
  An MCP tool that assigns a task, and the skill says when to use it.
  Done when tests run the tool against a server and the skill names it.
  _Depends on: ASSIGN-2._

### Links between tasks

A task can wait for other tasks. The design is proposed and not yet accepted.

- [x] **LINK-1. Keep which tasks a task waits for.**
  A new table in both databases. An open task that waits is reported as `waiting`, and snapshots and
  backup files carry the links.
  Done when an older database upgrades with every row kept and links survive a backup and restore.
  _Depends on: LIMIT-1._

- [x] **LINK-2. Make and remove links in the store.**
  A new task can name its blockers, which must exist, so no circle can form. A link can be removed.
  Done when tests cover each refusal, and a task and its links are written together or not at all.
  _Depends on: LINK-1._

- [x] **LINK-3. Refuse to claim a task that waits.**
  A claim or takeover is refused as `waiting` until every blocker is `done`.
  Done when tests cover each state of a blocker, and claims that race with a blocker that ends.
  _Depends on: LINK-2._

- [x] **LINK-4. Links over the wire.**
  The server and the client library make a task with blockers, remove a link and show the blockers.
  Done when tests show both, and what an older server or client does.
  _Depends on: LINK-3._

- [x] **LINK-5. Links for agents.**
  The MCP tools make, show and remove links, and the skill says how to order tasks.
  Done when a test runs a task with two blockers through the tools against a real server.
  _Depends on: LINK-4._

### Cancel and reopen a task

The [roadmap](roadmap.md) does not list this yet. Without it a failed task holds up everything that waits for it.

- [x] **CANCEL-1. Cancel a task in the store.**
  A new final state `cancelled`, for a task that nobody holds. Tasks that wait for it go on waiting.
  Done when tests cover open, waiting, addressed and expired tasks, and a live claim is refused.
  _Depends on: LINK-3._

- [x] **CANCEL-2. Reopen a failed or cancelled task in the store.**
  The task is open again with its links, brief and notes, and how it ended is kept, also in backup files.
  A task that is `done` stays done.
  Done when the old holder cannot finish a reopened task, and the record survives a backup and restore.
  _Depends on: CANCEL-1._

- [x] **CANCEL-3. Cancel and reopen over the wire and for agents.**
  The server, the client library, the MCP tools and the skill.
  Done when a test reopens the failed first task of a chain and the rest follows, its links unchanged.
  _Depends on: CANCEL-2, LINK-5._

### Runs and release

- [x] **RUN-1. Do the runs before 0.2.0-alpha.3.**
  On a build with all the features of this release: a 12-hour load run on every database, as for
  0.2.0-alpha.2, three days of one server without a restart, and a run with a much bigger board. The
  [0.2.0-alpha.2 notes](release-0.2.0-alpha.2.md#runs-before-the-release) say what its runs did not show.
  What fails is fixed and run again.
  Done when each has passed and its result is written for the release notes.
  _Depends on: LIMIT-4, ASSIGN-3, CANCEL-3._

- [x] **REL-1. Release 0.2.0-alpha.3.**
  Versions, exact pins, changelog, release notes with what an upgrade changes, and the progress page,
  as in [RELEASING.md](RELEASING.md). The owner pushes the tag and approves the publish.
  It does not wait for the ready-made programs or for importing a plan.
  Done when the four crates are on crates.io at this version.
  _Depends on: RUN-1._

## Importing a plan

The release 0.2.0-alpha.3 does not wait for it. The reader can be built before that release, but both steps are merged after it.

- [x] **IMPORT-1. Read a plan file.**
  A reader for the format of this file: ID, title, text, done or not, and what each item depends on.
  It never guesses: a line it cannot read, a repeated or unknown ID and a circle are reported with the line.
  It can be built now and is merged after REL-1.
  Done when tests read good and broken files, and it reads this file without a problem.
  _Depends on: nothing._

- [ ] **IMPORT-2. Put a plan on the board.**
  A client command that reads a plan from standard input and makes a task for each open item, with links
  to the items it depends on that are not ticked. On a second run, changed text becomes one note on the task.
  A new dependency, and an item that is ticked while its task is open, are reported and change nothing.
  Done when a test imports a plan twice and only the items that are ready can be claimed.
  _Depends on: IMPORT-1, REL-1._

## Ready-made programs on the GitHub release

A change to a CI workflow needs the owner's OK.

- [ ] **BIN-1. Programs for Linux x86-64.**
  The GitHub release carries `harbormaster` and `harbormaster-mcp`, with checksums and licence texts.
  They go with 0.2.0-alpha.3 if ready; the release does not wait.
  Done when programs downloaded from a release start and serve on a machine without Rust.
  _Depends on: nothing._

- [ ] **BIN-2. Programs for Linux on Arm.**
  The same for Arm, by 0.3.0.
  Done when a downloaded program starts and serves on Linux on Arm.
  _Depends on: BIN-1._

- [ ] **BIN-3. Programs for Windows.**
  The same for Windows, by 0.3.0. [ADR 0061](adr/0061-windows.md) left ready-made `.exe` files out;
  this item takes them up and adds an `Edit (date)` line to ADR 0061.
  Done when a downloaded program starts and serves on Windows.
  _Depends on: BIN-1._

- [ ] **BIN-4. Decide on signing for Mac programs.**
  No Mac programs until then. The owner decides whether and how they are signed.
  Done when the answer is written down.
  _Depends on: nothing._

- [ ] **BIN-5. Programs for Mac.**
  The same for Mac, signed or not as BIN-4 says.
  Done when a downloaded program starts and serves on a Mac.
  _Depends on: BIN-1, BIN-4._

## A second machine

The same build runs on a second machine, on Windows, with its own data, before anything connects.

- [ ] **BOX-1. Decide whether the second machine waits for 0.2.0-alpha.3.**
  Not decided ([roadmap](roadmap.md#release-order)).
  Done when the owner has answered. If it does wait, REL-1 is added to what BOX-2 depends on.
  _Depends on: nothing._

- [ ] **BOX-2. Run harbormaster on a second machine.**
  Follow [WINDOWS.md](WINDOWS.md) on a Windows PC, with its own data.
  Done when it was used there for a full working day, and what went wrong is fixed or written down.
  _Depends on: BOX-1._

## Before the shared server

- [ ] **GRAPH-1. Claim the next task that is ready.**
  Proposed ([GRAPH.md](GRAPH.md), part of phase G1), with no release. It gets its own ADR first.
  It comes before the shared server, because it is useful on one machine too: the owner decided this on 2027-01-02 ([ADR 0041](adr/0041-graph-layer-proposal.md)).
  Done when many workers that ask at once each get a different task that waits for nothing.
  _Depends on: LINK-3._

## 0.3.0

One server for the organisation on a cloud machine, a second machine connecting to it, and agents on both sharing one task list. No date.

- [ ] **SRV-1. Decide the token for each machine.**
  One token per machine is decided ([ADR 0054](adr/0054-release-order.md)). How it works is proposed in
  [ADR 0016](adr/0016-authentication-proposal.md) and not accepted yet: static, kept hashed, compared in
  constant time.
  Done when the owner has accepted a design, with what it changes on the wire.
  _Depends on: nothing._

- [ ] **SRV-2. A token for each machine.**
  The server, the client library and the MCP server use the token that SRV-1 chose.
  Done when tests show that a caller without a valid token changes and reads nothing.
  _Depends on: SRV-1._

- [ ] **SRV-3. One server that two machines share.**
  Deploy on a cloud machine from [RUNBOOK.md](RUNBOOK.md), with Postgres, over a private mesh with a
  peer allowlist, and connect the second machine.
  Done when agents on both claim from one task list, and the runbook matches what was done.
  _Depends on: SRV-2, BOX-2._

- [ ] **REL-2. Release 0.3.0.**
  As in [RELEASING.md](RELEASING.md). The ready-made programs for Linux on Arm and Windows are on it.
  Done when the crates and the programs are published.
  _Depends on: REL-1, SRV-3, BIN-2, BIN-3._

- [ ] **ORG-1. Design the separation of organisations.**
  Postgres row-level security keyed on the organisation, as a design only
  ([rollout](rollout.md), written alongside the Postgres work in phase 2).
  Done when the design is written down.
  _Depends on: BOX-2._

## Later

These are coarse on purpose. The milestones from 0.5.0 to 1.0.0 (indexes, vector search, a C ABI, public-network listening, the API freeze) have no items yet: they stay in [roadmap.md](roadmap.md), where they are tentative.

- [ ] **AUTH-1. Decide the rest of authentication, for 0.4.0.**
  Proposed in [ADR 0016](adr/0016-authentication-proposal.md): checking tokens from an outside issuer.
  What each caller may do is not decided.
  Done when a design is accepted and its steps are added here.
  _Depends on: SRV-2._

- [ ] **GRAPH-2. Decide the rest of the graph layer and several organisations.**
  Proposed, not scheduled: phases G2 to G5 of [GRAPH.md](GRAPH.md) and phase 3 of the
  [rollout](rollout.md). The scope is decided when one organisation uses several machines.
  Done when the owner has set the scope and its steps are added here.
  _Depends on: REL-2, ORG-1._

- [ ] **STABLE-1. Decide what 1.0.0-alpha locks.**
  It comes when the formats are ready to be locked. Not decided: which formats and rules, and where it
  falls against the 0.4.0 to 0.9.0 milestones.
  Done when the owner has decided.
  _Depends on: nothing._

## No release set

- [ ] **MCP-1. Try the MCP server with Claude Code and one other harness.**
  The [roadmap](roadmap.md) says it still needs this.
  Done when a session of each has claimed and finished a task, and the result is written down.
  _Depends on: nothing._

- [ ] **MCP-2. Short lists for agents.**
  `task_list` and `note_search` give one page: 50 entries unless asked otherwise, 200 at most, newest notes first, finished tasks only when asked for; the reply says how many entries are left out and how to get the next page. So `note_search`'s reply changes from a bare list to an object, and `task_list` keeps its `tasks` list and gains these two, as its own ADR will set out.
  Done when tests show a page at and over each limit, newest notes first, the count of left-out entries, the next page reached from a reply, and finished tasks only when asked for.
  _Depends on: GRAPH-1._

- [ ] **MCP-3. Send a note again safely.**
  `note_add` takes an id of the caller's choice, so that repeating a call after a lost reply does not store the note twice; an id that belongs to another note is refused. It gets its own ADR first.
  Done when a test sends the same note twice and finds it once, and another note under that id is refused.
  _Depends on: MCP-2._

- [ ] **MCP-4. Say at a claim how often the task failed before.**
  The number only, never the texts, and a claim still stands if the number cannot be read; it gets its own ADR first. It needs the records of failed work with their texts, which are not merged yet (the record a reopen keeps is a different one).
  Done when tests show the number at a claim of a task that failed before, whose reply holds no failure text, and a claim that stands when the number cannot be read.
  _Depends on: MCP-3._

- [x] **DASH-1. Show the last notes and times of change on the dashboard.**
  Each task on the page shows what was last written on it, and its times of change, which the server
  already sends.
  Done when page tests cover a task with notes and one without, and the times.
  _Depends on: nothing._

- [x] **DASH-2. Decide how the dashboard shows who needs attention.**
  Tasks that wait for a person, and holders who went quiet. Not decided: how the board knows either.
  Done when a design is accepted and its steps are added here.
  _Depends on: nothing._

- [ ] **DASH-3. Check the dashboard in a real browser.**
  Its pages have only been fetched and compared as text.
  Done when the pages have been looked at in a browser and what was wrong is fixed or written down.
  _Depends on: nothing._

- [ ] **DASH-4. Show old tasks under Stuck.**
  A task that is open and unchanged for 3 days is shown there. Failed and done tasks are sorted by when they ended.
  Done when page tests show an open task just under and at 3 days, and failed and done tasks in the order they ended.
  _Depends on: nothing._

- [ ] **DASH-5. Give questions their words.**
  The skill and the description of `note_add` say what an agent writes when it needs a person. It is not released before DASH-6.
  Done when a test finds the same words for a question in the skill and in the description of `note_add`.
  _Depends on: DASH-2, MCP-4._

- [ ] **DASH-6. Show tasks that wait for a person at the top of the page.**
  Tasks that wait for a person are listed at the top of the page.
  Done when page tests show a task that waits for a person at the top, and one that does not wait is not shown there.
  _Depends on: DASH-2, DASH-4, DASH-5._

- [ ] **DASH-7. Mark a holder who wrote nothing for 2 hours.**
  A holder whose task had neither a change nor a note from them for 2 hours is marked on the page, unless the task waits for a person.
  Done when page tests show a holder marked at 2 hours without a change or a note, and not marked just under or with an open question.
  _Depends on: DASH-2, DASH-4, DASH-6._

- [ ] **CMD-1. Commands for a person.**
  List tasks, show one with its notes, and free a claim of the person's own machine or one whose time has run out; a claim that another machine still holds cannot be freed. Every command sends the machine's token once there are tokens, and the details come in its own ADR first.
  Done when tests run each command against a real server, freeing another machine's live claim is refused, and each command sends the token.
  _Depends on: SRV-2._

- [ ] **HEALTH-1. Check in on a task with a line of progress.**
  `task_renew` takes a short line of progress and keeps it as a note on the task, and the skill says when to check in and what to do when a claim is lost. The new argument and the kind of note get their own ADR first.
  Done when tests show a renewal with its note, a reply that says when only the renewal was stored, and neither after the claim has ended; and the skill says to go on with a task held under your own name at your own version whose end has not passed, to claim it again if it ended and nobody took it, and to leave any other with a note.
  _Depends on: nothing._

- [ ] **HEALTH-2. Remind an agent of its check-in.**
  Replies of the MCP server say when a claim made through it is about to end or has ended, but only after it has read the task again. The new field, and whose clock decides, get their own ADR first.
  Done when tests show no reminder with 5 minutes left and one just under it, whatever the claim's length; other words once it has ended; and none after a renewal by the waker or when the task cannot be read.
  _Depends on: HEALTH-1._

- [ ] **HEALTH-3. Say whether an agent of the waker is working.**
  The waker looks once a minute at its agent's output, open tool calls and processes, which it follows by parent and not by group alone, and at the claims, renewals and notes that the agent makes itself, and `status` says `working`, `quiet` or `not known`, never what was printed. The words and the signs get their own ADR first.
  Done when tests on Linux and macOS show each sign alone as `working`, a busy child in another group and session too; a tool call without a result as a sign for its first hour and not after; `quiet` after 15 looks without a sign and not after 14; and `not known` after a missed look and for a run of an earlier waker.
  _Depends on: nothing._

- [ ] **HEALTH-4. Keep the claim of a busy agent.**
  While its agent is working, the waker renews the claims that the agent made in this run, never past the run's time limit, and notes on the task when it starts and stops. The kind of note, the name on it, and the waker's right to renew for the sessions it started get their own ADR first.
  Done when tests show a claim that outlives a long command that uses CPU and prints nothing, and an open tool call that only waits, for its first hour; no renewal for an agent that is not known, past the time limit, or for a task that someone else took; and the waker's own renewal not counted as a sign. Until HEALTH-5, the keeping stops when the agent goes quiet.
  _Depends on: HEALTH-1, HEALTH-3._

- [ ] **HEALTH-5. Ask a quiet agent, then flag it.**
  The waker asks a quiet agent once, with a note on its task that starts nobody, and keeps the claim while the question is open; after 30 minutes without a sign it flags the agent and lets the claim run out. Silence neither stops nor restarts the agent. The notes' words, and what happens after 10 in a run, get their own ADR first.
  Done when tests show one question for each silence, a claim that is live through the whole window and not renewed after the flag, a flag at 30 minutes and not just under, and a question closed or a flag lifted by a new sign; after the claim has ended, the flag stays on a task that nobody took until the run is over, which the next waker notes if this one was killed, and nothing more is written on one that someone else has.
  _Depends on: HEALTH-4._

- [ ] **HEALTH-6. Show check-ins and health on the dashboard.**
  A held task shows its last check-in and, apart from it, the waker's newest word on that claim, with its time. The page says that these notes are not checked.
  Done when page tests show each alone and both together; a flag with its age, still shown after the claim has ended but not once it is lifted, the run is over or someone else has the task; the waker's notes not listed as questions for a person, and the 2-hour mark kept; and "not known" when the notes cannot be read.
  _Depends on: HEALTH-5, DASH-7._

- [ ] **HEALTH-7. Set the length of a claim with the task.**
  Whoever makes a task can say how long a claim on it lasts; the agent hears it when it claims and can ask for another length, up to 8 hours. The new field and column get their own ADR first.
  Done when tests on both databases show the task's length used unless the agent names its own, a length over 8 hours refused, and the field kept through an upgrade, a backup and a restore.
  _Depends on: HEALTH-1._

- [ ] **HEALTH-8. Keep the logs of the last three runs.**
  The waker keeps the `output-….log` files of a session's last three runs on its machine, not only the last. Streams are kept by their own rules, as today.
  Done when tests show three logs after four runs, the oldest gone, the newest under the name it has today, and each readable by the waker's user only.
  _Depends on: nothing._
