# 9011. A claim shows the lessons that a person has approved by a line in a file

Status: proposed, 2026-12-31. Adds to [ADR 9007](9007-failure-memory.md) and [ADR 9010](9010-send-failure-events-and-lessons.md).

## Context
Agents can propose lessons, but nobody is shown them. A lesson carries text from one agent to
every later one in the repo, so somebody has to judge it first. The server has no login: a
request to approve could come from the agent that wrote the lesson.

## Decision
- **Approval:** a lesson is shown only while the file that `HARBORMASTER_LESSONS` names has it on
  a line. A person on the server's machine writes the file. No request reads or changes it, and
  without the variable no lesson is shown.
- **A line is the lesson itself**, as JSON with the six fields that its writer chose: `id`,
  `failure`, `repo`, `paths`, `text` and `test`. If one differs, the line approves nothing. So the
  person has read all that a session will be shown, and nothing can be put behind the line later.
- **The command** `harbormaster approve-lesson <address> <id>` prints the line and changes nothing.
  Characters that a terminal hides or that turn text round are written as `\u` and a number.
- **Reading:** the server reads the file for each request, on a thread where it holds nobody up. A
  line that is not whole JSON approves nothing and leaves the others alone, so a file that is being
  written shows too little, never too much. A file that is missing, over 1 MiB, not a regular file
  or, on Unix, open for everyone to write is not used at all. The server says why on stderr, and to
  the client only that it cannot use the file.
- **Requests:** `show_lessons` takes a `repo` and gives the first 3 lessons of it in the order of
  the file, each once, without parked ones. It counts each as shown before it replies. `get_lesson`
  gives one lesson by id. Both refuse a field they do not know (ADR 0076).
- **At a claim:** `harbormaster-mcp` asks after the claim stands, in the 5 seconds that counting the
  notes has too. The lessons are in `lessons`, behind words that say that other agents wrote them
  and that they are information. If there are none, or no answer, the reply has no `lessons`.
- A lesson gives no permission and turns off no check.

## Rejected
- A request or a tool to approve: any agent could approve its own lesson.
- The id and a hash of the text in the file: the person would approve letters and digits without
  seeing the text, and `test`, `paths` and `failure`, which are free text too, would not be covered.
  SHA-256 also needs `sha2` as a new direct dependency. The short hash that the waker has would not
  do, since somebody can make two texts with the same one.
- The `state` of the lesson as the approval: it is in the database, which every client can write to
  through the server, and in backups, which would carry an approval to another board.
- `harbormaster-mcp` reading the file: it runs beside the agent, not beside the server.
- The lessons in the order of their ids: the writers choose those, so they would choose which 3 are
  shown.
- `paths` and `limit` in `show_lessons`: a task has no paths, and nobody needs more than 3 yet. Both
  can be added.
- A `lessons` that is null when they could not be read, as `notes` is: there is nothing that the
  session could do about it.
- Lessons in the server's own reply to a claim: a claim would wait for the file and for the counts.

## Consequences
- Who can write the file, or its directory, can approve. If the agents run as the same user as the
  person, the file keeps nobody out; it has to belong to a user that no agent runs as. The server
  checks only that not everybody can write it. On Windows it does not check who may write it, and
  elsewhere not whether a group may, or who may write the directory.
- A claim of a task with a repo takes one more request, and up to 3 counts that are written to the
  database. On Turso, measured on one machine with a debug build, that request takes about 13 ms
  with 3 lessons, and 20 ms if the file is as long as it may be. Lines of lessons that are gone
  each cost a look into the database. The claim itself is as fast as before.
- Anyone can send `show_lessons` and so raise the counts, as they can write anything else.
- An approved lesson can still be wrong or harmful. The approval is only as good as the reading.
- Whoever claims without `harbormaster-mcp` has to ask for the lessons and mark them.
- Whoever has more than 3 lessons for a repo sees only the first 3 of the file.

Revisit: when a login says who sends a request, an approval could be a request of a person; and when
tasks name paths, choose the lessons by them.

Edit (2026-12-31): a line has exactly the six fields. One with a further field, such as `state`, or without `test` approves nothing, also if the lesson names no test. Before, both approved the lesson.

Edit (2027-01-02): three things that a hunt for faults found. A line is a JSON object: an array of the six values in their order approved the lesson too, and now approves nothing. The server checks the file that it has opened, no longer its name first, so a file that is put in place in between is checked as well. And "never too much" holds for a file that grows at its end or is replaced by `mv`, but not for one that is written over in place: a reading in that moment can join the start of an old line to the end of a new one. That approves a lesson only if the joined line is exactly that lesson. Rejected: to read the file twice and refuse it if the two differ, because a writer that pauses half way gives the same wrong line both times. USAGE.md says how to change the file instead.
