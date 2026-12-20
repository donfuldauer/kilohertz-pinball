/*
** KHZ 30 (web, KP-073): number conversions that give the same result on
** every target (third_party/lua-src/KHZ_PATCHES.md, patch 30).
**
** khz_strx2number: hexadecimal numerals ("0x1.8p3"), correctly rounded
**   (round to nearest, ties to even), overflow to +-HUGE_VAL. Replaces the
**   C99 'strtod' Lua uses for them: wasi-libc's (musl with 128-bit long
**   double) is off by one ulp for mantissas longer than about 15 hex digits,
**   and glibc 2.39's is wrong for a few long subnormal numerals (4 in
**   2 000 000 random inputs; Python's float.fromhex agrees with this
**   function), so the same source constant could differ between targets.
**   The end pointer is the one strtod gives for every numeral Lua accepts.
**
** khz_number2strx: '%a'/'%A' formatting with glibc's output on every
**   target, for every value class (normal, zero, subnormal, infinity, NaN),
**   written here without any printf call (#305 KP-140). The C libraries
**   disagree: Apple's libc rounds the tie "%.0a" of 1.5 to "0x1p+0" (glibc
**   "0x2p+0"), musl and Apple's libc normalise subnormals to
**   "0x1.<hex>p-10xx" (glibc "0x0.<hex>p-1022").
**
** khz_nonfinite2str: the text of an infinity or a NaN under any float
**   conversion ('%e' '%f' '%g' '%a' and upper-case forms, and
**   LUA_NUMBER_FMT), with glibc's output on every target and no printf call
**   (#305 KP-140, KHZ 36): Apple's libc drops the '+' and ' ' flags for a
**   NaN, and the MSVC UCRT writes a signalling NaN as "nan(snan)".
**
** Plain C99, double ('lua_Number') only. Both functions read only up to
** the terminating '\0' of their text argument and write at most 'sz' bytes.
*/

#define lkhznum_c
#define LUA_CORE

#include "lprefix.h"

#include <float.h>
#include <limits.h>
#include <locale.h>
#include <math.h>
#include <string.h>

#include "lua.h"

#include "lctype.h"
#include "lobject.h"


static int khz_hexval (int c) {
  if (lisdigit(c)) return c - '0';
  return (ltolower(c) - 'a') + 10;
}


