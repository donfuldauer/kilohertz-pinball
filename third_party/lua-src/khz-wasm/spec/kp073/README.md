# KP-073 number text, numeral parsing and libm parity checks (KHZ 30, 32, 36)

These scripts and the native spec tests check that the vendored Lua gives the same number text,
the same hexadecimal numeral values and the same transcendental-math bits on every target (SPEC D10
amended, SPEC §3.4, D9 / SPEC §2.4, REQ-WEB-005), that NaN text is `nan`, and that
`collectgarbage` is gone. The Independent Tester of #167 wrote them from the brief alone, without
reading the implementation; they test the product as a black box through its C ABI
(`khz_strx2number`, `khz_number2strx`) and through Lua. Each script exits non-zero on any
violation and ends with one `<NAME>: PASS` or `<NAME>: FAIL ...` line.

| File | What it checks |
|---|---|
| `run_selftest.sh` (+ `lkhznum_selftest.c`) | KHZ 30: `lkhznum.c` against glibc over 2 000 000 random cases, plain and with ASan/UBSan |
| `run_parity.sh` | REQ-WEB-005: this unit's spec tests on wasm32-wasip1 under `node:wasi`; dump digests identical to native and to the golden |
| `validate_dumps.sh` (+ `validate_dumps.py`, `fmt_oracle.c`) | the native dumps against independent oracles, before their digests become the golden |
| `gen_format_fixture.sh` (+ `fmt_oracle.c`) | regenerates the expected `%a` strings from glibc `snprintf` |

The native spec tests that go with them, in `crates/pin_script/tests/` (all name `REQ-WEB-005`):

| Test file | Content |
|---|---|
| `spec_kp073_numbers.rs` | hex numerals (`tonumber` and literals) vs an exact reference reader and Python-checked bits; the 4 glibc-wrong vectors through `khz_strx2number`, `strtod` and Lua; `%a` family vs glibc; NaN and infinity text; stock Lua 5.4 number text; patch 15 conversion charge; R11 random bytes; proptest round trips |
| `spec_kp073_libm.rs` | `math.sin cos tan asin acos atan exp log` (1 argument, base 2, 10, other), `math.atan(y, x)`, `^` against the `libm` crate, ≥ 20 000 inputs each; compat `sinh cosh tanh pow log10` where present; exact functions against Rust std |
| `spec_kp073_sandbox.rs` | SPEC §3.4: `collectgarbage` is nil in every spelling and unreachable, calling it faults with a runtime error, also after a hot reload; the rest of the sandbox surface |
| `spec_kp073_dumps.rs` | the S2 format, parse and libm dumps; FNV-1a 64 digests against `spec_fixtures/kp073/dump_digests.txt` |

Fixtures in `crates/pin_script/tests/spec_fixtures/kp073/`:

- `glibc_wrong_subnormal_vectors.txt`, made by `gen_vectors.py`: the 4 numerals where glibc's
  `strtod` differs from Python's `float.fromhex`;
- `format_a_expected.txt`, made by `gen_format_fixture.sh`;
- `dump_digests.txt`: the x86_64-linux native golden. Its header says how it was validated.

## Environment

```sh
export WASI_SDK=/path/to/wasi-sdk-32                     # run_parity.sh only (pin: docs/DECISIONS.md, KP-072)
export KHZ_WASI_SYSROOT=$WASI_SDK/share/wasi-sysroot     # optional; this is the default
export CARGO_TARGET_DIR=/path/to/target                  # native builds
export KHZ_SPEC_SCRATCH=/path/outside/the/repo           # scratch; default $CARGO_TARGET_DIR/khz073_spec
export NODE=/opt/node22/bin/node                         # optional; default `node`
export KHZ_WASIP1_EH=default                             # run_parity.sh: default | legacy
export CC=gcc PYTHON=python3                             # optional
```

The scripts write only under `$KHZ_SPEC_SCRATCH`, except `gen_format_fixture.sh`, which rewrites
`format_a_expected.txt`. Python always runs with `-I`.

## run_selftest.sh (KHZ 30)

```sh
third_party/lua-src/khz-wasm/spec/kp073/run_selftest.sh [N]     # N defaults to 2 000 000
```

It compiles `lkhznum_selftest.c` with `lua-5.4.9/lkhznum.c` (plus `lctype.c`, or the Lua core
files, if needed to link) using `gcc -std=gnu99 -Wall -Wextra`, once at `-O2` and once with
`-fsanitize=address,undefined`. Compiler warnings are printed. Each build runs over N cases from
xorshift64, seed `0x853c49e6748fea9b`. The generator and its draw order are the ones of the spike's
`numtest.c`, so the same cases come out. Each case does two things:

- it parses a random hexadecimal numeral with `khz_strx2number` and with glibc `strtod`, and
  compares the value bits and `endptr`;
- it formats a random double (2/3 subnormal) with a random `%a`/`%A` format (random flags, width
  and precision) with `khz_number2strx` and with `snprintf`, and compares the return value and the
  text.

Then come the fixed edge cases. Their expected bits were checked with `float.fromhex`: ties to
even (also in the subnormal range), overflow to ±inf, underflow to ±0, 32-digit mantissas,
whitespace and signs, and `endptr == s` without `0x`. The `%a` formats of zeros, infinities and
the subnormal and normal limits are compared with glibc as well.

