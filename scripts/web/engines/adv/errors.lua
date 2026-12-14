-- errors: raised and caught errors (error values through pcall; S8 mix "errors").
-- N: tilt at tick 601 natively for N in [61, 90]; N is near their geometric middle.
burn = function()
  local N = 74
  local n = 0
  for i = 1, N do local ok, e = pcall(error, i) if not ok then n = n + e end end
  return n
end
