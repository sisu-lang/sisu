import sys

SHORT_PAYLOAD_LIMIT = 23
LEVEL_INDEX = {"INFO": 0, "WARN": 1, "ERROR": 2, "DEBUG": 3}
SERVICE_INDEX = {
    "auth": 0,
    "billing": 1,
    "search": 2,
    "ingest": 3,
    "worker": 4,
    "proxy": 5,
    "cache": 6,
    "mailer": 7,
}


def main() -> None:
    lines = 0
    levels = [0, 0, 0, 0]
    services = [0, 0, 0, 0, 0, 0, 0, 0]
    errors_5xx = 0
    short_count = 0
    long_count = 0
    payload_bytes = 0

    for line in sys.stdin:
        parts = [tok for tok in line.rstrip("\r\n").split(" ") if tok]
        if len(parts) < 5:
            continue
        lines += 1
        lvl = LEVEL_INDEX.get(parts[1])
        if lvl is not None:
            levels[lvl] += 1
        svc = SERVICE_INDEX.get(parts[2])
        if svc is not None:
            services[svc] += 1
        if parts[3].startswith("5"):
            errors_5xx += 1
        plen = len(parts[4].encode("utf-8"))
        payload_bytes += plen
        if plen <= SHORT_PAYLOAD_LIMIT:
            short_count += 1
        else:
            long_count += 1

    print(f"lines: {lines}")
    print(f"INFO: {levels[0]}")
    print(f"WARN: {levels[1]}")
    print(f"ERROR: {levels[2]}")
    print(f"DEBUG: {levels[3]}")
    print(f"auth: {services[0]}")
    print(f"billing: {services[1]}")
    print(f"search: {services[2]}")
    print(f"ingest: {services[3]}")
    print(f"worker: {services[4]}")
    print(f"proxy: {services[5]}")
    print(f"cache: {services[6]}")
    print(f"mailer: {services[7]}")
    print(f"5xx: {errors_5xx}")
    print(f"short: {short_count}")
    print(f"long: {long_count}")
    print(f"payload_bytes: {payload_bytes}")


if __name__ == "__main__":
    main()
