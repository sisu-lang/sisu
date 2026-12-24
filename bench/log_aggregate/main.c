#define _POSIX_C_SOURCE 200809L
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define SHORT_PAYLOAD_LIMIT 23

typedef struct {
    const char *ptr;
    size_t len;
} slice_t;

static int slice_eq(slice_t s, const char *lit, size_t lit_len) {
    return s.len == lit_len && memcmp(s.ptr, lit, lit_len) == 0;
}

static int level_index(slice_t level) {
    if (slice_eq(level, "INFO", 4)) return 0;
    if (slice_eq(level, "WARN", 4)) return 1;
    if (slice_eq(level, "ERROR", 5)) return 2;
    if (slice_eq(level, "DEBUG", 5)) return 3;
    return -1;
}

static int service_index(slice_t service) {
    if (slice_eq(service, "auth", 4)) return 0;
    if (slice_eq(service, "billing", 7)) return 1;
    if (slice_eq(service, "search", 6)) return 2;
    if (slice_eq(service, "ingest", 6)) return 3;
    if (slice_eq(service, "worker", 6)) return 4;
    if (slice_eq(service, "proxy", 5)) return 5;
    if (slice_eq(service, "cache", 5)) return 6;
    if (slice_eq(service, "mailer", 6)) return 7;
    return -1;
}

static int split_five(const char *line, size_t len, slice_t parts[5]) {
    size_t i = 0;
    int count = 0;
    while (count < 5) {
        while (i < len && (line[i] == ' ' || line[i] == '\n' || line[i] == '\r')) {
            i++;
        }
        if (i >= len) break;
        size_t start = i;
        while (i < len && line[i] != ' ' && line[i] != '\n' && line[i] != '\r') {
            i++;
        }
        parts[count].ptr = line + start;
        parts[count].len = i - start;
        count++;
    }
    return count;
}

int main(void) {
    int64_t lines = 0;
    int64_t levels[4] = {0};
    int64_t services[8] = {0};
    int64_t errors_5xx = 0;
    int64_t short_count = 0;
    int64_t long_count = 0;
    int64_t payload_bytes = 0;

    char *line = NULL;
    size_t cap = 0;
    ssize_t n;
    slice_t parts[5];
    while ((n = getline(&line, &cap, stdin)) != -1) {
        if (split_five(line, (size_t)n, parts) < 5) continue;
        lines++;
        int lvl = level_index(parts[1]);
        if (lvl >= 0) levels[lvl]++;
        int svc = service_index(parts[2]);
        if (svc >= 0) services[svc]++;
        if (parts[3].len > 0 && parts[3].ptr[0] == '5') errors_5xx++;
        int64_t plen = (int64_t)parts[4].len;
        payload_bytes += plen;
        if (plen <= SHORT_PAYLOAD_LIMIT) {
            short_count++;
        } else {
            long_count++;
        }
    }
    free(line);

    printf("lines: %ld\n", lines);
    printf("INFO: %ld\n", levels[0]);
    printf("WARN: %ld\n", levels[1]);
    printf("ERROR: %ld\n", levels[2]);
    printf("DEBUG: %ld\n", levels[3]);
    printf("auth: %ld\n", services[0]);
    printf("billing: %ld\n", services[1]);
    printf("search: %ld\n", services[2]);
    printf("ingest: %ld\n", services[3]);
    printf("worker: %ld\n", services[4]);
    printf("proxy: %ld\n", services[5]);
    printf("cache: %ld\n", services[6]);
    printf("mailer: %ld\n", services[7]);
    printf("5xx: %ld\n", errors_5xx);
    printf("short: %ld\n", short_count);
    printf("long: %ld\n", long_count);
    printf("payload_bytes: %ld\n", payload_bytes);
    return 0;
}