lua_Number khz_strx2number (const char *s, char **endptr) {
  const char *p = s;
  int neg = 0, any = 0, dot = 0, sticky = 0;
  unsigned long long m = 0;  /* significant bits read (< 2^61) */
  /* Keep mantissa shifts wide even on targets with 32-bit long. Leave
     room for the last decimal step and the addition below. */
  const long long shiftmax = LLONG_MAX / 16;
  long long e = 0;  /* binary exponent of the last digit of 'm' */
  int nb, keep, drop;
  long long top;
  while (lisspace(cast_uchar(*p))) p++;
  if (*p == '-') { neg = 1; p++; }
  else if (*p == '+') p++;
  if (!(p[0] == '0' && (p[1] == 'x' || p[1] == 'X'))) {
    *endptr = (char *)s;  /* not a hexadecimal numeral */
    return 0;
  }
  p += 2;
  for (;; p++) {
    int d;
    if (*p == '.') {
      if (dot) break;
      dot = 1;
      continue;
    }
    if (!lisxdigit(cast_uchar(*p))) break;
    d = khz_hexval(cast_uchar(*p));
    any = 1;
    if (m < (1ULL << 57)) {
      m = m * 16 + (unsigned)d;
      if (dot && e > -shiftmax) e -= 4;
    }
    else {  /* beyond 57 bits: only whether anything is nonzero matters */
      sticky |= (d != 0);
      if (!dot && e < shiftmax) e += 4;
    }
  }
  if (!any) {  /* "0x" with no digit: no hexadecimal conversion */
    *endptr = (char *)s;
    return 0;
  }
  if (*p == 'p' || *p == 'P') {  /* optional binary exponent */
    const char *q = p + 1;
    int eneg = 0;
    /* A long mantissa may cancel either sign of exponent. Once x
       exceeds the whole shift by two binary64 exponent ranges, even
       cancellation plus all 61 mantissa bits cannot affect the result.
       Keep consuming digits so the end pointer is still exact. */
    const long long limit = (e < 0 ? -e : e) + 2 * DBL_MAX_EXP;
    long long x = 0;
    if (*q == '-') { eneg = 1; q++; }
    else if (*q == '+') q++;
    if (lisdigit(cast_uchar(*q))) {
      while (lisdigit(cast_uchar(*q))) {
        if (x < limit) x = x * 10 + (*q - '0');
        q++;
      }
      e += eneg ? -x : x;
      p = q;
    }  /* else the 'p' is not part of the numeral (as with strtod) */
  }
  *endptr = (char *)p;
  if (m == 0) return neg ? -(lua_Number)0 : (lua_Number)0;
  for (nb = 0; nb < 64 && (m >> nb) != 0; nb++) {}
  top = e + nb - 1;  /* exponent of the leading bit */
  if (top > DBL_MAX_EXP)  /* far too large */
    return neg ? -(lua_Number)HUGE_VAL : (lua_Number)HUGE_VAL;
  if (top >= DBL_MIN_EXP - 1)
    keep = DBL_MANT_DIG;  /* normal */
  else if (top >= DBL_MIN_EXP - DBL_MANT_DIG - 2)
    keep = DBL_MANT_DIG - (int)((DBL_MIN_EXP - 1) - top);  /* subnormal */
  else
    return neg ? -(lua_Number)0 : (lua_Number)0;  /* below half the least subnormal */
  drop = nb - keep;
  if (drop > 0) {
    unsigned long long kept, rem, half;
    int up;
    if (keep <= 0) {  /* every bit is dropped: compare with half the least subnormal */
      /* value = m * 2^e, half of 2^(DBL_MIN_EXP - DBL_MANT_DIG) */
      kept = 0;
      if (keep == 0) {  /* top == least-subnormal exponent - 1: value in [half, 1) ulp */
        unsigned long long lead = 1ULL << (nb - 1);
        up = (m != lead) || sticky;  /* exactly half: ties to even (0) */
      }
      else
        up = 0;
      return (neg ? -1 : 1) * l_mathop(ldexp)((lua_Number)up,
                                            DBL_MIN_EXP - DBL_MANT_DIG);
    }
    kept = m >> drop;
    rem = m & ((1ULL << drop) - 1);
    half = 1ULL << (drop - 1);
    up = rem > half || (rem == half && (sticky || (kept & 1)));
    kept += (unsigned)up;
    return (neg ? -1 : 1) * l_mathop(ldexp)((lua_Number)kept, (int)(e + drop));
  }
  return (neg ? -1 : 1) * l_mathop(ldexp)((lua_Number)m, (int)e);
}


/*
** Largest width or precision handled here: Lua's 'checkformat' allows at
** most two digits each. A longer field (never produced by Lua) is clamped
** to this value, so 'out' below cannot overflow and nothing ever reaches
** the C library's printf.
*/
#define KHZ_MAXFIELD	99

/* longest text: width KHZ_MAXFIELD, or sign + "0x" + "1." + KHZ_MAXFIELD
** digits + "p-1022" (110 characters), whichever is larger */
#define KHZ_STRXBUF	(KHZ_MAXFIELD + 32)


