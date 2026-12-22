-- ccalls: nested protected C calls (pcall into pcall; S8 mix "ccalls").
-- N: tilt at tick 601 natively for N in [735, 1102]; N is near their geometric middle.
local function id(v) return v end
burn = function()
  local N = 899
  local n = 0
  for i = 1, N do local ok, _, v = pcall(pcall, id, i) if ok then n = n + v end end
  return n
end
