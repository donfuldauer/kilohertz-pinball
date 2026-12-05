;; #178 KP-084 AC6(a) (REQ-WEB-011): an undefined C symbol becomes a silent env import;
;; check_module.sh must FAIL (imports).
(module
  (import "./pin_web_bg.js" "__wbg_log_0123456789abcdef" (func (param i32)))
  (import "env" "saveSetjmp" (func (param i32) (result i32)))
  (func (export "run") (result i32) (i32.const 0)))