/*
** Text of a non-finite 'x' as glibc writes it for the conversion 'fmt' (a
** Lua-checked spec such as "%+08.3f", or LUA_NUMBER_FMT): "inf" or "nan"
** ("INF", "NAN" for an upper-case conversion letter), preceded by '-' when
** the sign bit is set (callers clear it for a NaN first, 'khz_nansign',
** KHZ 36), else '+' for the '+' flag, else ' ' for the ' ' flag. The '0'
** and '#' flags and the precision are ignored; the width (clamped to
** KHZ_MAXFIELD) pads with spaces, on the right with the '-' flag. Returns
** -1, writing nothing, when 'x' is finite. Otherwise writes at most 'sz'
** bytes, always NUL-terminated when 'sz' > 0, and returns the number of
** characters stored (without the NUL), as 'khz_number2strx' does.
*/
int khz_nonfinite2str (char *buff, int sz, const char *fmt, lua_Number x) {
  union { double d; unsigned long long u; } v;
  int left = 0, plus = 0, space = 0, width = 0, upper, len, pad, k = 0;
  char sign;
  const char *f = fmt, *s;
  char out[KHZ_MAXFIELD + 8];
  v.d = (double)x;
  if (((v.u >> 52) & 0x7ff) != 0x7ff) return -1;  /* finite */
  if (*f == '%') f++;
  for (;; f++) {  /* flags */
    if (*f == '-') left = 1;
    else if (*f == '+') plus = 1;
    else if (*f == ' ') space = 1;
    else if (*f != '#' && *f != '0') break;  /* '#' and '0': no effect */
  }
  while (*f >= '0' && *f <= '9') {  /* width, clamped: no int overflow */
    width = width * 10 + (*f - '0');
    if (width > KHZ_MAXFIELD) width = KHZ_MAXFIELD;
    f++;
  }
  if (*f == '.') {  /* precision: no effect */
    f++;
    while (*f >= '0' && *f <= '9') f++;
  }
  while (*f == 'l' || *f == 'L') f++;  /* length modifier */
  upper = (*f >= 'A' && *f <= 'Z');
  s = (v.u & 0x000fffffffffffffULL) != 0 ? (upper ? "NAN" : "nan")
                                         : (upper ? "INF" : "inf");
  sign = (v.u >> 63) ? '-' : plus ? '+' : space ? ' ' : '\0';
  len = 3 + (sign != '\0');
  pad = width > len ? width - len : 0;
  if (!left) { memset(out, ' ', (size_t)pad); k = pad; }
  if (sign != '\0') out[k++] = sign;
  memcpy(out + k, s, 3); k += 3;
  if (left) { memset(out + k, ' ', (size_t)pad); k += pad; }
  if (sz <= 0) return 0;
  if (k > sz - 1) k = sz - 1;  /* truncate, never past 'sz' */
  memcpy(buff, out, (size_t)k);
  buff[k] = '\0';
  return k;
}


/*
** Writes 'e' as 'p' or 'P', a sign (always) and its decimal digits, with no
** padding (|e| <= 1023 here); returns the number of characters written.
*/
static int khz_putexp (char *out, int upper, long e) {
  char rev[8];
  int n = 0, k = 0;
  unsigned long u = e < 0 ? (unsigned long)(-e) : (unsigned long)e;
  out[k++] = upper ? 'P' : 'p';
  out[k++] = e < 0 ? '-' : '+';
  do {  /* at most 4 digits */
    rev[n++] = (char)('0' + (int)(u % 10));
    u /= 10;
  } while (u != 0 && n < (int)sizeof(rev));
  while (n > 0) out[k++] = rev[--n];
  return k;
}


