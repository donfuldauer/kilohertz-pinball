;; #178 KP-084 AC6(e) (REQ-WEB-011): parses, but does not validate (the function returns
;; nothing where it declares an i32 result); check_module.sh must FAIL (validate).
(module
  (import "./pin_web_bg.js" "__wbg_log_0123456789abcdef" (func (param i32)))
  (func (export "run") (result i32)))
