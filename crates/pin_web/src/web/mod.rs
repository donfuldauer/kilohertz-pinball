//! Stub, owned by W23: the web page bindings and the bundle picker / drop loader. No behaviour in #177 KP-083; the module exists so
//! later web units add their code here without touching `lib.rs` (D3, R1).
#![forbid(unsafe_code)]

#[cfg(test)]
mod tests {
    /// D3: the stub module compiles and is reachable from the crate root.
    #[test]
    fn stub_compiles() {
        assert_eq!(module_path!(), "pin_web::web::tests");
    }
}
