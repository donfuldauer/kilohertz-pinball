/*
** $Id: lstate.c $
** Global State
** See Copyright Notice in lua.h
*/

#define lstate_c
#define LUA_CORE

#include "lprefix.h"


#include <stddef.h>
#include <string.h>

#include "lua.h"

#include "lapi.h"
#include "ldebug.h"
#include "ldo.h"
#include "lfunc.h"
#include "lgc.h"
#include "llex.h"
#include "lmem.h"
#include "lparser.h"  /* KHZ 33: Labeldesc and Vardesc sizes */
#include "lstate.h"
#include "lstring.h"
#include "ltable.h"
#include "ltm.h"



/*
** thread state + extra space
*/
typedef struct LX {
  lu_byte extra_[LUA_EXTRASPACE];
  lua_State l;
} LX;


/*
** Main thread combines a thread state and the global state
*/
typedef struct LG {
  LX l;
  global_State g;
} LG;



#define fromstate(L)	(cast(LX *, cast(lu_byte *, (L)) - offsetof(LX, l)))


/*
** KHZ 33: compile-time checks of the logical sizes (lkhzmem.h).
** (a) On every target: the element types accounted with their real size
** have the same size everywhere, and the constants are the LP64 values.
*/
khz_check(tvalue, sizeof(TValue) == 16);
khz_check(stackvalue, sizeof(StackValue) == 16);
khz_check(node, sizeof(Node) == 24);
khz_check(uvalue, sizeof(UValue) == 16);
khz_check(instruction, sizeof(Instruction) == 4);
khz_check(lsbyte, sizeof(ls_byte) == 1);
khz_check(abslineinfo, sizeof(AbsLineInfo) == 8);
khz_check(vardesc, sizeof(Vardesc) == 24);
khz_check(lptr, KHZL_PTR == 8);
khz_check(ltable, KHZL_TABLE == 56);
khz_check(lupval, KHZL_UPVAL == 40);
khz_check(lproto, KHZL_PROTO == 128);
khz_check(llocvar, KHZL_LOCVAR == 16);
khz_check(lupvaldesc, KHZL_UPVALDESC == 16);
khz_check(llabeldesc, KHZL_LABELDESC == 24);
khz_check(lcallinfo, KHZL_CALLINFO == 64);
khz_check(llx, KHZL_LX == 208);
khz_check(llg, KHZL_LG == 1648);
khz_check(ltshdr, KHZL_TSHDR == 24);
khz_check(lud0hdr, KHZL_UD0HDR == 32);
khz_check(ludhdr, KHZL_UDHDR == 40);
khz_check(lcclhdr, KHZL_CCLHDR == 32);
khz_check(llclhdr, KHZL_LCLHDR == 32);
khz_check(ludpayload, KHZL_UDPAYLOAD == 64);
/*
** (b) On a target with 64-bit pointers and 'size_t' (LP64, and Windows'
** LLP64, whose Lua structs have the same layout: Lua's structs hold no
** 'long'), every constant is the real 'sizeof'/'offsetof' of what it stands
** for, less the host bookkeeping words of KHZ 33/34 (lkhzmem.h): 'Table' is
** 64 bytes real (56 + the creation id), 'LX' 216 (208 + the id), 'LG' 1672
** (1648 + the id, 'khzseq' and 'khzmemcap'). So logical accounting is real
** accounting there except for those words and full-userdata payloads. A
** layout change (a new field, another LUA_EXTRASPACE) is a compile error
** here, not a silent drift between targets.
*/
#define KHZ_LP64	(sizeof(void *) == 8 && sizeof(size_t) == 8)
khz_check(ptr, !KHZ_LP64 || KHZL_PTR == sizeof(void *));
khz_check(table, !KHZ_LP64 || KHZL_TABLE + KHZ_IDWORD_TABLE == sizeof(Table));
khz_check(upval, !KHZ_LP64 || KHZL_UPVAL == sizeof(UpVal));
khz_check(proto, !KHZ_LP64 || KHZL_PROTO == sizeof(Proto));
khz_check(locvar, !KHZ_LP64 || KHZL_LOCVAR == sizeof(LocVar));
khz_check(upvaldesc, !KHZ_LP64 || KHZL_UPVALDESC == sizeof(Upvaldesc));
khz_check(labeldesc, !KHZ_LP64 || KHZL_LABELDESC == sizeof(Labeldesc));
khz_check(callinfo, !KHZ_LP64 || KHZL_CALLINFO == sizeof(CallInfo));
khz_check(lx, !KHZ_LP64 || KHZL_LX + KHZ_IDWORD_LX == sizeof(LX));
khz_check(lg, !KHZ_LP64 || KHZL_LG + KHZ_HOSTWORDS_LG == sizeof(LG));
khz_check(tshdr, !KHZ_LP64 || KHZL_TSHDR == offsetof(TString, contents));
khz_check(ud0hdr, !KHZ_LP64 || KHZL_UD0HDR == offsetof(Udata0, bindata));
khz_check(udhdr, !KHZ_LP64 || KHZL_UDHDR == offsetof(Udata, uv));
khz_check(cclhdr, !KHZ_LP64 || KHZL_CCLHDR == offsetof(CClosure, upvalue));
khz_check(lclhdr, !KHZ_LP64 || KHZL_LCLHDR == offsetof(LClosure, upvals));


