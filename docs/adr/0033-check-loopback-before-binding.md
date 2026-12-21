# 0033. Check the address is loopback before binding

Status: accepted, 2026-12-21

## Context
Loopback-only binding is the server's only access control (ADR 0008). `Server::bind` bound first and checked the bound address afterwards, so `0.0.0.0:7878` listened on every interface for a moment before the listener was dropped, and no test refused a wildcard or other non-loopback address. Found in the 0.1.0 review.

## Decision
`bind` resolves the address text first and refuses with `Error::Config` unless every resolved address is loopback; only then does it bind. `localhost` still works, as do `127.0.0.1` and `[::1]`. Tests cover `0.0.0.0`, `[::]` and the accepted forms.

## Rejected
- Keeping the check after the bind: the interface is exposed in between.
- Accepting a name when only one of its addresses is loopback: one non-loopback answer is enough to expose the port.

Edit (2026-12-21): `Server::bind` is unchanged. A private mesh address with a peer allowlist is now possible through `Server::bind_with`; see ADR 0042, which revises the loopback-only rule.
