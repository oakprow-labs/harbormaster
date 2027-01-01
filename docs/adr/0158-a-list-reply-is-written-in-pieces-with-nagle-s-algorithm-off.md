# 158. A list reply is written in pieces, with Nagle's algorithm off

Status: accepted, 2026-12-29. Adds to [ADR 0089](0089-long-reads-on-their-own-threads.md), which has an Edit paragraph with the details and the measurements.

## Context

The server built a whole list reply as one line beside the rows before it wrote the first byte. Sending it in several writes, which ADR 0089 had rejected, can add about 40 ms when a small write waits for the client's acknowledgement.

## Decision

- A list or search reply is written in pieces of about 64 KiB as it is made. The bytes on the wire do not change.
- The rows are kept until the reply is written.
- Every accepted connection has `TCP_NODELAY` set. A failure to set it is logged and the connection is served.

## Rejected

- One write of the whole line, as before: it needs the reply as one more copy of the list. The author's own.
- Several writes with Nagle's algorithm left on: replies were delayed by about 40 ms in some runs.
- Setting `TCP_NODELAY` only for list replies: the option would have to be switched on and off around them. The author's own.

## Consequences

- A client can receive the start of a list before the server has made the rest.
- Memory for a list is still not bounded: its rows stay until the reply is written.
- A connection may send more small packets.
- The delay was measured on Linux over loopback with Turso only.

Revisit: if the memory of a long list matters, the rows can be freed as they are written, or read in pieces from the store; the first is a change in `write_list` and `send`, the second in the store as well. If small packets matter, set the option only where a reply goes out in several writes.