/*
** A macro to create a "random" seed when a state is created;
** the seed is used to randomize string hashes.
*/
/* KHZ: fixed seed, so string hashing and 'pairs' order are reproducible */
#define luai_makeseed(L)	(cast_void(L), cast_uint(0x4B485A31))

#if !defined(luai_makeseed)

#include <time.h>

/*
** Compute an initial seed with some level of randomness.
** Rely on Address Space Layout Randomization (if present) and
** current time.
*/
#define addbuff(b,p,e) \
  { size_t t = cast_sizet(e); \
    memcpy(b + p, &t, sizeof(t)); p += sizeof(t); }

static unsigned int luai_makeseed (lua_State *L) {
  char buff[3 * sizeof(size_t)];
  unsigned int h = cast_uint(time(NULL));
  int p = 0;
  addbuff(buff, p, L);  /* heap variable */
  addbuff(buff, p, &h);  /* local variable */
  addbuff(buff, p, &lua_newstate);  /* public function */
  lua_assert(p == sizeof(buff));
  return luaS_hash(buff, p, h);
}

#endif


/*
** set GCdebt to a new value keeping the value (totalbytes + GCdebt)
** invariant (and avoiding underflows in 'totalbytes')
*/
void luaE_setdebt (global_State *g, l_mem debt) {
  l_mem tb = gettotalbytes(g);
  lua_assert(tb > 0);
  if (debt < tb - MAX_LMEM)
    debt = tb - MAX_LMEM;  /* will make 'totalbytes == MAX_LMEM' */
  g->totalbytes = tb - debt;
  g->GCdebt = debt;
}


LUA_API int lua_setcstacklimit (lua_State *L, unsigned int limit) {
  UNUSED(L); UNUSED(limit);
  return LUAI_MAXCCALLS;  /* warning?? */
}


CallInfo *luaE_extendCI (lua_State *L, int err) {
  CallInfo *ci;
  ci = luaM_reallocvectorl(L, NULL, 0, 1, CallInfo,
                           KHZL_CALLINFO);  /* KHZ 33 */
  if (l_unlikely(ci == NULL)) {  /* allocation failed? */
    if (err)
      luaM_error(L);  /* raise the error */
    return NULL;  /* else only report it */
  }
  ci->next = L->ci->next;
  ci->previous = L->ci;
  L->ci->next = ci;
  if (ci->next)
    ci->next->previous = ci;
  ci->u.l.trap = 0;
  L->nci++;
  return ci;
}


/*
** free all CallInfo structures not in use by a thread
*/
static void freeCI (lua_State *L) {
  CallInfo *ci = L->ci;
  CallInfo *next = ci->next;
  ci->next = NULL;
  while ((ci = next) != NULL) {
    next = ci->next;
    luaM_freel(L, ci, KHZL_CALLINFO);  /* KHZ 33 */
    L->nci--;
  }
}


