/* KP-073 (#167), REQ-WEB-005, SPEC D10 KHZ 30: black-box self-test of the
 * hexadecimal numeral reader and the '%a' formatter of the vendored Lua
 * (third_party/lua-src/lua-5.4.9/lkhznum.c) against glibc.
 *
 * Written by the Independent Tester from the brief alone; it compiles only
 * against the C ABI below (declared by the product in luaconf.h; lua.h is
 * included for lua_Number).
 *
 * Part 1 (random, the spike's numtest.c generator and draw order kept so the
 * same cases come out): N cases (default 2 000 000) from xorshift64 with seed
 * 0x853c49e6748fea9b. Each case
 *   - builds a random hexadecimal numeral and compares khz_strx2number with
 *     glibc strtod: value bits AND endptr;
 *   - draws a random double (2/3 subnormal, 1/3 any bit pattern; NaNs are
 *     skipped) and a random '%a'/'%A' format with random flags, width and
 *     precision, and compares khz_number2strx with snprintf: return value
 *     and text.
 *   Every parse mismatch is printed as
 *     PARSE_MISMATCH <numeral> glibc=<bits> khz=<bits>
 *   and must be one of the glibc-wrong vectors (argv[2]) with khz returning
 *   the vector's expected (Python float.fromhex) bits.
 * Part 2 (the glibc-wrong vectors file): khz_strx2number returns the
 *   expected bits for every vector (a), and glibc strtod returns different
 *   bits (b; when glibc agrees, a NOTE is printed and (b) is skipped).
 * Part 3 (fixed edge cases): expected bits computed independently (exact
 *   rational arithmetic, round to nearest, ties to even), plus '%a' of
 *   zeros and infinities with every flag against snprintf.
 *
 * usage: lkhznum_selftest <N> <glibc_wrong_subnormal_vectors.txt>
 * exit status 0 when every check holds; the last line is
 *   SELFTEST cases=<N> parse_mismatch=<n> endptr_mismatch=<n> format_mismatch=<n> ...
 */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "lua.h"

lua_Number khz_strx2number(const char *s, char **endptr);
int khz_number2strx(char *buff, int sz, const char *fmt, lua_Number x);

static uint64_t st = 0x853c49e6748fea9bULL;
static uint64_t rnd(void) {
  st ^= st << 13;
  st ^= st >> 7;
  st ^= st << 17;
  return st;
}

static uint64_t bits_of(double x) {
  uint64_t b;
  memcpy(&b, &x, 8);
  return b;
}

static double of_bits(uint64_t b) {
  double x;
  memcpy(&x, &b, 8);
  return x;
}

#define MAXV 64
static char vec_s[MAXV][128];
static uint64_t vec_want[MAXV];
static int vec_hit[MAXV];
static int nvec = 0;

static int load_vectors(const char *path) {
  FILE *f = fopen(path, "r");
  char line[512];
  if (!f) {
    printf("cannot open %s\n", path);
    return -1;
  }
  while (fgets(line, sizeof line, f)) {
    char s[128];
    unsigned long long want;
    if (line[0] == '#' || line[0] == '\n') continue;
    if (sscanf(line, "%127s %llx", s, &want) != 2 || nvec >= MAXV) {
      printf("bad vector line: %s", line);
      fclose(f);
      return -1;
    }
    strcpy(vec_s[nvec], s);
    vec_want[nvec] = (uint64_t)want;
    nvec++;
  }
  fclose(f);
  return nvec;
}

static int find_vector(const char *s) {
  for (int i = 0; i < nvec; i++)
    if (strcmp(vec_s[i], s) == 0) return i;
  return -1;
}

