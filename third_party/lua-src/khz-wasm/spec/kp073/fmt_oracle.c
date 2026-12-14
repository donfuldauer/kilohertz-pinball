/* KP-073 (#167), REQ-WEB-005: the C library's printf as a format oracle.
 * Reads lines "<format>\t<16 hex digits: the double's bits>" from stdin and
 * writes "<format>\t<bits>\t<snprintf(format, x)>" for each. Used natively
 * (glibc) to generate spec_fixtures/kp073/format_a_expected.txt and to check
 * the '%a'-family fields of the format dump (gen_format_fixture.sh,
 * validate_dumps.sh). Build: gcc -std=gnu99 -Wall -Wextra -O2 fmt_oracle.c */
#include <stdint.h>
#include <stdio.h>
#include <string.h>

int main(void) {
  char line[512], out[1024];
  while (fgets(line, sizeof line, stdin)) {
    char *tab = strchr(line, '\t');
    unsigned long long b;
    double x;
    if (!tab) continue;
    *tab = 0;
    if (sscanf(tab + 1, "%llx", &b) != 1) continue;
    uint64_t u = (uint64_t)b;
    memcpy(&x, &u, 8);
    snprintf(out, sizeof out, line, x);
    printf("%s\t%016llx\t%s\n", line, b, out);
  }
  return 0;
}