/*
** free half of the CallInfo structures not in use by a thread,
** keeping the first one.
*/
void luaE_shrinkCI (lua_State *L) {
  CallInfo *ci = L->ci->next;  /* first free CallInfo */
  CallInfo *next;
  if (ci == NULL)
    return;  /* no extra elements */
  while ((next = ci->next) != NULL) {  /* two extra elements? */
    CallInfo *next2 = next->next;  /* next's next */
    ci->next = next2;  /* remove next from the list */
    L->nci--;
    luaM_freel(L, next, KHZL_CALLINFO);  /* free next (KHZ 33) */
    if (next2 == NULL)
      break;  /* no more elements */
    else {
      next2->previous = ci;
      ci = next2;  /* continue */
    }
  }
}


/*
** Called when 'getCcalls(L)' larger or equal to LUAI_MAXCCALLS.
** If equal, raises an overflow error. If value is larger than
** LUAI_MAXCCALLS (which means it is handling an overflow) but
** not much larger, does not report an error (to allow overflow
** handling to work).
*/
void luaE_checkcstack (lua_State *L) {
  if (getCcalls(L) == LUAI_MAXCCALLS)
    luaG_runerror(L, "C stack overflow");
  else if (getCcalls(L) >= (LUAI_MAXCCALLS / 10 * 11))
    luaD_errerr(L);  /* error while handling stack error */
}


LUAI_FUNC void luaE_incCstack (lua_State *L) {
  L->nCcalls++;
  if (l_unlikely(getCcalls(L) >= LUAI_MAXCCALLS))
    luaE_checkcstack(L);
}


static void stack_init (lua_State *L1, lua_State *L) {
  int i; CallInfo *ci;
  /* initialize stack array */
  L1->stack.p = luaM_newvector(L, BASIC_STACK_SIZE + EXTRA_STACK, StackValue);
  L1->tbclist.p = L1->stack.p;
  for (i = 0; i < BASIC_STACK_SIZE + EXTRA_STACK; i++)
    setnilvalue(s2v(L1->stack.p + i));  /* erase new stack */
  L1->top.p = L1->stack.p;
  L1->stack_last.p = L1->stack.p + BASIC_STACK_SIZE;
  /* initialize first ci */
  ci = &L1->base_ci;
  ci->next = ci->previous = NULL;
  ci->callstatus = CIST_C;
  ci->func.p = L1->top.p;
  ci->u.c.k = NULL;
  ci->nresults = 0;
  setnilvalue(s2v(L1->top.p));  /* 'function' entry for this 'ci' */
  L1->top.p++;
  ci->top.p = L1->top.p + LUA_MINSTACK;
  L1->ci = ci;
}


static void freestack (lua_State *L) {
  if (L->stack.p == NULL)
    return;  /* stack not completely built yet */
  L->ci = &L->base_ci;  /* free the entire 'ci' list */
  freeCI(L);
  lua_assert(L->nci == 0);
  luaM_freearray(L, L->stack.p, stacksize(L) + EXTRA_STACK);  /* free stack */
}


/*
** Create registry table and its predefined values
*/
static void init_registry (lua_State *L, global_State *g) {
  /* create registry */
  Table *registry = luaH_new(L);
  sethvalue(L, &g->l_registry, registry);
  luaH_resize(L, registry, LUA_RIDX_LAST, 0);
  /* registry[LUA_RIDX_MAINTHREAD] = L */
  setthvalue(L, &registry->array[LUA_RIDX_MAINTHREAD - 1], L);
  /* registry[LUA_RIDX_GLOBALS] = new table (table of globals) */
  sethvalue(L, &registry->array[LUA_RIDX_GLOBALS - 1], luaH_new(L));
}


/*
** open parts of the state that may cause memory-allocation errors.
*/
static void f_luaopen (lua_State *L, void *ud) {
  global_State *g = G(L);
  UNUSED(ud);
  stack_init(L, L);  /* init stack */
  init_registry(L, g);
  luaS_init(L);
  luaT_init(L);
  luaX_init(L);
  g->gcstp = 0;  /* allow gc */
  setnilvalue(&g->nilvalue);  /* now state is complete */
  luai_userstateopen(L);
}


