-- pattern: pattern matching with a Lua callback (string.gsub; S8 mix "pattern").
-- N: tilt at tick 601 natively for N in [1193, 1790]; N is near their geometric middle.
local s = string.rep('ab', 8)
burn = function()
  local N = 1461
  local n = 0
  for i = 1, N do local _, c = string.gsub(s, 'a', function(x) return 'c' end) n = n + c end
  return n
end
