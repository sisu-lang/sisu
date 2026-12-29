#!/usr/bin/env bash
# Builds each benchmark in bench/ in every language on PATH. Runs warmup and
# ABBA-interleaved timed runs pinned to one CPU. Verifies stdout against an
# immutable reference. Runs bench/<name>/gen_input.py once when present for stdin.
# Prints markdown tables for docs/benchmarks.md.
#   scripts/bench.sh [benchmark...]
# RUNS (default 5, positive odd) sets runs per program. BENCH_CPU (default 2) sets
# the CPU. PYTHON (default python3.14) sets the Python interpreter. ALLOW_ECORE
# (default 0) allows E-cores. ALLOCATORS (default mimalloc) sets Sisu allocators.
set -euo pipefail
shopt -s inherit_errexit
unset LC_ALL
export LC_NUMERIC=C

have() { command -v "$1" >/dev/null; }

# Returns 0 if CPU id $1 is in Linux cpulist $2 (such as "0-3,8").
cpu_in_list() {
    local part
    # shellcheck disable=SC2086 # Split comma-separated CPU ranges on spaces.
    for part in ${2//,/ }; do
        ((10#$1 >= 10#${part%-*} && 10#$1 <= 10#${part#*-})) && return 0
    done
    return 1
}

# Builds benchmark $2 in language $1 into directory $3. Writes wall time in seconds
# to $3/compile, and prints the run command.
build() {
    local lang=$1 src=bench/$2 dir=$3 start=$EPOCHREALTIME end
    case $lang in
        sisu) taskset -c "$cpu" target/release/sisu build -O2 --codegen-units 1 "$src/main.sisu" -o "$dir/main" ;;
        sisu_system) taskset -c "$cpu" target/release/sisu build -O2 --codegen-units 1 --allocator system "$src/main.sisu" -o "$dir/main" ;;
        c) taskset -c "$cpu" clang -O2 -o "$dir/main" "$src/main.c" -lm ;;
        rust) taskset -c "$cpu" rustc -C opt-level=3 -o "$dir/main" "$src/main.rs" ;;
        go) taskset -c "$cpu" go build -o "$dir/main" "$src/main.go" ;;
        java) taskset -c "$cpu" javac -d "$dir" "$src/Main.java" ;;
        python) echo "$python $src/main.py" && return ;;
    esac
    end=$EPOCHREALTIME
    awk -v a="$start" -v b="$end" 'BEGIN { printf "%.3f\n", b - a }' >"$dir/compile"
    if [[ $lang == java ]]; then echo "java -cp $dir Main"; else echo "$dir/main"; fi
}

# Prints the median of the numbers on standard input.
median() { sort -n | awk '{ v[NR] = $1 } END { print v[int((NR + 1) / 2)] }'; }

# Prints "<min> <median> <noisy>" for the files in "$@". Noisy is 1 when spread
# (max - min) / min exceeds 3% (or max > 0 when min is 0).
summarize() {
    sort -n "$@" | awk '
    { v[NR] = $1 }
    END {
        min = v[1]
        med = v[int((NR + 1) / 2)]
        max = v[NR]
        min_ms = int(min * 1000 + 0.5)
        max_ms = int(max * 1000 + 0.5)
        noisy = (min_ms == 0) ? (max_ms > 0) : ((max_ms - min_ms) * 100 > 3 * min_ms)
        printf "%.3f %.3f %d\n", min, med, noisy
    }'
}

# Exits with 1 if $1/stdout differs from $2, naming benchmark $3 and language $4.
verify_stdout() {
    local dir=$1 ref=$2 bench=$3 lang=$4
    if ! cmp -s "$dir/stdout" "$ref"; then
        if [[ $lang == sisu* ]]; then
            echo "$bench/$lang printed something other than the reference output:" >&2
        else
            echo "$bench/$lang printed something other than the Sisu version:" >&2
        fi
        diff "$ref" "$dir/stdout" >&2
        exit 1
    fi
}

