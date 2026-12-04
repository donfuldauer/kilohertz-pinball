/*
** KHZ 35 (#168 KP-074): string positions on a 32-bit 'size_t'. Built by
** width32_check.sh as a freestanding i386 program (no libc) that includes
** the patched lstrlib.c and lutf8lib.c and calls their position helpers
** directly; the exit status is the number of failed checks. With the stock
** sources 4 checks fail (2^32 wrapped to 0, 2^32+1 to 1, ...).
*/
#include "lstrlib.c"
#undef iscont
#undef iscontp
#undef MAXUNICODE
#undef MAXUTF
#undef MAXSTRLEN
#include "lutf8lib.c"

static int fails;

static void ck (int c) { if (!c) fails++; }

static void sys_exit (int code) {
  __asm__ volatile ("int $0x80" :: "a"(1), "b"(code));
  for (;;) {}
}

void _start (void) {
  lua_Integer two32 = (lua_Integer)1 << 32;
  ck(sizeof(size_t) == 4);
  ck(posrelatI(two32, 5) == MAX_SIZET);  /* stock: 0, read before the string */
  ck(posrelatI(two32 + 1, 5) == MAX_SIZET);  /* stock: 1 */
  ck(posrelatI(LUA_MAXINTEGER, 5) == MAX_SIZET);
  ck(posrelatI((lua_Integer)0xffffffff, 5) == 0xffffffffu);
  ck(posrelatI(3, 5) == 3);
  ck(posrelatI(-two32, 5) == 1);
  ck(posrelatI(-2, 5) == 4);
  ck(u_posrelat(-two32, 5) == 0);  /* stock: 5 - 2^32 + 1 */
  ck(u_posrelat(-two32 + 2, 5) == 0);
  ck(u_posrelat(-2, 5) == 4);
  ck(u_posrelat(LUA_MININTEGER, 5) == 0);
  sys_exit(fails);
}
