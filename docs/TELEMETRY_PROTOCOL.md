# Kilohertz Pinball UDP Telemetry Protocol, versions 1 and 2

Status: **normative**. This is the written copy of the protocol (v1 and the opt-in v2) plus
the rules Subphase 3.4 fixed for the implementation (`pin_core::telemetry`
for the wire format, `pin_audio::telemetry` for the encoder and sender).
A change to anything in sections 2–4 is a breaking contract change
(`contracts/CHANGE_REQUESTS.md`) and needs a new `version`.

## 1. Transport

- UDP. Default destination `127.0.0.1:35120`; the destination is
  configurable (host and port).
- One or more datagrams per sim tick that has changes (a tick with more
  than 180 entries is split, section 4 rule 5; a full state takes 5);
  **no datagram** for a tick without changes.
- All multi-byte fields are **little-endian**. `f32` is IEEE 754 binary32.
- The sim runs at 1000 ticks per second; `tick` counts from 0 at the start of
  the sim session.
- Delivery is best effort (UDP): datagrams may be lost or reordered by the
  network. Listeners resynchronise from the periodic full state (section 4).

## 2. Datagram layout

A datagram is a 16-byte header followed by `entry count` 8-byte entries; its
length is exactly `16 + 8 × entry count` bytes (at most 1456).

### 2.1 Header (16 bytes)

| Offset | Size | Field       | Value                                      |
|-------:|-----:|-------------|--------------------------------------------|
| 0      | 4    | magic       | ASCII `"PNTL"` (`50 4E 54 4C`)             |
| 4      | 1    | version     | `u8` = 1                                   |
| 5      | 1    | flags       | `u8`; bit 0 = full state; bits 1–7 are 0   |
| 6      | 2    | entry count | `u16`, 0..=180                             |
| 8      | 8    | tick        | `u64`, the sim tick the entries describe   |

### 2.2 Entry (8 bytes)

| Offset | Size | Field    | Value                                  |
|-------:|-----:|----------|----------------------------------------|
| 0      | 1    | kind     | `u8`, see 2.3                          |
| 1      | 1    | reserved | `u8`; senders write 0, receivers ignore |
| 2      | 2    | id       | `u16`                                  |
| 4      | 4    | value    | `f32`                                  |

### 2.3 Kinds

| Kind | Name           | id                         | value                          |
|-----:|----------------|----------------------------|--------------------------------|
| 0    | switch         | switch number (0..=255)    | 0 open, 1 closed               |
| 1    | coil           | coil number (0..=255)      | 0 off, 1 energised             |
| 2    | lamp           | lamp number (0..=255)      | intensity 0..=1                |
| 3    | GI             | GI string (0..=31)         | intensity 0..=1                |
| 4    | magnet         | magnet number (0..=31)     | power 0..=1                    |
| 5    | haptic impulse | haptic source (section 5)  | strength 0..=1                 |

Kinds 0–4 are **states**: an entry says "from this tick on, element `id`
has `value`". Kind 5 is an **event**: an impulse that happened on this tick
(it has no persistent state).

Values are normalised by the sender: switches and coils are exactly 0.0 or
1.0; levels are clamped to `[0, 1]`, NaN and −0.0 are sent as +0.0.

## 3. Receiver rules

A receiver rejects (ignores) a datagram whose

- length is below 16 bytes,
- magic is not `"PNTL"`,
- version is not 1,
- entry count exceeds 180,
- length differs from `16 + 8 × entry count`, or
- any entry has a kind above 5.

The reference decoder (`pin_audio::telemetry::decode_datagram`, built on
`pin_core::telemetry::decode_datagram`) implements exactly these checks and
never panics on arbitrary bytes.

## 4. Sender rules

1. **Diff.** Each tick, the sender compares every element's normalised value
   with the previous tick's (bitwise) and emits one entry per element that
   changed.
2. **Impulses.** Every haptic impulse of the tick is emitted as a kind-5
   entry, at most 64 per tick (further impulses of that tick are dropped and
   counted by the sender).
3. **Order** within a tick: switches, coils, lamps, GI, magnets (each in
   ascending id), then impulses in the order they happened.
4. **Full state.** On table load, at the first tick of a session, whenever the
   tick goes backwards (a new session), and on every tick at least 1000 ticks
   (one second) after the previous full state, the sender emits **every**
   element — 256 switches, 256 coils, 256 lamps, 32 GI strings, 32 magnets
   (832 entries) — followed by that tick's impulses, and sets flags bit 0 on
   every datagram of that tick. A full state is sent even if nothing changed.
5. **Split.** A tick with more than 180 entries is sent as several datagrams
   with the same tick and flags, each with at most 180 entries, in order. A
   full state (832 entries) takes 5 datagrams, and so does a full state
   with the maximum 64 impulses (896 entries); no tick ever needs more than
   5 datagrams.
