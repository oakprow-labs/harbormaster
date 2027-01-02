# 0072. The page reads the tasks into one shared copy, with limits

Status: proposed, 2026-12-23. Adds to [ADR 0070](0070-dashboard-listener.md) and uses the reply limit of [ADR 0064](0064-client-reply-limit.md).

## Context
The page must show every task. Several people may have it open, each page asks again by itself, and the server can be slow, gone or hold more than the page can. Nothing in `crates/dashboard` read from the server yet.

## Decision
`board::Board` holds one copy of the tasks for all viewers. `look()` gives that copy, or reads it again first. A read is one `list_tasks`.

| What | Limit | Past it |
|---|---|---|
| Age of the copy, from the end of the last read | 5 seconds | the next viewer who asks causes a read; nothing is read while nobody asks |
| Connecting | 5 seconds | "Cannot reach the board" |
| Whole read, with a second attempt | 10 seconds | "Cannot read the whole board: the server took too long" |
| Size of the reply | 16 MiB | "Cannot read the whole board: too large" |

- **Whoever asks during a read** waits for it and gets its result. A failure is shared for 5 seconds too, so a server in trouble is not asked by every viewer in turn.
- **After a failure** the view has the reason and the last whole copy, unchanged, with the time of its read. Three more reasons are a lost connection, an error from the server and an answer that is not a list of tasks. The words are fixed: no text from the server is in them.
- **The connection is kept** after a good read. If it has died by the next one, the same read asks once more on a new connection. This is safe because `list_tasks` changes nothing; the agent tools do not repeat a call for that reason ([ADR 0038](0038-mcp-reconnects.md)). Any other failure closes it, because replies carry no request id ([ADR 0034](0034-client-is-poisoned-by-an-interrupted-call.md)).
- **The time of the copy** is this machine's clock before the read, because the server does not send its own. Taken after the read, it could make a claim that was renewed meanwhile look ended.
- **Read-only:** the client is a private field of one type, `Reads`, whose only request is `list_tasks`.
- The program does not use this yet: it still serves an empty page.

## Rejected
- Counting the age from the start of the read: when a read takes longer than 5 seconds, each waiting viewer would start another one.
- Reading on a timer: it loads the server when nobody is looking.
- A read for each viewer: 32 of them could ask for 32 copies at once.
- A new connection for every read. It is simpler, as nothing would have to be repeated, but opens one every 5 seconds for as long as a page is open.
- Showing the server's own error text, for now. The reason already says that the server has the problem, not the page.

## Consequences
- A read near the limit costs memory and time. Measured on Linux with a release build and replies of 16 MiB:

  | Reply | Peak memory | Time |
  |---|---|---|
  | 78,000 ordinary tasks | 142 MiB | up to 0.2 s |
  | 220,000 tasks with empty fields | 232 MiB | 0.2 s |
  | not tasks, but 2 million tiny objects | 1.4 GiB | 0.6 s |

  The page answers nobody during most of that time. The last kind does not come from a harbormaster server, whatever its tasks say: only another program at that address could send it.
- The limit protects the page, not the server, which still builds the whole reply. A board over the limit stays unreadable: no request deletes a task or shortens a title.
- With a server that hangs, a viewer waits up to 10 seconds although there is an older copy, and holds one of the 32 places meanwhile.

Revisit:
- If those waits are a nuisance, give the older copy at once and read behind it. The change is in `Board::look`.
- If the server's error text is missed, show it through `Html::text`, which makes it safe. `Trouble::Refused` would carry it.
- If 1.4 GiB for a wrong answer matters, the client could read a reply straight into tasks, without a general JSON value in between.
- When a read needs more than one request, they must share the 16 MiB. The client does not say how long a reply was, so it would have to.

Edit (2026-12-30): a read is now two requests, `list_tasks` and then `list_recent_notes` for the newest 200 notes ([ADR 9003](9003-the-dashboard-takes-last-notes-from-the-newest-200.md)). They share the 10 seconds, but each reply may be 16 MiB. `Reads` sends these two and no other.

Edit (2026-12-31): the second request of a read is now `list_last_notes`, and `list_recent_notes` follows only if the server does not know it ([ADR 9004](9004-the-last-note-of-each-task.md)). `Reads` sends these three and no other.
