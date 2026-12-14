-- loop: integer arithmetic, VM instructions only (S8 advtick mix "loop").
-- N: tilt at tick 601 natively for N in [22295, 33326]; N is near their geometric middle.
burn = function()
  local N = 27258
  local x = 0
  for i = 1, N do x = x + i % 7 end
  return x
end