/*
** preinitialize a thread with consistent values without allocating
** any memory (to avoid errors)
*/
static void preinit_thread (lua_State *L, global_State *g) {
  G(L) = g;
  L->stack.p = NULL;
  L->ci = NULL;
  L->nci = 0;
  L->twups = L;  /* thread has no upvalues */
  L->nCcalls = 0;
  L->errorJmp = NULL;
  L->hook = NULL;
  L->hookmask = 0;
  L->basehookcount = 0;
  L->allowhook = 1;
  resethookcount(L);
  L->openupval = NULL;
  L->status = LUA_OK;
  L->errfunc = 0;
  L->oldpc = 0;
}


static void close_state (lua_State *L) {
  global_State *g = G(L);
  if (!completestate(g))  /* closing a partially built state? */
    luaC_freeallobjects(L);  /* just collect its objects */
  else {  /* closing a fully built state */
    L->ci = &L->base_ci;  /* unwind CallInfo list */
    L->errfunc = 0;   /* stack unwind can "throw away" the error function */
    luaD_closeprotected(L, 1, LUA_OK);  /* close all upvalues */
    L->top.p = L->stack.p + 1;  /* empty the stack to run finalizers */
    luaC_freeallobjects(L);  /* collect all objects */
    luai_userstateclose(L);
  }
  luaM_freearrayl(L, G(L)->strt.hash, G(L)->strt.size,
                  KHZL_PTR);  /* KHZ 33 */
  if (luaS_khzowner == g) {  /* KHZ: drop the pending cost of a dying state */
    luaS_khzowner = NULL;
    luaS_khzpending = 0;
  }
  freestack(L);
  lua_assert(gettotalbytes(g) == KHZL_LG);  /* KHZ 33 */
  (*g->frealloc)(g->ud, fromstate(L), sizeof(LG), 0);  /* free main block */
}


LUA_API lua_State *lua_newthread (lua_State *L) {
  global_State *g = G(L);
  GCObject *o;
  lua_State *L1;
  lua_lock(L);
  luaC_checkGC(L);
  /* create new thread */
  o = luaC_newobjdtl(L, LUA_TTHREAD, sizeof(LX), offsetof(LX, l),
                     KHZL_LX);  /* KHZ 33 */
  L1 = gco2th(o);
  khz_setid(g, L1);  /* KHZ 34 */
  /* anchor it on L stack */
  setthvalue2s(L, L->top.p, L1);
  api_incr_top(L);
  preinit_thread(L1, g);
  L1->hookmask = L->hookmask;
  L1->basehookcount = L->basehookcount;
  L1->hook = L->hook;
  resethookcount(L1);
  /* initialize L1 extra space */
  memcpy(lua_getextraspace(L1), lua_getextraspace(g->mainthread),
         LUA_EXTRASPACE);
  luai_userstatethread(L, L1);
  stack_init(L1, L);  /* init stack */
  lua_unlock(L);
  return L1;
}


void luaE_freethread (lua_State *L, lua_State *L1) {
  LX *l = fromstate(L1);
  luaF_closeupval(L1, L1->stack.p);  /* close all upvalues */
  lua_assert(L1->openupval == NULL);
  luai_userstatefree(L, L1);
  freestack(L1);
  luaM_freel(L, l, KHZL_LX);  /* KHZ 33 */
}


int luaE_resetthread (lua_State *L, int status) {
  CallInfo *ci = L->ci = &L->base_ci;  /* unwind CallInfo list */
  setnilvalue(s2v(L->stack.p));  /* 'function' entry for basic 'ci' */
  ci->func.p = L->stack.p;
  ci->callstatus = CIST_C;
  if (status == LUA_YIELD)
    status = LUA_OK;
  L->status = LUA_OK;  /* so it can run __close metamethods */
  L->errfunc = 0;   /* stack unwind can "throw away" the error function */
  status = luaD_closeprotected(L, 1, status);
  if (status != LUA_OK)  /* errors? */
    luaD_seterrorobj(L, status, L->stack.p + 1);
  else
    L->top.p = L->stack.p + 1;
  ci->top.p = L->top.p + LUA_MINSTACK;
  luaD_reallocstack(L, cast_int(ci->top.p - L->stack.p), 0);
  return status;
}


