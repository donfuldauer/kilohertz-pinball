-- build-table.sh prefixes the three constants from the chosen game.lua.
-- No string or table construction in the switch and tick handlers.
local FAIR, GARDEN, RELAY, POST = 1, 2, 3, 4
local ATTRACT, GAME, OVER = 0, 1, 2
local state, score, ball, progress, multiplier = ATTRACT, 0, 0, 0, 1
local awards, scene_until, reset_at, drain = 0, -1, -1, -1
local channels, lamps, coils, values = {}, {}, {}, {10, 25, 50}
local switches, scenes, keys, sound, logo, plunger, feed, steel

local function bind()
  switches, scenes, keys = pinball.sw, pinball.scene, pinball.persist_key
  sound, logo = pinball.sound[SOUND], pinball.lamp.backglass_logo
  plunger, feed, steel = pinball.coil.plunger_coil, pinball.dispenser.feed, pinball.profile.standard_steel
  channels[1], channels[2], channels[3] = switches.score01, switches.score02, switches.score03
  lamps[1], lamps[2], lamps[3] = pinball.lamp.lamp01, pinball.lamp.lamp02, pinball.lamp.lamp03
  local c = pinball.coil
  if ERA == GARDEN then
    coils[1], coils[2], coils[3] = c.bumper_1_coil, c.bumper_2_coil, c.bumper_3_coil
  elseif ERA == RELAY then
    coils[1], coils[2], coils[3] = c.drop_reset_1_coil, c.drop_reset_2_coil, c.drop_reset_3_coil
  end
end

function on_save_state()
  return {state, score, ball, progress, multiplier, awards, scene_until, reset_at, drain}
end

function on_restore_state(v)
  bind()
  if type(v) ~= "table" then return end
  state, score, ball, progress, multiplier = v[1], v[2], v[3], v[4], v[5]
  awards, scene_until, reset_at, drain = v[6], v[7], v[8], v[9]
end

local function update()
  pinball.persist_set(keys.progress, progress)
  pinball.persist_set(keys.multiplier, multiplier)
  for i = 1, 3 do
    pinball.set_lamp(lamps[i], (progress >> (i - 1)) & 1)
  end
end

local function status(next_state)
  state = next_state
  pinball.persist_set(keys.game_state, state)
  pinball.persist_set(keys.ball, ball)
end

function on_init()
  bind()
  status(ATTRACT)
  pinball.persist_set(keys[MODE], 0)
  pinball.persist_set(keys.award, 0)
  pinball.set_lamp(logo, 1)
  update()
  pinball.show_scene(scenes.scene_attract)
end

local function reset_bank()
  reset_at = -1
  if ERA == RELAY then
    for i = 1, 3 do pinball.pulse_coil(coils[i], 25) end
  end
end

local function serve()
  ball = ball + 1
  status(GAME)
  reset_bank()
  progress = 0
  update()
  pinball.spawn_ball(feed, steel)
end

local function finish()
  ball = 0
  status(OVER)
  pinball.persist_set(keys.games_played, pinball.persist_get(keys.games_played) + 1)
  local high = pinball.persist_get(keys.high_score)
  if score > high then pinball.persist_set(keys.high_score, score) end
  pinball.show_scene(scenes.scene_game_over)
  scene_until = pinball.tick() + 3400
end

local function hit(i)
  local points, bonus = 0, 0
  local bit = 1 << (i - 1)
  if ERA == FAIR then
    progress, bonus = bit, values[i]
  elseif ERA == GARDEN or ERA == RELAY then
    if ERA == GARDEN then
      pinball.pulse_coil(coils[i], 20)
      points = 100
    else
      points = 1000 * multiplier
    end
    progress = progress | bit
    if progress == 7 then
      progress = 0
      if ERA == GARDEN then
        bonus = 500
      else
        bonus = 5000
        if multiplier < 5 then multiplier = multiplier + 1 end
        reset_at = pinball.tick() + 300
      end
    end
  else
    -- The depot also starts a new route if the previous one was broken.
    if progress == bit - 1 or i == 1 then
      progress, points = bit * 2 - 1, 5000
      if i == 3 then progress, bonus = 0, 25000 end
    else
      progress = 0
    end
  end
  update()
  if bonus > 0 then
    awards = awards + 1
    pinball.persist_set(keys[MODE], awards)
    pinball.persist_set(keys.award, bonus)
    pinball.show_scene(scenes.scene_award)
    scene_until = pinball.tick() + (ERA == POST and 6500 or 2200)
  else
    pinball.play_sound(sound, 1)
  end
  score = score + points + bonus
  pinball.set_score(1, score)
end

function on_switch(id, closed)
  if not closed then return end
  if id == switches.start and state ~= GAME then
    ball, score, awards, multiplier, scene_until = 0, 0, 0, 1, -1
    pinball.set_score(1, 0)
    pinball.persist_set(keys[MODE], 0)
    pinball.persist_set(keys.award, 0)
    pinball.show_scene(scenes.scene_score)
    serve()
  elseif state == GAME then
    if id == switches.launch then
      pinball.pulse_coil(plunger, 300)
    elseif id == switches.trough_1 or id == switches.trough_2 or id == switches.trough_3 then
      -- Overlapping trough switches can report the same physical drain.
      if drain ~= pinball.tick() then
        drain = pinball.tick()
        if ball < 3 then serve() else finish() end
      end
    else
      for i = 1, 3 do if id == channels[i] then hit(i) end end
    end
  end
end

function on_tick()
  local t = pinball.tick()
  if t == reset_at then reset_bank() end
  if t == scene_until then
    scene_until = -1
    if state == OVER then
      status(ATTRACT)
      pinball.show_scene(scenes.scene_attract)
    elseif state == GAME then
      pinball.show_scene(scenes.scene_score)
    end
  end
end
