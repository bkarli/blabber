# blabber-root capacity (rough, incomplete)

Status: measurement stopped early on request (2026-12-17). The numbers below
are a first look, not a sizing guarantee. The harness is
`blabber-root/tests/relay_capacity.rs` (ignored by default):

```bash
env -u LD_LIBRARY_PATH nix develop -c \
  cargo test -p blabber-root --release --test relay_capacity -- --ignored --nocapture
# CAP_MAX=50 stops after that many spaces; CAP_SPACES_PER_MEMBER=N spreads spaces over member nodes
```

It runs the real `blabber-root` binary as its own process and reads that
process's `/proc` counters. Each test space has 3 rooms + 1 call room, so the
relay replicates 9 docs per space (2 + 2 per room + 1 per call room).
Machine: 16 CPUs, 30 GiB RAM, release build.

## Measured

| spaces | RSS MiB | threads | fds | confidence |
|---:|---:|---:|---:|---|
| 0 | 27 | 35 | 16 | high |
| 1 | 32-33 | 34-35 | 16 | high |
| ~10 | 56 | 34 | 15 | low: sampled before every space had finished joining |

- Fixed base cost: about 27 MiB. Threads and file descriptors don't grow with
  spaces (the tokio pool and one shared blob/doc store).
- Idle memory per space: roughly 3-5 MiB from the rows above (low confidence).

## Blocking finding: joins stall after ~23 spaces from one member peer

Twice in a row, with all spaces created by one member node, the relay
joined exactly 23 spaces (about 207 docs shared with that one peer). The 24th
join then hung without an error. Because config invites are attached one after
another under one lock (`NodeSpaceManager::attach`), that one hang blocks every
later attach and detach.

Likely cause, not yet proven: a limit per peer connection (concurrent doc
syncs or QUIC streams between the same two endpoints). The run that spreads
spaces over several member nodes was stopped before it finished, so it is
unknown whether the limit is per peer or global.

Follow-up briefs:
1. Find the stalled await in `Node::join_space_relay` (is it `docs.import` or
   the first sync?) and whether the limit is per peer.
2. Put a timeout on each attach in blabber-root so one stuck join can't block
   the rest.

## Extrapolated (back of the envelope)

- If idle memory really is about 4 MiB per space, a 4 GB VPS fits several
  hundred spaces by RAM. The join stall above is the binding limit today, not RAM.
- Disk is all ciphertext and grows with what members send. Media dominates:
  20 MB per space per day is about 7 GB per space per year, so an 80 GB disk
  holds roughly 10 such space-years unless old blobs are pruned.
- CPU: idle was about 0.03 s of CPU for 10 spaces over the settle time; text
  relaying is cheap. Not measured under load.

Recommended default `max_spaces` for now: 20, below the observed stall,
until follow-up 1 is resolved.
