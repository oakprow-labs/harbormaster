# 0064. A client can limit the size of a reply

Status: proposed, 2026-12-22. Adds to ADR 0034.

## Context
`harbormaster-client` reads a reply line of any length into memory. A caller with little memory, or one that does not trust what the server sends, had no way to bound it.

## Decision
- `Client::set_reply_limit(Option<usize>)`, `None` by default, so nothing changes for a caller that does not set it.
- The limit counts the bytes of one reply line without its newline. A reply exactly at the limit is read.
- Over it, the call returns `Error::ReplyTooLarge { limit }` without reading further. The rest of the line is unread, so the client is unusable, as in ADR 0034. The request was already sent, so a write may have been applied.

## Rejected
- A default limit. It would change what existing callers see, which ADR 0055 rejected for limits in this crate.
- Draining the rest of the reply to keep the connection. It costs unbounded time and traffic.
- A limit across several calls. The caller can add that up.

## Consequences
- The limit is on the client only: the server still builds the whole reply.
- Revisit: if callers need to keep the connection after a long reply, draining up to a second bound would be a change in `read_reply`.
