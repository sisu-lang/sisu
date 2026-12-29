"""Scans a JSON document 1,200,000 times into tokens and counts each token kind."""

TOK_OBJ = 0
TOK_ARR = 1
TOK_STR = 2
TOK_NUM = 3
TOK_BOOL = 4
TOK_NULL = 5
TOK_PUNCT = 6


def is_num_char(b: int) -> bool:
    """Return True if byte can appear in a JSON number."""
    return (48 <= b <= 57) or b in (46, 45, 43, 101, 69)


def scan_once(data: bytes) -> tuple[int, int, int, int, int, int, int]:
    """Scan JSON bytes once and return token counts."""
    n = len(data)
    i = 0
    objs = arrs = strs = str_bytes = nums = bools = nulls = 0

    while i < n:
        b = data[i]
        if b in (32, 9, 10, 13):
            i += 1
            continue
        slen = 0
        if b == 123:
            i += 1
            kind = TOK_OBJ
        elif b == 91:
            i += 1
            kind = TOK_ARR
        elif b in (125, 93, 58, 44):
            i += 1
            kind = TOK_PUNCT
        elif b == 34:
            i += 1
            start = i
            while i < n:
                c = data[i]
                if c == 92:
                    i += 2
                elif c == 34:
                    break
                else:
                    i += 1
            slen = i - start
            if i < n:
                i += 1
            kind = TOK_STR
        elif b == 116:
            i += 4
            kind = TOK_BOOL
        elif b == 102:
            i += 5
            kind = TOK_BOOL
        elif b == 110:
            i += 4
            kind = TOK_NULL
        else:
            while i < n and is_num_char(data[i]):
                i += 1
            kind = TOK_NUM

        if kind == TOK_OBJ:
            objs += 1
        elif kind == TOK_ARR:
            arrs += 1
        elif kind == TOK_STR:
            strs += 1
            str_bytes += slen
        elif kind == TOK_NUM:
            nums += 1
        elif kind == TOK_BOOL:
            bools += 1
        elif kind == TOK_NULL:
            nulls += 1

    return (objs, arrs, strs, str_bytes, nums, bools, nulls)


def main() -> None:
    """Run JSON scan benchmark and print counts."""
    doc = (
        b'{"id":1042,"user":"aino","active":true,"score":98.5,'
        b'"note":"hello \\"sisu\\"","tags":["fast","safe","native"],'
        b'"meta":null,"ok":false}'
    )
    totals = [0] * 7
    for _ in range(1_200_000):
        c = scan_once(doc)
        for j in range(7):
            totals[j] += c[j]
    print(" ".join(str(x) for x in totals))


if __name__ == "__main__":
    main()
