-- #365 KP-157 (D45, REQ-WEB-003, REQ-WEB-024): the frame of every Lua per-tick budget mix of
-- scripts/web/engines/adv/ (adv.py appends the mix's `burn` after this text). Every callback runs
-- `burn` once and stays below the 100 000-unit per-callback budget, so only the shared
-- 200 000-unit allowance of a tick can fault. Only the cabinet switches the recording drives
-- (numbers 3 to 6: left_upper, right_upper, action, start) burn, and on_tick burns only on a tick
-- that had such an edge: a tick with one edge (2 burning callbacks) passes, a tick with two edges
-- (3) exhausts the allowance in on_tick. on_tick queues set_score(1, tick) on every tick, so the
-- first tick with an empty command queue is the tilt tick (adv.py and run_shell.mjs read it).
local busy = -1
local burn
function on_switch(id, closed)
  if id >= 3 and id <= 6 then
    burn()
    busy = pinball.tick()
  end
  pinball.set_score(2, id)
end
function on_tick()
  local t = pinball.tick()
  if busy == t then burn() end
  pinball.set_score(1, t)
end