/*
** '%a'/'%A' with glibc's text for every value class, written here (no
** printf at all, so the text is the same on every target):
**   normal     [-]0x1.<hex>p<+|-><decimal exponent>
**   subnormal  [-]0x0.<hex>p-1022
**   zero       [-]0x0p+0
**   inf, NaN   written by 'khz_nonfinite2str' (one implementation of
**              non-finite text): [-]inf, [-]nan (INF, NAN for '%A'); the
**              '0' flag pads with spaces; the sign of a NaN is printed
**              (callers pass 'khz_nansign(n)', KHZ 36).
** Without a precision the fraction drops its trailing zeros. A precision
** below 13 rounds to nearest, ties to even on the last kept digit (the
** leading digit for precision 0); a carry out of the fraction increments the
** leading digit (0x1.f -> 0x2, never renormalised). A larger precision pads
** with zeros. Flags '-', '+', ' ', '#', '0', a width and a precision of up
** to KHZ_MAXFIELD (larger ones are clamped). At most 'sz' bytes are written,
** always NUL-terminated when 'sz' > 0; the result is the number of
** characters stored (without the NUL), so it is always below 'sz'.
*/
int khz_number2strx (char *buff, int sz, const char *fmt, lua_Number x) {
  int left = 0, plus = 0, space = 0, alt = 0, zero = 0, width = 0, prec = -1;
  int upper, i, nd, np = 0, nb = 0, len, pad, k = 0;
  const char *f = fmt;
  char pre[4];  /* sign and "0x" */
  char body[KHZ_STRXBUF];  /* digits, point and exponent (or inf/nan) */
  char out[KHZ_STRXBUF];
  union { double d; unsigned long long u; } v;
  unsigned long long frac;
  unsigned int bexp;
  len = khz_nonfinite2str(buff, sz, fmt, x);
  if (len >= 0) return len;  /* inf or NaN */
  /* parse "%[flags][width][.prec]a" */
  if (*f == '%') f++;
  for (;; f++) {
    if (*f == '-') left = 1;
    else if (*f == '+') plus = 1;
    else if (*f == ' ') space = 1;
    else if (*f == '#') alt = 1;
    else if (*f == '0') zero = 1;
    else break;
  }
  while (*f >= '0' && *f <= '9') {  /* clamped: no int overflow */
    width = width * 10 + (*f - '0');
    if (width > KHZ_MAXFIELD) width = KHZ_MAXFIELD;
    f++;
  }
  if (*f == '.') {
    f++;
    prec = 0;
    while (*f >= '0' && *f <= '9') {
      prec = prec * 10 + (*f - '0');
      if (prec > KHZ_MAXFIELD) prec = KHZ_MAXFIELD;
      f++;
    }
  }
  upper = (*f == 'A');
  v.d = (double)x;
  bexp = (unsigned int)((v.u >> 52) & 0x7ff);
  frac = v.u & 0x000fffffffffffffULL;
  if (v.u >> 63) pre[np++] = '-';
  else if (plus) pre[np++] = '+';
  else if (space) pre[np++] = ' ';
  {  /* finite: inf and NaN were handled above */
    char digits[13];
    int leading = (bexp != 0);  /* 1 for normal, 0 for subnormal and zero */
    long e = bexp != 0 ? (long)bexp - 1023 : (frac != 0 ? -1022 : 0);
    for (i = 0; i < 13; i++)
      digits[i] = (char)((frac >> (48 - 4 * i)) & 0xf);
    nd = 13;
    if (prec < 0) {  /* shortest exact: drop trailing zeros */
      while (nd > 0 && digits[nd - 1] == 0) nd--;
    }
    else {
      if (prec < 13) {  /* round to 'prec' digits, ties to even (glibc) */
        int last = prec > 0 ? digits[prec - 1] : leading;
        int next = digits[prec];
        int more = (next & 7) != 0;
        for (i = prec + 1; i < 13; i++) more |= (digits[i] != 0);
        if (next >= 8 && ((last & 1) || more)) {  /* round up, with carry */
          for (i = prec - 1; i >= 0; i--) {
            if (++digits[i] < 16) break;
            digits[i] = 0;
          }
          if (i < 0) leading++;  /* 0x1.f... -> 0x2 (glibc keeps it) */
        }
      }
      nd = prec;  /* digits beyond the 13th are zeros */
    }
    pre[np++] = '0';
    pre[np++] = upper ? 'X' : 'x';
    body[nb++] = (char)('0' + leading);  /* 0, 1 or 2 */
    if (nd > 0 || alt) body[nb++] = lua_getlocaledecpoint();
    for (i = 0; i < nd; i++) {
      int d = i < 13 ? digits[i] : 0;
      body[nb++] = (char)(d < 10 ? '0' + d : (upper ? 'A' : 'a') + d - 10);
    }
    nb += khz_putexp(body + nb, upper, e);
  }
  len = np + nb;
  pad = width > len ? width - len : 0;
  if (!left && !zero) { memset(out, ' ', (size_t)pad); k = pad; }
  memcpy(out + k, pre, (size_t)np); k += np;
  if (!left && zero) { memset(out + k, '0', (size_t)pad); k += pad; }
  memcpy(out + k, body, (size_t)nb); k += nb;
  if (left) { memset(out + k, ' ', (size_t)pad); k += pad; }
  if (sz <= 0) return 0;
  if (k > sz - 1) k = sz - 1;  /* truncate, never past 'sz' */
  memcpy(buff, out, (size_t)k);
  buff[k] = '\0';
  return k;
}


