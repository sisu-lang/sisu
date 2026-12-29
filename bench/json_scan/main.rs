enum Tok {
    Obj,
    Arr,
    Str(i64),
    Num,
    Bool,
    Null,
    Punct,
}

fn is_num_char(b: u8) -> bool {
    b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'+' | b'e' | b'E')
}

fn scan_once(data: &[u8]) -> [i64; 7] {
    let n = data.len();
    let mut i = 0;
    let (mut objs, mut arrs, mut strs, mut str_bytes, mut nums, mut bools, mut nulls) = (0, 0, 0, 0, 0, 0, 0);

    while i < n {
        let b = data[i];
        if matches!(b, b' ' | b'\t' | b'\n' | b'\r') {
            i += 1;
            continue;
        }
        let tok = if b == b'{' {
            i += 1;
            Tok::Obj
        } else if b == b'[' {
            i += 1;
            Tok::Arr
        } else if matches!(b, b'}' | b']' | b':' | b',') {
            i += 1;
            Tok::Punct
        } else if b == b'"' {
            i += 1;
            let start = i;
            while i < n {
                let c = data[i];
                if c == b'\\' {
                    i += 2;
                } else if c == b'"' {
                    break;
                } else {
                    i += 1;
                }
            }
            let slen = (i - start) as i64;
            if i < n { i += 1; }
            Tok::Str(slen)
        } else if b == b't' {
            i += 4;
            Tok::Bool
        } else if b == b'f' {
            i += 5;
            Tok::Bool
        } else if b == b'n' {
            i += 4;
            Tok::Null
        } else {
            while i < n && is_num_char(data[i]) {
                i += 1;
            }
            Tok::Num
        };

        match tok {
            Tok::Obj => objs += 1,
            Tok::Arr => arrs += 1,
            Tok::Str(len) => {
                strs += 1;
                str_bytes += len;
            }
            Tok::Num => nums += 1,
            Tok::Bool => bools += 1,
            Tok::Null => nulls += 1,
            Tok::Punct => {}
        }
    }
    [objs, arrs, strs, str_bytes, nums, bools, nulls]
}

fn main() {
    let doc = b"{\"id\":1042,\"user\":\"aino\",\"active\":true,\"score\":98.5,\"note\":\"hello \\\"sisu\\\"\",\"tags\":[\"fast\",\"safe\",\"native\"],\"meta\":null,\"ok\":false}";
    let mut totals = [0i64; 7];
    for _ in 0..1_200_000 {
        let c = scan_once(doc);
        for j in 0..7 {
            totals[j] += c[j];
        }
    }
    println!(
        "{} {} {} {} {} {} {}",
        totals[0], totals[1], totals[2], totals[3], totals[4], totals[5], totals[6]
    );
}
