;; #178 KP-084 AC6(a) (REQ-WEB-011): an import from a module other than the wasm-bindgen glue;
;; check_module.sh must FAIL (imports).
(module
  (import "./pin_web_bg.js" "__wbg_log_0123456789abcdef" (func (param i32)))
  (import "./other.js" "helper" (func))
  (func (export "run") (result i32) (i32.const 0)))
