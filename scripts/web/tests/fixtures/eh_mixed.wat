;; #178 KP-084 AC6(b) (REQ-WEB-011): legacy try mixed with try_table (JavaScriptCore rejects
;; mixed modules); check_module.sh must FAIL (exceptions).
(module
  (import "./pin_web_bg.js" "__wbg_log_0123456789abcdef" (func $log (param i32)))
  (tag $e)
  (func (export "legacy")
    try
      (call $log (i32.const 1))
    catch_all
      (call $log (i32.const 2))
    end)
  (func (export "modern")
    (block $h
      (try_table (catch_all $h)
        (call $log (i32.const 3))))))
