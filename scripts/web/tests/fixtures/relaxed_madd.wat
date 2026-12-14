;; #178 KP-084 AC6(c) (REQ-WEB-011): relaxed fused multiply-add (FMA on some engines, not on
;; others); check_module.sh must FAIL (relaxed-simd).
(module
  (import "./pin_web_bg.js" "__wbg_log_0123456789abcdef" (func (param i32)))
  (func (export "run") (param f32) (result f32)
    (f32x4.extract_lane 0
      (f32x4.relaxed_madd (f32x4.splat (local.get 0)) (f32x4.splat (local.get 0)) (f32x4.splat (local.get 0))))))
