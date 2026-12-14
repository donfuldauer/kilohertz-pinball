;; #178 KP-084 AC6(b) (REQ-WEB-011): exnref exception handling (try_table only); the engine
;; module uses legacy EH only, so check_module.sh must FAIL (exceptions).
(module
  (import "./pin_web_bg.js" "__wbg_log_0123456789abcdef" (func $log (param i32)))
  (tag $e)
  (func (export "modern")
    (block $h
      (try_table (catch_all $h)
        (call $log (i32.const 3))))))
