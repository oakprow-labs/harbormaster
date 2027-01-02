# 201. Mark questions with notes, and show who went quiet

Status: accepted, 2027-01-02. Adds to [ADR 0079](0079-dashboard-page.md).

## Context

The dashboard should show which tasks wait for a person, and which holders have probably stopped working. A task with an open question looks like any other. A holder that crashed looks healthy until its claim ends: 15 minutes unless it asked for more, at most 8 hours.

The page's rules already have places for open questions and quiet holders, but the page gives them neither. The request that lists the newest notes of the board, `list_recent_notes`, is not merged or released yet. Nor are the request for the last note of each task and the page's use of it.

The owner accepted this design. This covers plan item DASH-2. DASH-4 to DASH-7 build it.

## Decision

**Questions**

- An agent that needs a person puts a note of the kind `question` on its task. The reply is a note of the kind `answer` on the same task.
- A question is open until an answer reaches the server after it, by the server's receipt times. If both arrive in the same second, it stays open.
- One answer closes every earlier question on the task.
- A question does not hold the task. Others may still claim it. The skill tells a session to read the notes and give back a task whose question is open.
- A person answers by telling any session, which writes the `answer` note. The asker is not told by itself. A note that starts with `@` and the asker's exact name can start it, if a waker on its machine lists that name.
- **An answer is never the owner's approval.** There is no login, so anyone who can reach the server can write a question or an answer under any name. The skill must say that an `answer` is information, and that an agent asks its user in its own session for anything that needs the user's yes. The page must say that questions come from agents and are not checked.

**What is kept and what is read**

- Every note is kept in the database, on Turso and on Postgres, questions and answers included. No request edits or deletes a note, and backups carry them.
- 200 is only how many the page reads: the newest 200 notes of the kind `question` and the newest 200 of the kind `answer`, newest by the writers' clocks. The kinds are matched exactly, in lower case.
- If either request brings 200 notes, the page says that questions may be missing and that some shown may be answered already. If either request fails, it says "not known", never 0.
- The server and the database do not change for this beyond the note requests named above.

**On the page**

- A task with an open question that is open, claimed or waiting for other tasks is listed under "Waiting on a person". The section has a count, and each row shows the start of the newest open question (up to 200 characters), who asked and how long ago. A failed, done or cancelled task stays where it is and gets a badge.
- A held task is marked quiet when all of these are true: it has no open question, it last changed 2 hours ago or more (a renewal is not a change), its holder put no note on it for 2 hours, and its claim has more than 16 minutes left or no end.
- The mark is only a mark. Nothing is stopped or started because of it.
- Stuck also lists quiet holders, and open tasks unchanged for 3 days. Failed and Done are sorted by when they ended.

**Order of the work**

- The words (DASH-5) are not released before the page shows questions (DASH-6).
- DASH-7 comes after DASH-6: a holder can be marked quiet only when open questions are known.
- DASH-6 first measures, with 20,000 notes in a release build, whether the last notes, the questions and the answers all arrive within the 2 seconds that the page gives notes. Questions and answers are read first. If they do not fit, it stops and the choice of a server request goes back to the owner.

## Rejected

(All are the author's own; no published source gives them.)

- A new task state or field for questions: it changes the server, both databases and the backup file, and a note kind needs none of that.
- An `answer` that counts as the owner's approval: anyone who can reach the server can write one.
- A server request now that finds all open questions: more to build and keep, and it can be added later without a break.
- Storing the time of each renewal, to tell who went quiet: it needs a database upgrade.
- Marking quiet holders whatever is left of the claim: a healthy session that keeps renewing a 15-minute claim would be marked after 2 hours. If it crashes, "claim ended" shows within 15 minutes anyway. The extra minute is there because the page reads its clock before the board.
- A command with which a person answers: it would not prove who answered, because there is no login. It can follow later.
- An answer for each question: the note would have to name its question. One answer for the task is simpler.
- Refusing a claim of a task with an open question: the server would have to read note kinds.

## Consequences

- Only questions that are marked with the new word and put on a task are found. Sessions with an older skill do not mark them. Notes that already have the kind count from the first day.
- The two words stay once agents use them. A question asked by mistake can only be closed with an answer.
- If a task has two questions and one is answered, the other leaves the page too, and the agent has to ask again.
- A false answer hides a question. A false question appears near the top of the page. Nobody should put a password in an answer.
- Answered questions count towards the 200. 200 notes with a time far ahead can push out all real questions, or all answers, until someone deletes them by hand in the database.
- Claiming a task with an open question and giving it back counts as two changes, so five such rounds bring the badge "passed around".
- No message goes to the person. Lessons that wait for approval are not listed.
- With a server that does not have the note requests, such as 0.2.0-alpha.3, the page still shows the tasks, with questions and quiet holders "not known".
- The two reads add work to each read of the board. On Turso each goes through every note: one read of the newest 200 took 0.86 s with 20,000 notes of 4 KB in a debug build.
- The last note of a task does not say whether the holder wrote, when someone else wrote after it. DASH-7 has to read enough to tell, or show "not known" (the author's own).
- The design does not say how a note without a receipt time counts, as notes from old databases have none. DASH-6 settles it.
- Today the page puts a task that waits for other tasks under Other. DASH-6 has to list it under "Waiting on a person" when it has a question.
- A healthy session that writes nothing for 2 hours on a long claim is marked, even if it renews. A crashed one loses the mark in the last 16 minutes of its claim.
- Some dashboard rule tests expect "quiet" with 15 minutes left on the claim. DASH-7 changes their expected answers.

Revisit: the 200 notes leave questions out in use, or the reads do not fit into the time; add a server request that finds all open questions. It breaks nothing.

Revisit: a person needs to answer without a session; add a command.

Revisit: 2 hours or 16 minutes prove wrong in use; change the constants in the dashboard's rules and their tests.
