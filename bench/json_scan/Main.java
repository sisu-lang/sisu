import java.nio.charset.StandardCharsets;

public class Main {
    static final int TOK_OBJ = 0, TOK_ARR = 1, TOK_STR = 2, TOK_NUM = 3, TOK_BOOL = 4, TOK_NULL = 5, TOK_PUNCT = 6;

    static boolean isNumChar(int b) {
        return (b >= 48 && b <= 57) || b == 46 || b == 45 || b == 43 || b == 101 || b == 69;
    }

    static long[] scanOnce(byte[] data) {
        int n = data.length;
        int i = 0;
        long objs = 0, arrs = 0, strs = 0, strBytes = 0, nums = 0, bools = 0, nulls = 0;

        while (i < n) {
            int b = data[i] & 0xFF;
            if (b == 32 || b == 9 || b == 10 || b == 13) {
                i++;
                continue;
            }
            int kind = TOK_PUNCT;
            long slen = 0;
            if (b == 123) {
                i++;
                kind = TOK_OBJ;
            } else if (b == 91) {
                i++;
                kind = TOK_ARR;
            } else if (b == 125 || b == 93 || b == 58 || b == 44) {
                i++;
                kind = TOK_PUNCT;
            } else if (b == 34) {
                i++;
                int start = i;
                while (i < n) {
                    int c = data[i] & 0xFF;
                    if (c == 92) {
                        i += 2;
                    } else if (c == 34) {
                        break;
                    } else {
                        i++;
                    }
                }
                slen = i - start;
                if (i < n) i++;
                kind = TOK_STR;
            } else if (b == 116) {
                i += 4;
                kind = TOK_BOOL;
            } else if (b == 102) {
                i += 5;
                kind = TOK_BOOL;
            } else if (b == 110) {
                i += 4;
                kind = TOK_NULL;
            } else {
                while (i < n && isNumChar(data[i] & 0xFF)) i++;
                kind = TOK_NUM;
            }

            switch (kind) {
                case TOK_OBJ -> objs++;
                case TOK_ARR -> arrs++;
                case TOK_STR -> { strs++; strBytes += slen; }
                case TOK_NUM -> nums++;
                case TOK_BOOL -> bools++;
                case TOK_NULL -> nulls++;
                default -> {}
            }
        }
        return new long[] {objs, arrs, strs, strBytes, nums, bools, nulls};
    }

    public static void main(String[] args) {
        String doc = "{\"id\":1042,\"user\":\"aino\",\"active\":true,\"score\":98.5,\"note\":\"hello \\\"sisu\\\"\",\"tags\":[\"fast\",\"safe\",\"native\"],\"meta\":null,\"ok\":false}";
        byte[] data = doc.getBytes(StandardCharsets.UTF_8);
        long[] totals = new long[7];
        for (int r = 0; r < 1200000; r++) {
            long[] c = scanOnce(data);
            for (int j = 0; j < 7; j++) {
                totals[j] += c[j];
            }
        }
        System.out.printf("%d %d %d %d %d %d %d%n",
                totals[0], totals[1], totals[2], totals[3], totals[4], totals[5], totals[6]);
    }
}