LUA_API int lua_closethread (lua_State *L, lua_State *from) {
  int status;
  lua_lock(L);
  L->nCcalls = (from) ? getCcalls(from) : 0;
  status = luaE_resetthread(L, L->status);
  lua_unlock(L);
  return status;
}


/*
** Deprecated! Use 'lua_closethread' instead.
*/
LUA_API int lua_resetthread (lua_State *L) {
  return lua_closethread(L, NULL);
}


LUA_API lua_State *lua_newstate (lua_Alloc f, void *ud) {
  int i;
  lua_State *L;
  global_State *g;
  LG *l = cast(LG *, (*f)(ud, NULL, LUA_TTHREAD, sizeof(LG)));
  if (l == NULL) return NULL;
  L = &l->l.l;
  g = &l->g;
  L->tt = LUA_VTHREAD;
  g->currentwhite = bitmask(WHITE0BIT);
  L->marked = luaC_white(g);
  preinit_thread(L, g);
  g->allgc = obj2gco(L);  /* by now, only object is the main thread */
  L->next = NULL;
  incnny(L);  /* main thread is always non yieldable */
  g->frealloc = f;
  g->ud = ud;
  g->warnf = NULL;
  g->ud_warn = NULL;
  g->mainthread = L;
  g->seed = luai_makeseed(L);
  g->khzbudget = LUA_MAXINTEGER / 4;  /* KHZ: unlimited until the host sets it */
  g->khzpending = 0;  /* KHZ */
  L->khzid = 0;  /* KHZ 34: the main thread has id 0 ... */
  g->khzseq = 1;  /* KHZ 34: ... set before anything creates an object */
  g->khzmemcap = 0;  /* KHZ 33: no logical cap until the host sets one */
  g->gcstp = GCSTPGC;  /* no GC while building state */
  g->strt.size = g->strt.nuse = 0;
  g->strt.hash = NULL;
  setnilvalue(&g->l_registry);
  g->panic = NULL;
  g->gcstate = GCSpause;
  g->gckind = KGC_INC;
  g->gcstopem = 0;
  g->gcemergency = 0;
  g->finobj = g->tobefnz = g->fixedgc = NULL;
  g->firstold1 = g->survival = g->old1 = g->reallyold = NULL;
  g->finobjsur = g->finobjold1 = g->finobjrold = NULL;
  g->sweepgc = NULL;
  g->gray = g->grayagain = NULL;
  g->weak = g->ephemeron = g->allweak = NULL;
  g->twups = NULL;
  g->totalbytes = KHZL_LG;  /* KHZ 33: logical size of the main block */
  g->GCdebt = 0;
  g->lastatomic = 0;
  setivalue(&g->nilvalue, 0);  /* to signal that state is not yet built */
  setgcparam(g->gcpause, LUAI_GCPAUSE);
  setgcparam(g->gcstepmul, LUAI_GCMUL);
  g->gcstepsize = LUAI_GCSTEPSIZE;
  setgcparam(g->genmajormul, LUAI_GENMAJORMUL);
  g->genminormul = LUAI_GENMINORMUL;
  for (i=0; i < LUA_NUMTAGS; i++) g->mt[i] = NULL;
  if (luaD_rawrunprotected(L, f_luaopen, NULL) != LUA_OK) {
    /* memory allocation error: free partial state */
    close_state(L);
    L = NULL;
  }
  return L;
}


LUA_API void lua_close (lua_State *L) {
  lua_lock(L);
  L = G(L)->mainthread;  /* only the main thread can be closed */
  close_state(L);
}


void luaE_warning (lua_State *L, const char *msg, int tocont) {
  lua_WarnFunction wf = G(L)->warnf;
  if (wf != NULL)
    wf(G(L)->ud_warn, msg, tocont);
}


/*
** Generate a warning from an error message
*/
void luaE_warnerror (lua_State *L, const char *where) {
  TValue *errobj = s2v(L->top.p - 1);  /* error object */
  const char *msg = (ttisstring(errobj))
                  ? getstr(tsvalue(errobj))
                  : "error object is not a string";
  /* produce warning "error in %s (%s)" (where, msg) */
  luaE_warning(L, "error in ", 1);
  luaE_warning(L, where, 1);
  luaE_warning(L, " (", 1);
  luaE_warning(L, msg, 1);
  luaE_warning(L, ")", 0);
}