6. **Back-pressure.** The sim thread never blocks on the network: encoded
   datagrams go through a bounded lock-free ring to a telemetry thread that
   owns the socket. If the ring is full, datagrams are dropped (counted).
   The back-pressure loop is closed by the sim loop, not by the ring itself:
   when `TelemetryTx::push_batch` returns `false` the sim loop must call
   `TelemetryEncoder::force_full_state()`, so the next tick sends a full
   state and listeners resynchronise. Integration (6.0) must wire this:

   ```rust
   encoder.encode_tick(tick, &state, &impulses, &mut batch);
   if !telemetry_tx.push_batch(&batch) {
       encoder.force_full_state();
   }
   ```
7. **Latency.** The telemetry thread (`TelemetrySender::spawn(poll)`) parks
   for up to `poll` when the ring is empty, so a datagram can leave up to
   `poll` after its tick was encoded (plus OS scheduling). Integration (6.0)
   should use `poll ≤ 1 ms` (one tick); the network layer adds nothing
   else.

## 5. Haptic source ids (kind 5)

The id of a haptic impulse identifies what caused it. The top four bits name
the class, the low twelve bits the element number (modulo 4096):

| Class (bits 15–12) | Source                            | Low 12 bits       |
|-------------------:|-----------------------------------|-------------------|
| 0                  | coil fire (flipper, sling, ...)   | coil number       |
| 1                  | flipper end-of-stroke hit         | flipper number    |
| 2                  | pop bumper                        | bumper mech index |
| 3                  | ball drop (landing)               | ball slot         |
| 4                  | (ball roll; never sent as kind 5) | ball slot         |

Impulses from scripts or tools that carry a raw source id
(`HapticsTelemetryEvent`) are sent with that id unchanged. Continuous ball
roll is not an impulse and is not part of the telemetry stream.

## 6. Listener guidance

- Keep a mirror of all state elements; apply every kind 0–4 entry of every
  accepted datagram, unless that element was already set from a later tick
  (track the tick each element was last set from; an entry from the same or
  a later tick replaces it; a full state that starts a new session replaces
  the mirror and these ticks). Otherwise a reordered older datagram would
  restore a stale value.
- On a full-state datagram, treat its entries as authoritative; until the
  first full state arrives, the mirror is unknown.
