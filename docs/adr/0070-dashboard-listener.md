# 0070. The view-only page is a program of its own, with a small HTTP listener

Status: proposed, 2026-12-23; it is the first web listener here and needs the owner's approval.

## Context
A person should be able to see in a browser what the agents are doing. The server hangs up on web requests on purpose ([ADR 0053](0053-close-after-a-line-that-is-not-json.md)). `crates/dashboard` already read requests, wrote safe HTML and sorted tasks, but nothing listened.

## Decision
- **A separate program**, `harbormaster-dashboard <server ip:port> <listen ip:port>`. A fault in the page cannot stop a claim.
- **Addresses only**, no names, so DNS cannot change where it listens or what it reads.
- **Loopback only.** Any other address is refused before it is bound, as in [ADR 0033](0033-check-loopback-before-binding.md).
- **Our own HTTP on tokio:** three paths, `GET` and `HEAD`, one reply, then close. No JavaScript and no new dependency.
- **The page is empty and the server is not contacted** for now. The first address is checked and not used.

Limits:

| What | Limit | Past it |
|---|---|---|
| Request head | 8 KiB | 431 |
| Time to send it, from when the connection gets its place | 5 seconds | 408, or no reply if nothing was sent |
| Connections at once | 32 | the next one waits for a place |
| Time in which the reader takes none of the reply | 10 seconds | the connection is dropped |
| Whole reply | 5 minutes | the connection is dropped |

- **No reply to a connection that sent nothing.** Browsers open connections in advance, and a 408 there answers no request; HAProxy has [an option](https://docs.haproxy.org/2.8/configuration.html#option%20http-ignore-probes) for the same reason.
- **After the reply** the program ends its side, then reads and discards input for up to 1 second. An immediate close can lose the reply ([RFC 9112, section 9.6](https://www.rfc-editor.org/rfc/rfc9112#section-9.6)).
- **The send buffer is set to 64 KiB.** Linux reports room in a send buffer only when at least a third of it is free ([`sk_stream_is_writeable`](https://github.com/torvalds/linux/blob/v6.12/include/net/sock.h#L1368)), and the buffer grows to 4 MiB by default ([tcp(7)](https://man7.org/linux/man-pages/man7/tcp.7.html)). So a slow but steady reader, such as a slow tunnel, can look stopped. Measured on Linux with the 10 seconds shortened to 2: with the usual buffer a reader at 320 KB a second was dropped; with 64 KiB one at 80 KB a second was served and one at 40 was not. The same amounts in 10 seconds are 64, 16 and 8 KB a second. Not measured on Windows.

## Rejected
- A page inside the server: a fault there would reach the claims, and it would need the web requests that ADR 0053 closes on.
- `hyper` (MIT, already in `Cargo.lock` through other crates): more than three fixed paths need.
- A 503 for the connection over the limit: a page that refreshes itself would be replaced by an error, though a place is free seconds later.
- Asking the system how much of a reply is still unsent, in place of a small send buffer: more exact, but it needs `unsafe` code, which the workspace forbids, or a new dependency.

## Consequences
- Every user and program on the machine can open the page.
- 32 silent connections hold the page up for 5 seconds, and can do so again. Once the page is long, 32 slow readers can hold it up for 5 minutes. Only something on the same machine, or at the other end of a tunnel to it, can do either.
- A reader slower than about 16 KB a second can still look stopped. A reply of 20 MB needs about 70 KB a second to end within 5 minutes.
- A signal ends the program at once: it has nothing to save.

Revisit:
- `hyper`, once the page takes a form or a cookie. It would replace `http.rs` and `listener.rs`.
- A private address with a list of allowed peers, as the server has ([ADR 0042](0042-mesh-bind-and-allowlist.md)), if a tunnel is not enough. The check is in `Listener::bind`.
