use std::io::{self, BufRead};

const SHORT_PAYLOAD_LIMIT: i64 = 23;

fn level_index(level: &str) -> Option<usize> {
    match level {
        "INFO" => Some(0),
        "WARN" => Some(1),
        "ERROR" => Some(2),
        "DEBUG" => Some(3),
        _ => None,
    }
}

fn service_index(service: &str) -> Option<usize> {
    match service {
        "auth" => Some(0),
        "billing" => Some(1),
        "search" => Some(2),
        "ingest" => Some(3),
        "worker" => Some(4),
        "proxy" => Some(5),
        "cache" => Some(6),
        "mailer" => Some(7),
        _ => None,
    }
}

fn main() {
    let mut lines: i64 = 0;
    let mut levels = [0i64; 4];
    let mut services = [0i64; 8];
    let mut errors_5xx: i64 = 0;
    let mut short_count: i64 = 0;
    let mut long_count: i64 = 0;
    let mut payload_bytes: i64 = 0;

    let stdin = io::stdin();
    let mut reader = stdin.lock();
    let mut line = String::new();
    while reader.read_line(&mut line).expect("stdin should be readable") > 0 {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        let parts: Vec<&str> = trimmed.split(' ').filter(|s| !s.is_empty()).collect();
        if parts.len() >= 5 {
            lines += 1;
            if let Some(lvl) = level_index(parts[1]) {
                levels[lvl] += 1;
            }
            if let Some(svc) = service_index(parts[2]) {
                services[svc] += 1;
            }
            if parts[3].as_bytes().first() == Some(&b'5') {
                errors_5xx += 1;
            }
            let plen = parts[4].len() as i64;
            payload_bytes += plen;
            if plen <= SHORT_PAYLOAD_LIMIT {
                short_count += 1;
            } else {
                long_count += 1;
            }
        }
        line.clear();
    }

    println!("lines: {lines}");
    println!("INFO: {}", levels[0]);
    println!("WARN: {}", levels[1]);
    println!("ERROR: {}", levels[2]);
    println!("DEBUG: {}", levels[3]);
    println!("auth: {}", services[0]);
    println!("billing: {}", services[1]);
    println!("search: {}", services[2]);
    println!("ingest: {}", services[3]);
    println!("worker: {}", services[4]);
    println!("proxy: {}", services[5]);
    println!("cache: {}", services[6]);
    println!("mailer: {}", services[7]);
    println!("5xx: {errors_5xx}");
    println!("short: {short_count}");
    println!("long: {long_count}");
    println!("payload_bytes: {payload_bytes}");
}
