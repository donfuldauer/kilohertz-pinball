-- strings: string building (byte charges of string.rep and concatenation; S8 mix "strings").
-- N: tilt at tick 601 natively for N in [1097, 1641]; N is near their geometric middle.
burn = function()
  local N = 1341
  local n = 0
  for i = 1, N do local s = string.rep('a', 48) .. i n = n + #s end
  return n
end