Each parse mismatch must be one of the 4 vectors, and `khz` must return the vector's Python bits.
Python then checks every reported mismatch again: khz must equal `float.fromhex`, glibc must
differ, and the value must be subnormal. With N = 2 000 000 the set of mismatches must equal the
vectors file.

Measured on the #167 branch (x86_64, glibc 2.39, gcc 13.3), both builds:

```text
SELFTEST cases=2000000 parse_mismatch=4 (unexplained 0) endptr_mismatch=0 format_mismatch=0
         formats=1999798 subnormal_formats=1333333 vector_fail=0 edge_fail=0 ok
KP073_SELFTEST: PASS
```

The 4 vectors (Python and khz bits; glibc is one ulp low on each):

| numeral | expected (Python) | glibc 2.39 |
|---|---|---|
| `0X.7fda644d5dd216p-1021` | `000ffb4c89abba43` | `000ffb4c89abba42` |
| `0X.2e2f848fc87215p-1021` | `0005c5f091f90e43` | `0005c5f091f90e42` |
| `-0x0f030e6.d5803a14p-1047` | `8007818736ac01d1` | `8007818736ac01d0` |
| `0xf.0c0b793fa4444p-1029` | `0001e1816f27f489` | `0001e1816f27f488` |

The value of each one lies above the halfway point between two subnormals: the fraction of the last
quantum is 0.75, 0.625, 0.625 and 0.53125, computed with exact rational arithmetic
(`fractions.Fraction`). So rounding to nearest goes up. glibc truncates and is wrong.

`gen_vectors.py` replays the self-test's random sequence in Python and calls glibc's `strtod`
through `ctypes`, so it finds the same 4 numerals without the product. The harness itself was
checked against a fake `lkhznum.c` that forwards to `strtod`/`snprintf`: it fails, with 8 vector
failures and 2 edge failures, as it should.

## run_parity.sh (REQ-WEB-005, D9)

```sh
third_party/lua-src/khz-wasm/spec/kp073/run_parity.sh
```

The script copies the repository, without `target/` and `.git`, to
`$KHZ_SPEC_SCRATCH/repo_wasip1_kp073`. In the copy only, it turns off proptest's default
`fork`/`timeout` features. It builds the four spec tests with
`cargo test --target wasm32-wasip1 -p pin_script --no-default-features --features lua --no-run`
(wasi-sdk `CC`/`AR`, `RUSTFLAGS=-L native=$KHZ_WASI_SYSROOT/lib/wasm32-wasip1`). It runs each
binary under `node:wasi` (`../run_wasi_test.mjs`) with `--test-threads=1 --nocapture`.

No test is skipped. Every test must pass, with none ignored and none filtered out. The reload test
of `spec_kp073_sandbox.rs` needs the `wasmtime` feature, so it is not compiled for wasip1 and the
minimum for that suite is 5. The script then runs `spec_kp073_dumps` natively and requires the 16
digest lines to be identical in three places: the wasm32-wasip1 run, the native run and
`dump_digests.txt`.

## validate_dumps.sh (how the golden was validated)

```sh
third_party/lua-src/khz-wasm/spec/kp073/validate_dumps.sh
```

The script runs `spec_kp073_dumps` natively with `KHZ_KP073_DUMP_DIR`, so the test writes the
dumps and their inputs. It then checks every line against these oracles:

- **format dump** (10 000 floats × `tostring`, 23 conversions, `%q`, 2 round trips = 270 000
  fields):
  - `tostring` and the 19 decimal conversions are checked against Python's `%` operator, which is
    correctly rounded and does not use the C library;
  - `%a %.3a %.0a %A` and `%q` (`%a` for finite floats, `1e9999` / `-1e9999` for the infinities)
    are checked against glibc `snprintf` through `fmt_oracle.c`. The glibc form, including
    `0x0.<hex>p-1022` for subnormals, is the KHZ 30 contract;
  - the round trips are checked against an emulation of Lua 5.4's `tonumber` (`l_str2int`, then
    `l_str2d`), using Python's `float()` and `float.fromhex`.
- **parse dump** (10 000 strings) is checked against the same `tonumber` emulation.
- **libm dump** (13 functions × 100 000 inputs) is checked against the Rust `libm` crate. The test
  itself asserts this on every run and on every target (`LIBM_MISMATCH`).

Result on the #167 branch: 0 differences in all three dumps, so no conversion is unvalidated. A
mutated copy of the dumps (one `%e` field, one parse line) fails the Python check as it should.
The input set is the spike's: the test asserts the 1 396 subnormals.

Golden digests (x86_64-linux):

```text
format lines=10000 fnv1a64=3ffef8a8ff32237f
parse lines=10000 fnv1a64=a5087bc6fadcae11
libm lines=1300000 fnv1a64=5a074c539401f203
```

## gen_format_fixture.sh

The script builds `fmt_oracle.c` natively and writes `format_a_expected.txt`. The fixture has 12
formats (`%a %A %.0a %.1a %.3a %.13a %20a %-20a| %+a % a %#a %020a`) × 12 values (0, -0, 1, 0.5,
1.5, 255.75, 5e-324, the largest subnormal, the smallest normal, the largest finite, inf, -inf),
with glibc's text for each.
