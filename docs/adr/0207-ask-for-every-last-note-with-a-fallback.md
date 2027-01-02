# 207. The dashboard asks for the last note of every task

Status: proposed, 2027-01-02.

## Context
The store can list the last note of each task ([ADR 0206](0206-the-last-note-of-each-task.md)), but nothing outside it could ask. The dashboard still looked only at the newest 200 notes of the board.

## Decision
The server and the client get `list_last_notes`. The dashboard asks for it. If the server says it does not know the request, the dashboard asks for the newest 200 notes as before, within the same 2 seconds.

## Rejected
Asking only for `list_last_notes`: with an older server the whole column would say "not known".

## Consequences
Every task shows its last note. With an older server each read sends one request more.

Revisit: if no server without `list_last_notes` is in use; remove the second request and the text "none in the newest 200 notes" from the dashboard. Cheap to do.
