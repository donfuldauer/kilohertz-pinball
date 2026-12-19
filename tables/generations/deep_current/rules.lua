-- Deep Current. The diving bell is opened by Action or a tower hit.
-- A separate reed on the lift only arms ejection for a captured ball.
local ATTRACT, GAME, OVER = 0, 1, 2
local state, score, ball, dives, mask = ATTRACT, 0, 0, 0, 0
local diving, open, eject, scene_until, drain = false, false, -1, -1, -1
local sw, coil, lamp, scene, key, feed, steel, ping
local faces, bells, kickers, cabinet = {}, {}, {}, {}
-- Ball search: the tick a playfield switch last closed.
local quiet = 0
-- From the second ball until the first dive of a game, each ball starts
-- with the dive lit for 10 s. lit_until is the tick it goes out, or -1
-- when the gate is not on that timer.
local lit_until = -1
local LIT_FOR = 10000
local SEARCH_AFTER, SEARCH_EVERY = 6000, 2000

local function bind()
  sw, coil, lamp = pinball.sw, pinball.coil, pinball.lamp
  scene, key = pinball.scene, pinball.persist_key
  feed, steel = pinball.dispenser.feed, pinball.profile.standard_steel
  ping = pinball.sound.sfx_pass
  faces[1], faces[2], faces[3], faces[4] = sw.face1, sw.face2, sw.face3, sw.face4
  bells[1], bells[2], bells[3] = sw.score01, sw.score02, sw.score03
  kickers[1], kickers[2], kickers[3] = coil.bumper_1_coil, coil.bumper_2_coil, coil.bumper_3_coil
  for _, name in ipairs({"start", "launch", "action", "left_flipper", "right_flipper",
      "left_upper", "right_upper", "tilt"}) do
    cabinet[sw[name]] = true
  end
end

function on_save_state()
  return {state, score, ball, dives, mask, diving, open, eject, scene_until, drain, quiet, lit_until}
end

function on_restore_state(v)
  bind()
  if type(v) ~= "table" then return end
  state, score, ball, dives, mask = v[1], v[2], v[3], v[4], v[5]
  diving, open, eject, scene_until, drain = v[6], v[7], v[8], v[9], v[10]
  quiet = v[11] or 0
  lit_until = v[12] or -1
end

local function gate(on)
  open, lit_until = on, -1
  pinball.hold_coil(coil.gate, on)
  pinball.set_lamp(lamp.dive, on and 1 or 0)
end

local function level(lower)
  diving = lower
  gate(false)
  pinball.set_lamp(lamp.gi_dive_left, lower and 1 or 0)
  pinball.set_lamp(lamp.gi_dive_right, lower and 1 or 0)
  pinball.set_lamp(lamp.gi_surface_left, lower and 0 or 1)
  pinball.set_lamp(lamp.gi_surface_right, lower and 0 or 1)
  pinball.set_lamp(lamp.port, lower and 1 or 0)
  pinball.set_lamp(lamp.starboard, lower and 1 or 0)
end

local function status(next_state)
  state = next_state
  pinball.persist_set(key.game_state, state)
  pinball.persist_set(key.ball, ball)
end

local function update()
  pinball.persist_set(key["mode:abyss"], dives)
  pinball.persist_set(key.progress, mask)
end

function on_init()
  bind()
  status(ATTRACT)
  update()
  level(false)
  pinball.set_lamp(lamp.backglass_logo, 1)
  pinball.show_scene(scene.scene_attract)
end

local function serve()
  ball, mask = ball + 1, 0
  quiet = pinball.tick()
  status(GAME)
  update()
  level(false)
  pinball.hold_coil(coil.disk_on, true)
  if ball > 1 and dives == 0 then
    gate(true)
    lit_until = pinball.tick() + LIT_FOR
  end
  pinball.spawn_ball(feed, steel)
end

local function finish()
  ball = 0
  status(OVER)
  gate(false)
  pinball.hold_coil(coil.disk_on, false)
  pinball.persist_set(key.games_played, pinball.persist_get(key.games_played) + 1)
  if score > pinball.persist_get(key.high_score) then pinball.persist_set(key.high_score, score) end
  pinball.show_scene(scene.scene_game_over)
  scene_until = pinball.tick() + 3400
end

local function points(n)
  score = score + n
  pinball.persist_set(key.award, n)
  pinball.set_score(1, score)
end

local function descend()
  if diving then return end
  dives = dives + 1
  -- The dive turns the tower to its next face.
  pinball.pulse_coil(coil.advance, 20)
  update()
  level(true)
  pinball.show_scene(scene.scene_dive)
  scene_until = -1
end

function on_switch(id, closed)
  if not closed then return end
  if not cabinet[id] then quiet = pinball.tick() end
  if id == sw.start and state ~= GAME then
    ball, score, dives, scene_until = 0, 0, 0, -1
    pinball.set_score(1, 0)
    pinball.persist_set(key.award, 0)
    pinball.show_scene(scene.scene_score)
    serve()
  elseif state == GAME then
    if id == sw.launch then
      pinball.pulse_coil(coil.plunger_coil, 300)
    elseif id == sw.action and not diving and (not open or lit_until >= 0) then
      gate(true)
    elseif id == sw.descent then
      descend()
    elseif id == sw.cup then
      eject = pinball.tick() + 400
    elseif id == sw.trough_1 or id == sw.trough_2 or id == sw.trough_3 then
      if drain ~= pinball.tick() then
        drain = pinball.tick()
        if ball < 3 then serve() else finish() end
      end
    else
      for i = 1, 4 do
        if id == faces[i] then
          pinball.pulse_coil(coil.advance, 20)
          points(i * 1000)
          pinball.play_sound(ping, 1)
          gate(true)
          return
        end
      end
      for i = 1, 3 do
        if id == bells[i] then
          pinball.pulse_coil(kickers[i], 20)
          descend()
          mask = mask | (1 << (i - 1))
          if mask == 7 then
            mask = 0
            points(27500)
            pinball.show_scene(scene.scene_award)
            scene_until = pinball.tick() + 1100
          else
            points(2500)
            pinball.play_sound(ping, 1)
          end
          update()
          return
        end
      end
    end
  end
end

-- Ball search. A ball resting where no switch can see it (on top of the
-- tower, say) is freed by indexing the tower: after 6 s with no playfield
-- switch closing, pulse it every 2 s until one does. Cabinet buttons do not
-- count.
local function search(t)
  if state ~= GAME then
    quiet = t
    return
  end
  local idle = t - quiet
  if idle >= SEARCH_AFTER and (idle - SEARCH_AFTER) % SEARCH_EVERY == 0 then
    pinball.pulse_coil(coil.advance, 20)
  end
end

function on_tick()
  local t = pinball.tick()
  search(t)
  if t == lit_until then
    gate(false)
  end
  if t == eject then
    eject = -1
    pinball.pulse_coil(coil.lift, 20)
    level(false)
    pinball.show_scene(scene.scene_return)
    scene_until = t + 1100
  end
  if t == scene_until then
    scene_until = -1
    if state == OVER then
      status(ATTRACT)
      pinball.show_scene(scene.scene_attract)
    elseif state == GAME then
      pinball.show_scene(diving and scene.scene_dive or scene.scene_score)
    end
  end
end
