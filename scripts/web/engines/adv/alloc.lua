-- alloc: a short-lived table per iteration (allocation and GC charges; S8 mix "alloc").
-- N: tilt at tick 601 natively for N in [8361, 12497]; N is near their geometric middle.
burn = function()
  local N = 10221
  local keep = 0
  for i = 1, N do local t = { i, i + 1, i + 2 } keep = keep + #t end
  return keep
end
