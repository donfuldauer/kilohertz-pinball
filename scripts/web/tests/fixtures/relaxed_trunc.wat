;; #178 KP-084 AC6(c) (REQ-WEB-011): a relaxed-SIMD opcode (results may differ between engines);
;; check_module.sh must FAIL (relaxed-simd).
(module
  (import "./pin_web_bg.js" "__wbg_log_0123456789abcdef" (func (param i32)))
  (func (export "run") (param f32) (result i32)
    (i32x4.extract_lane 0 (i32x4.relaxed_trunc_f32x4_s (f32x4.splat (local.get 0))))))
