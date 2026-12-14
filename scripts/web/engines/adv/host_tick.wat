;; #365 KP-157 (D45, REQ-WEB-003, REQ-WEB-024): Wasm rules per-tick budget mix "host_tick" (S8's
;; s8adv mix of the same name): $burn is a counted loop that calls the host import pinball.tick
;; on every iteration. The callbacks follow scripts/web/engines/adv/_frame.lua: on_switch_edge of
;; cabinet switch 3 to 6 and on_tick of a tick that had such an edge each run $burn once and stay
;; below the 100 000 per-callback fuel, so only the tick's shared 200 000 allowance can fault (on
;; a tick with two such edges, in on_tick). on_tick queues set_score(1, tick) on every tick.
;; $burn: tilts at 601 natively for 7406 to 11110 iterations; 9070 is near their geometric middle.
(module
  (import "pinball" "set_score" (func $set_score (param i32 i64)))
  (import "pinball" "tick" (func $tick (result i64)))
  (memory (export "memory") 1)
  (global $busy (mut i64) (i64.const -1))
  (func $burn (local $i i32)
    (local.set $i (i32.const 9070))
    (loop $l
      (drop (call $tick))
      (local.set $i (i32.sub (local.get $i) (i32.const 1)))
      (br_if $l (i32.ne (local.get $i) (i32.const 0)))))
  (func (export "on_init"))
  (func (export "on_tick") (local $t i64)
    (local.set $t (call $tick))
    (if (i64.eq (global.get $busy) (local.get $t)) (then (call $burn)))
    (call $set_score (i32.const 1) (local.get $t)))
  (func (export "on_switch_edge") (param $id i32) (param $closed i32)
    (if (i32.and (i32.ge_u (local.get $id) (i32.const 3)) (i32.le_u (local.get $id) (i32.const 6)))
      (then
        (call $burn)
        (global.set $busy (call $tick))))
    (call $set_score (i32.const 2) (i64.extend_i32_u (local.get $id)))))
