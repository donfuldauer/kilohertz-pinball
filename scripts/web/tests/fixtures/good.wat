;; #178 KP-084 AC6 (REQ-WEB-011): a valid minimal module that check_module.sh must PASS:
;; imports only from the wasm-bindgen glue module, legacy exception handling (try/catch_all),
;; one simd128 instruction.
(module
  (import "./pin_web_bg.js" "__wbg_log_0123456789abcdef" (func $log (param i32)))
  (import "./pin_web_bg.js" "__wbindgen_jstag" (tag $js (param externref)))
  (memory (export "memory") 1)
  (func (export "run") (param $x i32) (result i32)
    (local $v v128)
    (local.set $v (i32x4.splat (local.get $x)))
    (local.set $v (i32x4.add (local.get $v) (local.get $v)))
    try
      (call $log (i32x4.extract_lane 0 (local.get $v)))
    catch_all
      (call $log (i32.const -1))
    end
    (i32x4.extract_lane 1 (local.get $v))))
