#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

typedef enum { TOK_OBJ, TOK_ARR, TOK_STR, TOK_NUM, TOK_BOOL, TOK_NULL, TOK_PUNCT } TokKind;

typedef struct {
    TokKind kind;
    int64_t len;
} Tok;

static inline bool is_digit(uint8_t b) { return b >= 48 && b <= 57; }
static inline bool is_num_char(uint8_t b) {
    return is_digit(b) || b == 46 || b == 45 || b == 43 || b == 101 || b == 69;
}

static void scan_once(const uint8_t *data, size_t n, int64_t out[7]) {
    size_t i = 0;
    int64_t objs = 0, arrs = 0, strs = 0, str_bytes = 0, nums = 0, bools = 0, nulls = 0;

    while (i < n) {
        uint8_t b = data[i];
        if (b == 32 || b == 9 || b == 10 || b == 13) {
            i++;
            continue;
        }
        Tok tok = {TOK_PUNCT, 0};
        if (b == 123) {
            i++;
            tok.kind = TOK_OBJ;
        } else if (b == 91) {
            i++;
            tok.kind = TOK_ARR;
        } else if (b == 125 || b == 93 || b == 58 || b == 44) {
            i++;
            tok.kind = TOK_PUNCT;
        } else if (b == 34) {
            i++;
            size_t start = i;
            while (i < n) {
                uint8_t c = data[i];
                if (c == 92) {
                    i += 2;
                } else if (c == 34) {
                    break;
                } else {
                    i++;
                }
            }
            tok.kind = TOK_STR;
            tok.len = (int64_t)(i - start);
            if (i < n) i++;
        } else if (b == 116) {
            i += 4;
            tok.kind = TOK_BOOL;
        } else if (b == 102) {
            i += 5;
            tok.kind = TOK_BOOL;
        } else if (b == 110) {
            i += 4;
            tok.kind = TOK_NULL;
        } else {
            while (i < n && is_num_char(data[i])) i++;
            tok.kind = TOK_NUM;
        }

        switch (tok.kind) {
            case TOK_OBJ: objs++; break;
            case TOK_ARR: arrs++; break;
            case TOK_STR: strs++; str_bytes += tok.len; break;
            case TOK_NUM: nums++; break;
            case TOK_BOOL: bools++; break;
            case TOK_NULL: nulls++; break;
            case TOK_PUNCT: break;
        }
    }
    out[0] += objs; out[1] += arrs; out[2] += strs; out[3] += str_bytes;
    out[4] += nums; out[5] += bools; out[6] += nulls;
}

int main(void) {
    const char *doc = "{\"id\":1042,\"user\":\"aino\",\"active\":true,\"score\":98.5,\"note\":\"hello \\\"sisu\\\"\",\"tags\":[\"fast\",\"safe\",\"native\"],\"meta\":null,\"ok\":false}";
    const uint8_t *data = (const uint8_t *)doc;
    size_t n = strlen(doc);
    int64_t totals[7] = {0};
    for (int r = 0; r < 1200000; r++) {
        scan_once(data, n, totals);
    }
    printf("%lld %lld %lld %lld %lld %lld %lld\n",
           (long long)totals[0], (long long)totals[1], (long long)totals[2],
           (long long)totals[3], (long long)totals[4], (long long)totals[5],
           (long long)totals[6]);
    return 0;
}
