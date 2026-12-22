# wasmi_core 2.0.3 bounded callback growth (#492)

The source and manifests come from the published wasmi_core 2.0.3 crate,
SHA-256 `c19f6f7fcf32b9e12cebc8fec606fefac71af3d386bae1472e35d620b5471754`.
The MIT and Apache 2.0 license texts come from the same
[upstream revision](https://github.com/wasmi-labs/wasmi/tree/91fdeee6df6d289b58c96274aeaca0d48b7bf467).
Only three source files differ from the release.

- `src/limiter.rs` adds default-zero memory and table reservation requests.
- `src/memory/mod.rs` allocates zeroed backing for the requested byte
  capacity and exposes the original logical length. Static memories keep
  their existing path.
- `src/table/mod.rs` reserves space for the requested number of elements
  before inserting only the declared initial elements.

Both constructors clip reservations to the declared maximum and allocate
at least the minimum. The limiter still authorizes the initial size and each
growth. Reservation failure follows the original creation failure path.
The growth, bounds, initialization, fuel and interpreter code are unchanged.

Remove this directory and its root Cargo patch when upstream provides
equivalent load-time reservation for guest-defined memory and tables.
Adapt the limiter in `crates/pin_script/src/wasm/wasmi.rs` and run
`cargo test -p pin_script --features wasmi --test spec_wasmi_alloc --test spec_wasmi_corpus --test spec_wasmi_node`
with `KP174_REQUIRE_NODE=1`. Include the full library tests for native parity.