- Datagrams of one tick may arrive out of order relative to other ticks;
  ignore datagrams whose tick is below the last full-state tick seen,
  **unless the datagram is itself a full state**: a full state with a lower
  tick means a new session (section 4, rule 4) and replaces the mirror.
  Version 1 has no session id, so a full state delayed past a later one is
  indistinguishable from a restart. The sender schedules a full state every
  1000 simulation ticks (rule 4), and the mirror recovers once a complete,
  sufficiently recent full state (all of its datagrams) is delivered and
  applied; any of those datagrams can be lost or reordered, so on a lossy
  link there is no guaranteed time bound. Opt-in v2 adds an ordered
  session identifier to distinguish these cases. A v1 packet from a delayed
  full state is byte-identical to the corresponding packet from a fresh
  sender at the same tick and levels (#12, telemetry_sessions.rs).
- Example (lamp 1 at full, tick `0x1122334455667788`, full-state flag; a
  real full state would carry all 832 entries over 5 datagrams):

  ```text
  50 4E 54 4C 01 01 01 00 88 77 66 55 44 33 22 11  02 00 01 00 00 00 80 3F
  ```

## 7. Implementation notes (non-normative)

This section describes the `pin_audio` implementation, is not part of the wire
contract, and can change without a new `version`.

- **Ring capacity.** `telemetry_channel` clamps the ring capacity to at least
  `MAX_DATAGRAMS_PER_TICK` = 5, so a whole full state fits in an empty ring.
  A ring that still holds earlier datagrams can truncate a batch, so the
  minimum makes `force_full_state` recovery possible but does not guarantee
  delivery on the next tick. A best-effort warning is written to stderr when
  a smaller value is raised. The default is 64
  (`DEFAULT_TELEMETRY_RING_CAPACITY`).
- **Unclamped constructor.** The truncating behaviour below 5 (a batch that
  does not fit is cut off, the rest dropped and counted, never blocking)
  exists only in the `#[doc(hidden)]` `telemetry_channel_unclamped`
  constructor, which the spec tests use to pin it. Production code uses
  `telemetry_channel`.

## 8. Engine configuration (config.toml)

This section is non-normative: it describes how the `pin_app` engine is
configured to send telemetry (KP-006). It is not part of the wire contract.

| Key | Type | Default | Meaning |
|---|---|---|---|
| `[telemetry] enabled` | bool | `true` | Send telemetry while a table runs. |
| `[telemetry] endpoint` | string `"host:port"` | `"127.0.0.1:35120"` | Destination: IPv4 `a.b.c.d:port`, IPv6 `[addr]:port` or a host name. |
| `[dof] enabled` | bool | `true` | Start the DOF bridge for a table with `[dof]` (Windows only). |

- **Loopback default.** The default destination is loopback, so nothing leaves
  the machine unless the player points `endpoint` elsewhere. An endpoint that
  does not resolve disables telemetry for the run with one stderr line
  (`pin_app: config: telemetry endpoint "<value>": <reason>; telemetry
  disabled`); a value of the wrong type, an empty endpoint or one longer than
  255 bytes takes the default with a config warning.
- **Lifecycle.** The engine opens the datagram ring and the sender thread
  (`pin-telemetry`, polling every 1 ms) for each table it starts, before the
  sim thread runs (so the first tick is the full state "on table load"), and
  stops it after the sim thread was joined, so every queued datagram is sent.
  The sender then sends every coil and magnet as off, in the same two
  datagrams as for a pause (below), so nothing stays energised after a table
  or the engine ends; if no tick was sent, it sends nothing.
  Picking another table in the browser repeats this, from tick 0. At exit the
  engine prints `pin_app: telemetry: <sent> datagrams sent to <addr>
  (<dropped> dropped, <send errors> send errors, <forced> full states
  forced)`, or `pin_app: telemetry: disabled`.
- **Pause.** While the game is paused, or counting down to resume, no tick
  runs. The sender then sends every coil and magnet as off, so nothing stays
  energised for the length of a pause: at once, and again every second of
  wall time in case a datagram was lost. These are ordinary non-full-state
  datagrams (2, with 256 coil and 32 magnet entries) stamped with the last
  tick (and v2 session) sent, so the §3 and §6 rules apply them as that
  tick's latest values and the next tick replaces them. Lamps, GI and
  switches keep their values. The first tick after the resume is a full
  state, so the outputs match the simulation again (a coil still energised
  comes back on). The simulation, its tick numbers and recordings are not
  affected. A pause before the first tick sends nothing.
- **Ids.** Switch, coil and lamp ids on the wire are the elements' `number`s
  in `table.toml` (0..=255); a lamp with `kind = "gi"` is GI string `number`
  (0..=31) and is not also sent as a lamp; magnet ids are the magnets'
  numbers (0..=31). Elements outside these ranges are not sent.
- **DOF bridge port.** The DOF bridge (`tools/dof_bridge`) is started with
  `--port <p>`, where `p` is the port of `[telemetry] endpoint`; it listens on
  that port of 127.0.0.1. For an endpoint on another loopback address (such
  as `[::1]`) the engine adds `--bind <ip>`, so it listens there. DOF
  therefore needs telemetry on this machine's loopback: with telemetry
  disabled, or an endpoint that does not resolve or is not a loopback
  address, the bridge is not started (one stderr line says why). The bridge must be installed next to the engine
  (`dof_bridge/KilohertzDofBridge.exe` or `KilohertzDofBridge.exe`); when it is
  missing one stderr line says so and the table runs without DOF.

## 9. Version 2, ordered session identity (CR-019)

Sections 2–6 remain normative for version 1, the default. A v2 listener
must be installed before enabling v2 output. The engine accepts the
top-level config.toml option `telemetry_v2 = true`.

Version 2 retains every field and offset in the common 16-byte header,
sets byte 4 to 2 and appends an unsigned 64-bit little-endian session id at
offset 16. Entries start at offset 24 and retain the v1 format and ordering.
Reject datagrams unless the length is exactly `24 + 8 × entry_count` and
all §3 checks for magic, count and kinds pass. Maximum payload is 1464
bytes. All chunks of a tick use the same id. The v1 example above with
session 7 becomes

```text
50 4E 54 4C 02 01 01 00 88 77 66 55 44 33 22 11
07 00 00 00 00 00 00 00 02 00 01 00 00 00 80 3F
```

One sender owns a listener endpoint. The sender advances its id on
restart, table load or a backwards tick, beginning with a full state. An
ordinary resync keeps the current id. Compare ids with unsigned wrapping
subtraction. An id is newer if its distance from the current id is between
1 and 2⁶³−1 inclusive. The application samples Unix time in nanoseconds
on attachment outside the simulation. If the system clock moves backwards
between process launches, restart the listener as well. Embedded encoders
can supply their own persistent increasing generation instead.

The first accepted v2 packet must be a full-state chunk. A newer full
state with a different id resets per-element ticks and starts a fresh
mirror. Reject older or ambiguous generations, deltas from unknown
generations and v1 packets after entering v2 mode. Restart the listener
before reverting to v1. Within one session, never infer a restart from
tick order. Ignore every packet below the last full-state tick, including
late full states. Apply §6 per-element ordering to the remaining packets,
accepting same-tick chunks. As in v1, packet loss can delay a complete
resync.