int main(int argc, char **argv) {
  long n = argc > 1 ? atol(argv[1]) : 2000000;
  long bad_parse = 0, bad_parse_unexplained = 0, bad_end = 0, bad_fmt = 0;
  long nsub = 0, nfmt = 0, bad_vec = 0, bad_edge = 0;
  char s[256], a[512], b[512], fmt[32];
  if (argc < 3 || load_vectors(argv[2]) < 0) {
    printf("usage: %s <N> <glibc_wrong_subnormal_vectors.txt>\n", argv[0]);
    return 2;
  }

  /* ---- Part 1: random cases (spike generator, draw order unchanged) ---- */
  for (long i = 0; i < n; i++) {
    int k = 0, nd = 1 + rnd() % 40, dotpos = rnd() % (nd + 2);
    if (rnd() % 4 == 0) s[k++] = '-';
    s[k++] = '0';
    s[k++] = (rnd() & 1) ? 'x' : 'X';
    if (rnd() % 8 == 0)
      for (int z = rnd() % 30; z > 0; z--) s[k++] = '0';
    for (int d = 0; d < nd; d++) {
      if (d == dotpos) s[k++] = '.';
      int v = (rnd() % 5 == 0) ? (rnd() % 2 ? 0 : 15) : (int)(rnd() % 16);
      s[k++] = "0123456789abcdef"[v];
    }
    if (rnd() % 6) k += sprintf(s + k, "p%d", (int)(rnd() % 2300) - 1150);
    s[k] = 0;
    char *e1, *e2;
    double x1 = strtod(s, &e1), x2 = khz_strx2number(s, &e2);
    if (bits_of(x1) != bits_of(x2)) {
      int vi = find_vector(s);
      printf("PARSE_MISMATCH %s glibc=%016llx khz=%016llx\n", s,
             (unsigned long long)bits_of(x1), (unsigned long long)bits_of(x2));
      bad_parse++;
      if (vi < 0 || vec_want[vi] != bits_of(x2) ||
          (bits_of(x2) & 0x7ff0000000000000ULL) != 0) {
        printf("  NOT a known glibc-wrong subnormal vector with khz = Python bits\n");
        bad_parse_unexplained++;
      } else {
        vec_hit[vi] = 1;
      }
    }
    if (e1 != e2) {
      if (bad_end < 10)
        printf("ENDPTR_MISMATCH %s glibc=+%ld khz=+%ld\n", s, (long)(e1 - s), (long)(e2 - s));
      bad_end++;
    }
    uint64_t bits = rnd();
    if (i % 3) {
      bits &= 0x800fffffffffffffULL;
      if ((bits & 0x000fffffffffffffULL) == 0) bits |= 1;
      nsub++;
    }
    double x = of_bits(bits);
    if (x != x) continue;
    int f = 0;
    fmt[f++] = '%';
    if (rnd() % 4 == 0) fmt[f++] = '-';
    if (rnd() % 4 == 0) fmt[f++] = '+';
    if (rnd() % 4 == 0) fmt[f++] = ' ';
    if (rnd() % 4 == 0) fmt[f++] = '#';
    if (rnd() % 4 == 0) fmt[f++] = '0';
    if (rnd() % 2) f += sprintf(fmt + f, "%d", (int)(rnd() % 40));
    if (rnd() % 2) f += sprintf(fmt + f, ".%d", (int)(rnd() % 20));
    fmt[f++] = (rnd() & 1) ? 'a' : 'A';
    fmt[f] = 0;
    int la = snprintf(a, sizeof a, fmt, x);
    int lb = khz_number2strx(b, sizeof b, fmt, x);
    nfmt++;
    if (la != lb || strcmp(a, b) != 0) {
      if (bad_fmt < 10)
        printf("FORMAT_MISMATCH %s of %016llx glibc=[%s](%d) khz=[%s](%d)\n", fmt,
               (unsigned long long)bits, a, la, b, lb);
      bad_fmt++;
    }
  }

  /* ---- Part 2: the glibc-wrong vectors ---- */
  int glibc_right = 0;
  for (int i = 0; i < nvec; i++) {
    char *e;
    double k = khz_strx2number(vec_s[i], &e);
    double g = strtod(vec_s[i], NULL);
    if (bits_of(k) != vec_want[i] || *e != 0) {
      printf("VECTOR_FAIL %s khz=%016llx want=%016llx (rest '%s')\n", vec_s[i],
             (unsigned long long)bits_of(k), (unsigned long long)vec_want[i], e);
      bad_vec++;
    }
    if (bits_of(g) == vec_want[i]) {
      printf("NOTE: this C library's strtod is right on %s; the glibc-differs half is skipped\n",
             vec_s[i]);
      glibc_right++;
    } else {
      printf("VECTOR %s python=%016llx glibc=%016llx (glibc differs)\n", vec_s[i],
             (unsigned long long)vec_want[i], (unsigned long long)bits_of(g));
    }
    if (n >= 2000000 && !vec_hit[i] && !glibc_right) {
      printf("VECTOR_NOT_SEEN %s was not among the random mismatches\n", vec_s[i]);
      bad_vec++;
    }
  }

  /* ---- Part 3: fixed edge cases (expected bits from exact arithmetic) ---- */
  static const struct {
    const char *s;
    uint64_t want;
    int end; /* expected endptr offset; -1 = whole string */
  } edge[] = {
      {"0x1.8p3", 0x4028000000000000ULL, -1},
      {" \t\n0x1p0", 0x3ff0000000000000ULL, -1},
      {"-0x1p0", 0xbff0000000000000ULL, -1},
      {"+0x1p0", 0x3ff0000000000000ULL, -1},
      {"0X1P4", 0x4030000000000000ULL, -1},
      {"0x.8", 0x3fe0000000000000ULL, -1},
      {"0x8.", 0x4020000000000000ULL, -1},
      {"0x0.0000000000001p-1022", 0x0000000000000001ULL, -1},
      {"0x1p-1074", 0x0000000000000001ULL, -1},
      {"0x1p-1075", 0x0000000000000000ULL, -1},       /* tie, rounds to even 0 */
      {"0x1.0000000000001p-1075", 0x0000000000000001ULL, -1}, /* above the tie */
      {"0x1.8p-1074", 0x0000000000000002ULL, -1},     /* 1.5 quanta: tie to even 2 */
      {"0x1.4p-1073", 0x0000000000000002ULL, -1},     /* 2.5 quanta: tie to even 2 */
      {"0x1.cp-1073", 0x0000000000000004ULL, -1},     /* 3.5 quanta: tie to even 4 */
      {"0x1.00000000000008p0", 0x3ff0000000000000ULL, -1}, /* tie, even down */
      {"0x1.00000000000018p0", 0x3ff0000000000002ULL, -1}, /* tie, even up */
      {"0x1.000000000000080000000000000000001p0", 0x3ff0000000000001ULL, -1},
      {"0x1.fffffffffffff8p1023", 0x7ff0000000000000ULL, -1}, /* overflow */
      {"0x1.fffffffffffff7ffffp1023", 0x7fefffffffffffffULL, -1},
      {"0x1p1024", 0x7ff0000000000000ULL, -1},
      {"-0x1p1024", 0xfff0000000000000ULL, -1},
      {"0x1p1023", 0x7fe0000000000000ULL, -1},
      {"0x0p0", 0x0000000000000000ULL, -1},
      {"-0x0p0", 0x8000000000000000ULL, -1},
      {"0x000000000000000000000000000001p0", 0x3ff0000000000000ULL, -1},
      {"0x1p-1080", 0x0000000000000000ULL, -1},       /* underflow to +0 */
      {"-0x1p-1080", 0x8000000000000000ULL, -1},      /* underflow to -0 */
      {"0x123456789abcdef0123456789abcdef0p-100", 0x41723456789abcdfULL, -1},
      {"0x1.8p3xyz", 0x4028000000000000ULL, 7},
      {"1.5", 0x0000000000000000ULL, 0},              /* no 0x: endptr == s */
      {"  12", 0x0000000000000000ULL, 0},
  };
  for (size_t i = 0; i < sizeof edge / sizeof edge[0]; i++) {
    char *e;
    double k = khz_strx2number(edge[i].s, &e);
    long off = (long)(e - edge[i].s);
    long want_off = edge[i].end < 0 ? (long)strlen(edge[i].s) : edge[i].end;
    if (bits_of(k) != edge[i].want || off != want_off) {
      printf("EDGE_FAIL \"%s\" khz=%016llx +%ld want=%016llx +%ld\n", edge[i].s,
             (unsigned long long)bits_of(k), off, (unsigned long long)edge[i].want, want_off);
      bad_edge++;
    }
  }
  static const char *specials_fmt[] = {"%a", "%A", "%.0a", "%.3a", "%20a", "%-20a", "%+a",
                                       "% a", "%#a", "%020a", "%#.0a", "%+.13A", "%-+25.2a"};
  static const uint64_t specials[] = {0x0ULL, 0x8000000000000000ULL, 0x7ff0000000000000ULL,
                                      0xfff0000000000000ULL, 0x3ff0000000000000ULL,
                                      0x000fffffffffffffULL, 0x0000000000000001ULL,
                                      0x0010000000000000ULL, 0x7fefffffffffffffULL};
  for (size_t i = 0; i < sizeof specials / sizeof specials[0]; i++)
    for (size_t j = 0; j < sizeof specials_fmt / sizeof specials_fmt[0]; j++) {
      double x = of_bits(specials[i]);
      int la = snprintf(a, sizeof a, specials_fmt[j], x);
      int lb = khz_number2strx(b, sizeof b, specials_fmt[j], x);
      nfmt++;
      if (la != lb || strcmp(a, b) != 0) {
        printf("EDGE_FORMAT_MISMATCH %s of %016llx glibc=[%s] khz=[%s]\n", specials_fmt[j],
               (unsigned long long)specials[i], a, b);
        bad_edge++;
      }
    }

  int ok = bad_end == 0 && bad_fmt == 0 && bad_parse_unexplained == 0 && bad_vec == 0 &&
           bad_edge == 0 && (n < 2000000 || glibc_right > 0 || bad_parse == 4);
  printf("SELFTEST cases=%ld parse_mismatch=%ld (unexplained %ld) endptr_mismatch=%ld "
         "format_mismatch=%ld formats=%ld subnormal_formats=%ld vector_fail=%ld edge_fail=%ld %s\n",
         n, bad_parse, bad_parse_unexplained, bad_end, bad_fmt, nfmt, nsub, bad_vec, bad_edge,
         ok ? "ok" : "FAILED");
  return ok ? 0 : 1;
}
