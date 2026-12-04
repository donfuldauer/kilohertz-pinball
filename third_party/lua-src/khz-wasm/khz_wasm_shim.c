/* KHZ 29 (web): support code for Lua 5.4 on wasm32-unknown-unknown.
 *
 * What it is for: the browser build of the engine module links the vendored
 * Lua (with its KHZ patches) compiled against a wasi-libc sysroot, but the
 * module must import nothing from the host except its own wasm-bindgen glue
 * (REQ-WEB-011: no env.*, no wasi_*). This file closes the gaps:
 *
 * - liolib.c, loslib.c, loadlib.c and ldblib.c are not compiled for this
 *   target (src/lib.rs): the sandbox never opens io, os, package or debug,
 *   and leaving them out keeps file, process and dynamic-library code out of
 *   the module. mlua still names their openers, so they exist here and raise
 *   an error if anything ever opens them.
 *
 * - The only stdio Lua still names is luaL_loadfilex's (dofile/loadfile,
 *   which the sandbox removes). Defining stdin and the handful of FILE
 *   functions it calls keeps wasi-libc's file-opening and reading code out
 *   of the module; no file can be opened (fopen fails with ENOENT). A no-op
 *   __stdio_exit_needed keeps wasi-libc's __stdio_exit destructor out as
 *   well: wasm-ld wraps every export in a call to __wasm_call_dtors, which
 *   would otherwise flush the standard streams after every call into the
 *   module.
 *
 * - Every WASI preview1 import wasi-libc still references is defined as a
 *   failing function (EBADF for descriptor operations, ENOSYS otherwise;
 *   proc_exit traps). A definition wins over wasi-libc's import declaration
 *   at link time, so the final module imports nothing from
 *   wasi_snapshot_preview1 and no WASI call can succeed in the browser.
 *
 * Compiles warning-free with clang -Wall -Wextra.
 */
#include "lua.h"
#include "lauxlib.h"
#include <errno.h>
#include <stdint.h>
#include <stdio.h>

static int khz_absent (lua_State *L) {
  return luaL_error(L, "this library is not available in the web build");
}
LUAMOD_API int luaopen_io (lua_State *L) { return khz_absent(L); }
LUAMOD_API int luaopen_os (lua_State *L) { return khz_absent(L); }
LUAMOD_API int luaopen_package (lua_State *L) { return khz_absent(L); }
LUAMOD_API int luaopen_debug (lua_State *L) { return khz_absent(L); }

FILE *const stdin = 0;
FILE *fopen (const char *restrict path, const char *restrict mode) {
  (void)path; (void)mode; errno = ENOENT; return 0;
}
FILE *freopen (const char *restrict path, const char *restrict mode,
               FILE *restrict f) {
  (void)path; (void)mode; (void)f; errno = ENOENT; return 0;
}
int fclose (FILE *f) { (void)f; return EOF; }
int getc (FILE *f) { (void)f; return EOF; }
size_t fread (void *restrict b, size_t size, size_t n, FILE *restrict f) {
  (void)b; (void)size; (void)n; (void)f; return 0;
}
int ferror (FILE *f) { (void)f; return 1; }
int feof (FILE *f) { (void)f; return 1; }

/* snprintf (number formatting) links __towrite and strtod links __toread;
 * each names __stdio_exit_needed only to pull in __stdio_exit, the
 * destructor that flushes the standard streams at exit. wasm-ld resolves
 * __wasm_call_dtors from wasi-libc's exit.c whenever libc is linked and wraps
 * every export in a call to it; with __stdio_exit linked, that call would
 * flush stdio after every export. Formatting into and parsing from memory
 * needs no flush and no FILE is ever opened, so this no-op keeps it out (the
 * wrappers then call only empty functions). */
void __stdio_exit_needed (void);
void __stdio_exit_needed (void) {}

/* WASI preview1 errno values (wasi_snapshot_preview1 "errno" enum). */
#define KHZ_EBADF 8
#define KHZ_ENOSYS 52
#define KHZ_WASI(name) int32_t __imported_wasi_snapshot_preview1_##name

KHZ_WASI(fd_write) (int32_t a, int32_t b, int32_t c, int32_t d) {
  (void)a; (void)b; (void)c; (void)d; return KHZ_EBADF;
}
KHZ_WASI(fd_read) (int32_t a, int32_t b, int32_t c, int32_t d) {
  (void)a; (void)b; (void)c; (void)d; return KHZ_EBADF;
}
KHZ_WASI(fd_close) (int32_t a) { (void)a; return KHZ_EBADF; }
KHZ_WASI(fd_renumber) (int32_t a, int32_t b) {
  (void)a; (void)b; return KHZ_EBADF;
}
KHZ_WASI(fd_seek) (int32_t a, int64_t b, int32_t c, int32_t d) {
  (void)a; (void)b; (void)c; (void)d; return KHZ_EBADF;
}
KHZ_WASI(fd_fdstat_get) (int32_t a, int32_t b) {
  (void)a; (void)b; return KHZ_EBADF;
}
KHZ_WASI(fd_fdstat_set_flags) (int32_t a, int32_t b) {
  (void)a; (void)b; return KHZ_EBADF;
}
KHZ_WASI(fd_filestat_get) (int32_t a, int32_t b) {
  (void)a; (void)b; return KHZ_EBADF;
}
KHZ_WASI(fd_prestat_get) (int32_t a, int32_t b) {
  (void)a; (void)b; return KHZ_EBADF;
}
KHZ_WASI(fd_prestat_dir_name) (int32_t a, int32_t b, int32_t c) {
  (void)a; (void)b; (void)c; return KHZ_EBADF;
}
KHZ_WASI(path_open) (int32_t a, int32_t b, int32_t c, int32_t d, int32_t e,
                     int64_t f, int64_t g, int32_t h, int32_t i) {
  (void)a; (void)b; (void)c; (void)d; (void)e; (void)f; (void)g; (void)h;
  (void)i; return KHZ_ENOSYS;
}
KHZ_WASI(clock_time_get) (int32_t a, int64_t b, int32_t c) {
  (void)a; (void)b; (void)c; return KHZ_ENOSYS;
}
KHZ_WASI(environ_sizes_get) (int32_t a, int32_t b) {
  (void)a; (void)b; return KHZ_ENOSYS;
}
KHZ_WASI(environ_get) (int32_t a, int32_t b) {
  (void)a; (void)b; return KHZ_ENOSYS;
}
KHZ_WASI(random_get) (int32_t a, int32_t b) {
  (void)a; (void)b; return KHZ_ENOSYS;
}
void __imported_wasi_snapshot_preview1_proc_exit (int32_t a) {
  (void)a; __builtin_trap();
}