/*
** KHZ 36 (#305 round 4): the C rule for '%g' and '%G' without the '#' flag,
** applied to text the C library already wrote. Apple's libc leaves trailing
** fraction zeros in exponent style for some exact integers ("%g" of
** -2271800.0 gives "-2.27180e+06", glibc "-2.2718e+06"); C requires them,
** and a point with no fraction digit after it, to be removed.
**   'buff[0..len)' is the C library's text for the BARE spec of 'fmt': the
**   caller removed the width and the '-' and '0' flags (and kept '+', ' ',
**   the precision and any length modifier), so 'buff' holds an optional sign
**   followed by the digits, never padding. 'fmt' is the original Lua-checked
**   spec ("%+012.5g", "%-12G", LUA_NUMBER_FMT ...).
**   Returns 'len' unchanged (no-op) for a conversion other than 'g'/'G', for
**   the '#' flag and for non-finite text (written by 'khz_nonfinite2str').
**   Otherwise strips trailing zeros of the mantissa's fraction (before an
**   'e'/'E' exponent, which is kept as it is, or at the end) and then a bare
**   point; text without a point ("100", "1e+06") is never touched. Then
**   applies the width (clamped to KHZ_MAXFIELD) as glibc does: spaces on the
**   left; spaces on the right with '-' ('-' wins over '0'); with '0', zeros
**   after the sign (or the space of the ' ' flag), before the first digit.
** On glibc's text with no width this changes nothing. Works in place, writes
** at most 'sz' bytes, always NUL-terminated when 'sz' > 0, and returns the
** number of characters stored (truncated at 'sz' - 1 like the helpers
** above). Every loop is bounded by 'len' < 'sz' or by KHZ_MAXFIELD.
*/
int khz_gstrip (char *buff, int sz, int len, const char *fmt) {
  int left = 0, zero = 0, width = 0, i, m, t, dp, pad, ins, keep;
  const char *f = fmt;
  if (sz <= 0) return 0;
  if (len < 0) return len;  /* C library error: leave it to the caller */
  if (len > sz - 1) len = sz - 1;  /* only the stored characters */
  if (*f == '%') f++;
  for (;; f++) {  /* flags */
    if (*f == '-') left = 1;
    else if (*f == '0') zero = 1;
    else if (*f == '#') return len;  /* '#' keeps the zeros and the point */
    else if (*f != '+' && *f != ' ') break;
  }
  while (*f >= '0' && *f <= '9') {  /* width, clamped: no int overflow */
    width = width * 10 + (*f - '0');
    if (width > KHZ_MAXFIELD) width = KHZ_MAXFIELD;
    f++;
  }
  if (*f == '.') {  /* precision: already applied by the C library */
    f++;
    while (*f >= '0' && *f <= '9') f++;
  }
  while (*f == 'l' || *f == 'L') f++;  /* length modifier */
  if (*f != 'g' && *f != 'G') return len;  /* not a '%g' conversion */
  i = (len > 0 && (buff[0] == '-' || buff[0] == '+' || buff[0] == ' '));
  if (i >= len || !lisdigit(cast_uchar(buff[i])))
    return len;  /* inf or nan (or no digit): not touched */
  for (m = i; m < len && buff[m] != 'e' && buff[m] != 'E'; m++) {}
  for (dp = i; dp < m && lisdigit(cast_uchar(buff[dp])); dp++) {}
  if (dp < m) {  /* a decimal point at 'dp' (any locale character) */
    for (t = m; t > dp + 1 && buff[t - 1] == '0'; t--) {}
    if (t == dp + 1) t = dp;  /* no fraction digit left: drop the point */
    if (t < m) {
      memmove(buff + t, buff + m, (size_t)(len - m));
      len -= m - t;
    }
  }
  pad = width > len ? width - len : 0;
  if (left) {  /* truncated: keep the first 'sz' - 1 characters */
    if (pad > sz - 1 - len) pad = sz - 1 - len;
    memset(buff + len, ' ', (size_t)pad);
    len += pad;
  }
  else if (pad > 0) {
    ins = zero ? i : 0;  /* zeros go after the sign, spaces before it */
    if (pad > sz - 1 - ins) pad = sz - 1 - ins;  /* all of the room */
    keep = len - ins;  /* characters after the insertion point */
    if (keep > sz - 1 - ins - pad) keep = sz - 1 - ins - pad;
    memmove(buff + ins + pad, buff + ins, (size_t)keep);
    memset(buff + ins, zero ? '0' : ' ', (size_t)pad);
    len = ins + pad + keep;
  }
  buff[len] = '\0';
  return len;
}
