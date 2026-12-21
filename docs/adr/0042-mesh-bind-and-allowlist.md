# 0042. Optional private-mesh listening with a peer allowlist

Status: accepted, 2026-12-21 (revises ADR 0008 and ADR 0033)

## Context
ADR 0008 and 0033 made loopback the only place the server can listen. GP's direction for sharing state across machines (2026-12-21): the server runs wherever suits (for us a VPS), the other machines connect over a private WireGuard mesh (NetBird planned, Headscale an alternative), each organisation has its own server and database for now, and per-machine tokens come later as defence in depth. An SSH tunnel is fine until the mesh exists, and needs no change.

## Decision
- Loopback stays the default and `Server::bind` is unchanged.
- `Server::bind_with(addr, queue, Access)` also accepts a private non-loopback address (10/8, 172.16/12, 192.168/16, 100.64/10 which mesh VPNs use, fc00::/7, fe80::/10), but only with a non-empty allowlist of CIDR ranges. Each peer is checked on accept and dropped if outside the list. The check applies to loopback peers too once a list is set.
- Wildcard (`0.0.0.0`, `::`) and public addresses are always refused, and so is an allowlist range that reaches public address space. The address is checked before anything is bound (ADR 0033).
- The binary reads the list from `HARBORMASTER_ALLOW` (comma-separated CIDRs). Unset keeps today's behaviour.

## Why the source address counts as an identity here
On a WireGuard mesh a peer's source address is bound to its key (cryptokey routing): another machine cannot send packets from a mesh address it does not hold the key for. So the allowlist, or in practice a list of single-machine `/32` entries, names machines.

## Rejected
- Binding any address with no list: a mistyped `0.0.0.0` would expose an unauthenticated port.
- Allowing public addresses behind the allowlist: spoofing and scanning make an address list a weak gate on the open internet. A public listener waits for TLS and authentication (roadmap 0.8.0).
- Reading peer identity from the mesh product (NetBird or Headscale API) now: see the proposal below.

## Proposals (not built)
- Mesh identity integration: generate the allowlist from the mesh's own peer and group list (NetBird groups, Headscale ACL tags), so adding a machine to the mesh group admits it without editing harbormaster's config. Worth doing once the mesh runs and there are more than a few machines; it adds a dependency on the product's API, so keep the static list as the fallback.
- Per-machine tokens on top of the mesh (ADR 0016's static bearer tokens), so that a compromised machine on the mesh cannot use another organisation's server and each call names its machine. A protocol change; its own ADR and PR, GP's call.

## Limits
There is no authentication in this change: any process on an allowed machine can connect, and traffic is encrypted only by the mesh. Use it only on a mesh whose members you trust, one organisation per server.

Revisit: if tokens or TLS land, the allowlist becomes a second layer; the change is in `Server::bind_with`.