# Runs command $3 for language $1 in directory $2 with stdin $4. Times the run
# when $7 > 0, and verifies stdout against $5 when $5 is non-empty.
run_once() {
    local lang=$1 dir=$2 cmd=$3 input_file=$4 ref_file=$5 bench=$6 i=$7 start end
    if ((i == 0)); then
        # shellcheck disable=SC2086 # $cmd is a command and its arguments.
        taskset -c "$cpu" $cmd <"$input_file" >"$dir/stdout"
    else
        start=$EPOCHREALTIME
        # shellcheck disable=SC2086 # $cmd is a command and its arguments.
        taskset -c "$cpu" /usr/bin/time -f "%U %S %M" -o "$dir/time.$i" $cmd <"$input_file" >"$dir/stdout"
        end=$EPOCHREALTIME
        awk -v a="$start" -v b="$end" 'BEGIN { printf "%.3f\n", b - a }' >"$dir/wall.$i"
    fi
    if [[ -n $ref_file ]]; then
        verify_stdout "$dir" "$ref_file" "$bench" "$lang"
    fi
}

main() {
    cd "$(git rev-parse --show-toplevel)"
    runs=${RUNS:-5}
    cpu=${BENCH_CPU:-2}
    python=${PYTHON:-python3.14}
    allocators_raw=${ALLOCATORS:-mimalloc}
    allow_ecore=${ALLOW_ECORE:-0}
    sysfs=${SYSFS_ROOT:-/sys}
    proc_loadavg=${PROC_LOADAVG:-/proc/loadavg}
    out=target/bench
    benchmarks=("$@")
    [[ ${#benchmarks[@]} -gt 0 ]] || benchmarks=(hello fib sieve binary_trees quicksort nbody mandelbrot fannkuch_redux log_aggregate sha256 raytrace json_scan)

    if [[ ! $runs =~ ^[0-9]+$ ]] || ((10#$runs < 1 || 10#$runs % 2 == 0)); then
        echo "RUNS must be a positive odd integer (got '$runs')." >&2
        exit 1
    fi
    if [[ ! $cpu =~ ^[0-9]+$ ]]; then
        echo "BENCH_CPU must be a non-negative integer (got '$cpu')." >&2
        exit 1
    fi
    runs=$((10#$runs))
    cpu=$((10#$cpu))

    read -ra allocators <<< "$allocators_raw"
    if [[ ${#allocators[@]} -eq 0 ]]; then
        echo "ALLOCATORS must name at least one allocator (mimalloc or system)." >&2
        exit 1
    fi
    local alloc
    local -A seen=()
    local -a available=() cargo_pkgs=(-p sisuc)
    for alloc in "${allocators[@]}"; do
        [[ -n ${seen[$alloc]:-} ]] && continue
        seen[$alloc]=1
        case $alloc in
            mimalloc)
                available+=(sisu)
                cargo_pkgs+=(-p sisu-runtime-mimalloc)
                ;;
            system)
                available+=(sisu_system)
                cargo_pkgs+=(-p sisu-runtime-system)
                ;;
            *)
                echo "Unknown allocator '$alloc' in ALLOCATORS (expected mimalloc or system)." >&2
                exit 1
                ;;
        esac
    done

    local core_type=""
    local atom_cpus=$sysfs/devices/cpu_atom/cpus
    local core_cpus=$sysfs/devices/cpu_core/cpus
    if [[ -r $atom_cpus ]] && cpu_in_list "$cpu" "$(<"$atom_cpus")"; then
        core_type="E-core"
        if [[ $allow_ecore != 1 ]]; then
            echo "BENCH_CPU=$cpu is an E-core ($atom_cpus); choose a P-core or set ALLOW_ECORE=1." >&2
            exit 1
        fi
    elif [[ -r $core_cpus ]] && cpu_in_list "$cpu" "$(<"$core_cpus")"; then
        core_type="P-core"
    fi

    local start_loadavg=""
    [[ -r $proc_loadavg ]] && start_loadavg=$(<"$proc_loadavg")

    local preflight_bench
    for preflight_bench in "${benchmarks[@]}"; do
        if [[ -f bench/$preflight_bench/gen_input.py ]] && ! have "$python"; then
            echo "bench/$preflight_bench/gen_input.py requires '$python' on PATH." >&2
            exit 1
        fi
    done

    cargo build --release --quiet "${cargo_pkgs[@]}"

    local -A names=(
        [sisu]=Sisu
        [sisu_system]="Sisu (system)"
        [c]=C
        [rust]=Rust
        [go]=Go
        [java]=Java
        [python]=Python
    )
    local ref_lang=${available[0]}
    have clang && available+=(c)
    have rustc && available+=(rust)
    have go && available+=(go)
    have javac && have java && available+=(java)
    have "$python" && available+=(python)

    local model_name=""
    have lscpu && model_name=$(lscpu | sed -n 's/^Model name: *//p')
    echo "Commit $(git rev-parse --short HEAD), $(date -u +%F), ${model_name:-unknown CPU}, $(uname -sr)."
    echo "Min and median of $runs ABBA-interleaved timed runs (1 warmup discarded) on CPU $cpu; '*' marks spread > 3%."
    echo "Benchmarks with gen_input.py read a generated stdin fixture; all runs check an immutable reference stdout."

    local -a meta=()
    [[ -n $core_type ]] && meta+=("core $core_type")
    local gov_file=$sysfs/devices/system/cpu/cpu$cpu/cpufreq/scaling_governor
    [[ -r $gov_file ]] && meta+=("governor $(<"$gov_file")")
    local turbo_file=$sysfs/devices/system/cpu/intel_pstate/no_turbo
    if [[ -r $turbo_file ]]; then
        local no_turbo
        no_turbo=$(<"$turbo_file")
        if [[ $no_turbo == 0 ]]; then
            meta+=("turbo on (no_turbo=0)")
        elif [[ $no_turbo == 1 ]]; then
            meta+=("turbo off (no_turbo=1)")
        else
            meta+=("no_turbo=$no_turbo")
        fi
    fi
    local sib_file=$sysfs/devices/system/cpu/cpu$cpu/topology/thread_siblings_list
    [[ -r $sib_file ]] && meta+=("SMT siblings $(<"$sib_file")")
    if [[ ${#meta[@]} -gt 0 ]]; then
        local meta_line
        printf -v meta_line '%s, ' "${meta[@]}"
        echo "Host CPU $cpu: ${meta_line%, }."
    fi
    [[ -n $start_loadavg ]] && echo "Start loadavg: $start_loadavg"

    local bench lang dir cmd i j input_file ref_file ref_hash wall_min wall_med wall_noisy cpu_s rss binary compile compile_noisy row
    local -A cmds
    local -a rows cells round_langs
    for bench in "${benchmarks[@]}"; do
        rows=()
        cmds=()
        for lang in "${available[@]}"; do
            dir=$out/$bench/$lang
            rm -rf "$dir" && mkdir -p "$dir"
            # Discard 1 warmup build before the timed builds.
            cmd=$(build "$lang" "$bench" "$dir")
            for i in $(seq "$runs"); do
                cmd=$(build "$lang" "$bench" "$dir")
                if [[ -f $dir/compile ]]; then mv "$dir/compile" "$dir/compile.$i"; fi
            done
            cmds[$lang]=$cmd
        done
        input_file=/dev/null
        if [[ -f bench/$bench/gen_input.py ]]; then
            input_file=$out/$bench/input.txt
            "$python" "bench/$bench/gen_input.py" --out "$input_file"
        fi
        # Discard 1 warmup run per language and save an immutable reference stdout.
        ref_file=$out/$bench/reference.stdout
        rm -f "$ref_file"
        run_once "$ref_lang" "$out/$bench/$ref_lang" "${cmds[$ref_lang]}" "$input_file" "" "$bench" 0
        cp "$out/$bench/$ref_lang/stdout" "$ref_file"
        ref_hash=$(sha256sum "$ref_file" | awk '{ print $1 }')
        for lang in "${available[@]}"; do
            [[ $lang == "$ref_lang" ]] && continue
            run_once "$lang" "$out/$bench/$lang" "${cmds[$lang]}" "$input_file" "$ref_file" "$bench" 0
        done
        # Interleave timed runs in ABBA order to reduce thermal and clock drift bias.
        for i in $(seq "$runs"); do
            round_langs=()
            if ((i % 2 == 1)); then
                round_langs=("${available[@]}")
            else
                for ((j = ${#available[@]} - 1; j >= 0; j--)); do
                    round_langs+=("${available[j]}")
                done
            fi
            for lang in "${round_langs[@]}"; do
                dir=$out/$bench/$lang
                run_once "$lang" "$dir" "${cmds[$lang]}" "$input_file" "$ref_file" "$bench" "$i"
            done
        done
        for lang in "${available[@]}"; do
            dir=$out/$bench/$lang
            read -r wall_min wall_med wall_noisy < <(summarize "$dir"/wall.*)
            cpu_s=$(awk '{ printf "%.2f\n", $1 + $2 }' "$dir"/time.* | median)
            rss=$(awk '{ printf "%.1f\n", $3 / 1024 }' "$dir"/time.* | median)
            binary=-
            if [[ -f $dir/main ]]; then
                strip -o "$dir/main.stripped" "$dir/main"
                binary=$(($(stat -c %s "$dir/main.stripped") / 1024))
            fi
            compile=-
            compile_noisy=0
            if [[ -f $dir/compile.1 ]]; then
                read -r _ compile compile_noisy < <(summarize "$dir"/compile.*)
            fi
            cells=("${names[$lang]}" "$wall_min" "$wall_med" "$cpu_s" "$rss" "$binary" "$compile")
            if [[ $lang == sisu* ]]; then
                for i in "${!cells[@]}"; do
                    [[ ${cells[i]} == - ]] || cells[i]="**${cells[i]}**"
                done
            fi
            ((wall_noisy == 1)) && cells[2]="${cells[2]} *"
            ((compile_noisy == 1)) && cells[6]="${cells[6]} *"
            printf -v row '%s | ' "${cells[@]}"
            # The minimum wall time before the tab is the sort key.
            rows+=("$wall_min	| ${row% }")
        done
        echo
        echo "### $bench"
        echo
        echo "Stdout SHA-256: $ref_hash"
        echo
        echo "| Language | Min (s) | Median (s) | CPU (s) | Peak RSS (MiB) | Binary (KiB) | Build (s) |"
        echo "| --- | ---: | ---: | ---: | ---: | ---: | ---: |"
        printf '%s\n' "${rows[@]}" | sort -n | cut -f2-
    done

    echo
    echo "Toolchains:"
    [[ -n ${seen[mimalloc]:-} ]] && echo "- sisu build -O2 --codegen-units 1 (LLVM 23)"
    [[ -n ${seen[system]:-} ]] && echo "- sisu build -O2 --codegen-units 1 --allocator system (LLVM 23)"
    have clang && echo "- $(clang --version | head -1), -O2"
    have rustc && echo "- $(rustc --version), -C opt-level=3"
    have go && echo "- $(go version)"
    have java && echo "- $(java -version 2>&1 | head -1)"
    have "$python" && echo "- $($python --version)"
    [[ -r $proc_loadavg ]] && echo "End loadavg: $(<"$proc_loadavg")"
    exit 0
}

if [[ ${BASH_SOURCE[0]} == "$0" ]]; then
    main "$@"
fi
