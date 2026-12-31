# 0167. A client can limit connecting and each call

Status: proposed, 2026-12-30. Reverses part of ADR 0055 and adds to ADR 0034.

## Context
`harbormaster-client` waited for a connection and for every reply with no limit of its own, so a frozen peer held a caller forever unless the caller wrapped each future. Callers that use the crate directly had to repeat that work, and a timeout they wrapped around a call left the client poisoned with only `Error::Interrupted` to explain what had happened.

## Decision
- `Client::connect_with_limit(addr, Option<Duration>)` bounds connecting; `Client::connect` is the same with `None`. `Client::set_call_limit(Option<Duration>)` bounds each call from writing its request until reading its reply; `None`, the default, is no limit.
- A limit that runs out gives `Error::TimedOut { limit, may_have_changed }`. For connecting, `may_have_changed` is false because nothing was sent. For a call, it is true because the request was sent and a change may have happened.
- A timed-out call leaves the client unusable, as in ADR 0034: its reply may still arrive and must not be read as the answer to another request. The next call returns `Error::Interrupted`; connect again.

## Rejected
- A default limit. It would change how existing callers behave, as ADR 0064 also decided for the reply limit.
- A separate error variant for each kind of timeout. One variant with `may_have_changed` carries the fact callers need without two shapes to match.
- Reconnecting inside the client. The caller must see that a write may have gone through and decide whether to repeat it.

## Consequences
- A caller can bound both connection and call without wrapping futures, and still sees whether a timed-out call may have changed the board.
- The limits are per connection setup and per call; a caller that wants a limit over several calls still adds that up itself.
- Tests in `crates/client/tests/wire.rs` use a server that stalls while accepting, while replying, and after a reply, and check the default, each-call reset, poisoning and both timeout messages.
