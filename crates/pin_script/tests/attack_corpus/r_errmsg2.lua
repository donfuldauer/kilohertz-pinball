local s = string.rep("e", 60000) local pc = pcall
function on_tick() while true do pc(pinball.pulse_coil, s) pc(error, s, 2) end end