/* KHZ: cost budget shared with the host's count hook (see lua.h) */
LUA_API void lua_khzsetbudget (lua_State *L, lua_Integer n) {
  luaS_khzown(G(L));
  G(L)->khzbudget = n;
  luaS_khzpending = 0;  /* a fresh budget starts with no pending cost */
}


LUA_API lua_Integer lua_khzspend (lua_State *L, lua_Integer n) {
  global_State *g = G(L);
  luaS_khzown(g);  /* KHZ: another state's pending cost stays parked */
  if (luaS_khzpending > 0) {  /* take the compares charged without a state */
    n = (n > LUA_MAXINTEGER / 4) ? n : n + luaS_khzpending;
    luaS_khzpending = 0;
  }
  if (g->khzbudget > LUA_MININTEGER / 2)
    g->khzbudget -= (n > LUA_MAXINTEGER / 4) ? LUA_MAXINTEGER / 4 : n;
  return g->khzbudget;
}


LUA_API void lua_khzcharge (lua_State *L, lua_Integer n) {
  /* Raise only when the budget runs out: once it is negative the count hook
     fails every instruction, and raising again from C (e.g. while a message
     handler builds a traceback) would only nest errors. */
  if (n > 0 && G(L)->khzbudget >= 0 && lua_khzspend(L, n) < 0) {
    if (L->hook != NULL && (L->hookmask & LUA_MASKCOUNT))
      lua_sethook(L, L->hook, L->hookmask, 1);  /* fail fast from now on */
    luaG_runerror(L, "instruction budget exceeded");
  }
}


/*
** KHZ 39: instructions the count hook still has to count down before it
** fires next ('L->hookcount'); with 'lua_gethookcount' (the base interval)
** the host derives the instructions run since the last hook call, the final
** partial interval of a callback (D45). Read-only; allocates nothing.
*/
LUA_API int lua_khzhookleft (lua_State *L) {
  return L->hookcount;
}


/*
** KHZ: charge 'n' without raising (for code that must not throw, such as
** allocation retries, table resizes and 'lua_next'); once the budget is
** negative the count hook fires on the next instruction and aborts there.
*/
void luaE_khzdefer (lua_State *L, lua_Integer n) {
  if (n > 0 && lua_khzspend(L, n) < 0 &&
      L->hook != NULL && (L->hookmask & LUA_MASKCOUNT))
    lua_sethook(L, L->hook, L->hookmask, 1);
}


/*
** KHZ 33: the logical heap cap in bytes (0: none), see lmem.c. Returns the
** previous cap. The heap may already be larger than a new cap: then every
** allocation that grows it fails until enough is freed.
*/
LUA_API size_t lua_khzsetmemcap (lua_State *L, size_t cap) {
  global_State *g = G(L);
  size_t old = cast_sizet(g->khzmemcap);
  g->khzmemcap = cast(lu_mem, cap);
  return old;
}


/*
** KHZ 33: the accounted (logical, LP64) heap in bytes: what the cap, the GC
** debt and LUA_GCCOUNT see. Allocates nothing; valid at any time.
*/
LUA_API size_t lua_khzmemused (lua_State *L) {
  return cast_sizet(gettotalbytes(G(L)));
}


/*
** KHZ 33: auxiliary-library buffers (lauxlib 'resizebox') allocate through
** the core, so their bytes are part of the accounted heap and of the logical
** cap (they used to call the allocation function directly, which only the
** host's allocator counted). Same contract as 'lua_Alloc' ('nsize' 0 frees
** and returns NULL; NULL when the allocation fails, after an emergency
** collection); never raises.
*/
LUA_API void *lua_khzrealloc (lua_State *L, void *block, size_t osize,
                              size_t nsize) {
  void *p;
  lua_lock(L);
  p = luaM_realloc_(L, block, osize, nsize);
  lua_unlock(L);
  return p;
}
