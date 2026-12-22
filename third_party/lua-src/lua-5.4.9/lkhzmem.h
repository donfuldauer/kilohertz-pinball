/*
** lkhzmem.h
** KHZ 33: logical (LP64) memory sizes.
** See Copyright Notice in lua.h
**
** Every allocation is accounted (GC debt, 'totalbytes', the GC pause
** estimate, the full-collection charge of KHZ 19, LUA_GCCOUNT and the
** logical heap cap 'lua_khzsetmemcap') with the size the object has in an
** LP64 build (x86_64, aarch64) of Lua 5.4.9, whatever the real layout of
** the target is. The same script therefore sees the same collection
** schedule and reaches the cap at the same allocation on 32-bit (wasm32)
** and 64-bit targets.
**
** The host's bookkeeping words are not charged: the KHZ 34 creation id
** ('Table' 56 -> 64 bytes, 'lua_State' +8 on LP64; it fills padding in
** closures and userdata) and the KHZ 33/34 fields of 'global_State'
** ('khzseq', 'khzmemcap'). So the logical sizes are those of Lua 5.4.9
** with this engine's budget fields, and what a script is charged does not
** move when such a word is added.
**
** Only the types whose size depends on the pointer width get a constant
** here; every other element type is accounted with its real size, which is
** the same on every target (checked at compile time in lstate.c, together
** with the constants below: on an LP64 target each constant must equal the
** real 'sizeof'/'offsetof' it stands for, minus the bookkeeping words named
** above).
**
** One exception: the payload of a full userdata is charged a constant
** KHZL_UDPAYLOAD bytes whatever its real size, because the payloads the
** engine creates (the host's Rust values, lauxlib's boxes, 'gmatch' state)
** have pointer-size dependent sizes with no common ratio between targets.
**
** Plain C89/C99: no _Static_assert (the checks use a negative array size).
*/

#ifndef lkhzmem_h
#define lkhzmem_h

#define KHZL_PTR        8u    /* a pointer: TString* and Proto* vector elements */
#define KHZL_TABLE      56u   /* sizeof(Table) without the KHZ 34 id (64) */
#define KHZL_UPVAL      40u   /* sizeof(UpVal) */
#define KHZL_PROTO      128u  /* sizeof(Proto) */
#define KHZL_LOCVAR     16u   /* sizeof(LocVar) */
#define KHZL_UPVALDESC  16u   /* sizeof(Upvaldesc) */
#define KHZL_LABELDESC  24u   /* sizeof(Labeldesc) */
#define KHZL_CALLINFO   64u   /* sizeof(CallInfo) */
#define KHZL_LX         208u  /* sizeof(LX) without the KHZ 34 id (216) */
#define KHZL_LG         1648u /* sizeof(LG) without the id, 'khzseq' and
                                 'khzmemcap' (1672) */

/* the bookkeeping words left out above, on LP64 (checked in lstate.c) */
#define KHZ_IDWORD_TABLE  8u   /* KHZ 34 'khzid' at the end of 'Table' */
#define KHZ_IDWORD_LX     8u   /* KHZ 34 'khzid' in 'lua_State' */
#define KHZ_HOSTWORDS_LG  24u  /* 'khzid' + 'khzseq' + 'khzmemcap' */
#define KHZL_TSHDR      24u   /* offsetof(TString, contents) */
#define KHZL_UD0HDR     32u   /* offsetof(Udata0, bindata) */
#define KHZL_UDHDR      40u   /* offsetof(Udata, uv) */
#define KHZL_CCLHDR     32u   /* offsetof(CClosure, upvalue) */
#define KHZL_LCLHDR     32u   /* offsetof(LClosure, upvals) */
#define KHZL_UDPAYLOAD  64u   /* every full-userdata payload, whatever its size */

/* logical sizes of the variable-size objects (same shape as lobject.h,
** lfunc.h, lstring.h) */
#define khzl_sizelstring(l)  ((size_t)KHZL_TSHDR + ((l) + 1) * sizeof(char))
#define khzl_sizeudata(nuv,nb)  \
  ((((nuv) == 0) ? (size_t)KHZL_UD0HDR \
                 : (size_t)KHZL_UDHDR + sizeof(UValue) * (size_t)(nuv)) \
   + ((void)(nb), (size_t)KHZL_UDPAYLOAD))
#define khzl_sizeCclosure(n)  \
  (cast_int(KHZL_CCLHDR) + cast_int(sizeof(TValue)) * (n))
#define khzl_sizeLclosure(n)  \
  (cast_int(KHZL_LCLHDR) + cast_int(KHZL_PTR) * (n))

/* compile-time check (C89-safe: a negative array size is an error) */
#define khz_check(name,c)	typedef char khz_check_##name[(c) ? 1 : -1]

#endif
