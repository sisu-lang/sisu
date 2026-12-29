# The one place to run Sisu's commands. `make help` lists them. Each target
# is one line, a script in scripts/ or a cargo command; the scripts hold the logic.

# Plain = so an exported BASE in the environment never leaks in; make BASE=x still wins.
BASE =
SECS =
LOG =
BENCH =
ARGS =

.DEFAULT_GOAL := help
.PHONY: help setup audit-setup build test form-matrix memory-safety test-health bless lint deny miri check coverage mutation-test mutation-status fuzz fuzz-coverage fuzz-gaps bench compile-speed scaling structs-gate footprint rc-calls bounds-report callgrind site

help: ## List the targets
	@awk 'BEGIN { FS = ":.*## " } /^[a-z-]+:.*## / { printf "  %-15s %s\n", $$1, $$2 }' $(MAKEFILE_LIST)
	@echo
	@echo 'BASE=<commit> sets where the changes start: by default where HEAD left origin/main.'
	@echo 'On a stacked branch, pass the stage below, so its changes stay out.'

setup: ## Once per clone: LLVM 23, the pre-commit and commit-msg hooks, cargo-shear, cargo-mutants, cargo-llvm-cov, cargo-fuzz, the coverage nightly
	scripts/install-llvm.sh
	prek install -t pre-commit -t commit-msg
	cargo install --locked cargo-shear
	cargo install --locked cargo-mutants
	cargo install --locked cargo-llvm-cov
	cargo install --locked cargo-fuzz@0.13.2
	rustup toolchain install "$$(cat scripts/coverage-toolchain)" --profile minimal --component llvm-tools-preview

audit-setup: ## For the audit-sisu skill: add opt and clang, with the ASan runtime, to .llvm/23
	scripts/install-llvm.sh --audit

build: ## Build sisu and the two runtime archives
	cargo build --workspace

test: ## Run every test but the memory tests (make memory-safety) and the form matrix (make form-matrix, and CI) with nextest, whose setup script builds the runtime
	cargo nextest run --workspace --locked --no-run
	scripts/heavy-run.sh cargo nextest run --workspace --locked
	list=$$(mktemp) && cargo nextest list --workspace --locked --message-format json > $$list && python3 scripts/nextest_filters.py .config/nextest.toml $$list; status=$$?; rm -f $$list; exit $$status
	python3 scripts/test_health.py --summary target/nextest/default/junit.xml

form-matrix: ## Run the form matrix: each form of tests/form_matrix.txt in each position, checked for no crash and no breaking safe fix
	cargo nextest run --workspace --locked --ignore-default-filter -E 'binary(form_matrix)' --no-run
	SISU_HEAVY_EXTRA_LOCKS=sisu-mutants.lock scripts/heavy-run.sh cargo nextest run --workspace --locked --ignore-default-filter -E 'binary(form_matrix)'

memory-safety: ## Run the memory checkers (ASan, Valgrind, --rc-checks) of every run case; the last line names the result and the commit
	cargo nextest run -p sisuc --test cases --locked --profile memory --no-run
	head=$$(git rev-parse HEAD); [ -z "$$(git status --porcelain)" ] || dirty=' with uncommitted changes'; \
	scripts/heavy-run.sh cargo nextest run -p sisuc --test cases --locked --profile memory --status-level fail; status=$$?; \
	{ [ -z "$$(git status --porcelain)" ] && [ "$$(git rev-parse HEAD)" = "$$head" ]; } || dirty=' with uncommitted changes'; \
	if [ $$status -eq 0 ]; then result=PASS; else result=FAIL; fi; \
	echo "memory-safety: $$result (HEAD $$head$$dirty)"; exit $$status

test-health: ## Show the counts, times and slowest tests of the last make test
	python3 scripts/test_health.py target/nextest/default/junit.xml

bless: ## Fill the expected .out/.err/.json files of the end-to-end cases and the site's programs
	SISU_BLESS=1 cargo nextest run -E 'binary(cases)'

lint: ## The hooks CI runs, plus untracked non-ignored files: fmt, clippy, typos, shellcheck and the rest
	prek run --all-files
	@if [ -n "$$(git ls-files --others --exclude-standard)" ]; then \
		skip=$$(python3 -c 'import pathlib, tomllib; d = tomllib.loads(pathlib.Path("prek.toml").read_text(encoding="utf-8")); print(",".join(["pyrefly-check"] + [h["id"] for r in d["repos"] for h in r["hooks"] if h.get("pass_filenames") is False or h.get("always_run")]))'); \
		git -c core.quotepath=off ls-files -z --others --exclude-standard | SKIP="$${SKIP:+$${SKIP},}$$skip" xargs -0 prek run --files; \
	fi

deny: ## Audit the dependencies: advisories, licenses, sources
	cargo deny check

miri: ## Run the runtime's unit tests under Miri (nightly), which stops at undefined behaviour
	scripts/heavy-run.sh cargo +nightly miri test -p sisu-runtime

check: lint test deny ## Lint, test and deny; CI also runs make miri

coverage: ## Coverage of the changes since BASE
	scripts/heavy-run.sh scripts/coverage.sh "$(BASE)"

mutation-test: ## Mutation-test changes since BASE (pass 1 by default); LOG=<file>, ARGS=--pass2 adds pass 2
	LOG="$(LOG)" scripts/mutants.sh "$(BASE)" $(ARGS)

mutation-status: ## The pass, progress and time left of make mutation-test in this worktree or another lock holder
	@scripts/mutants.sh --status

fuzz: ## Fuzz TARGET (front_end by default, or program) for SECS seconds (1800 by default)
	SISU_HEAVY_EXTRA_LOCKS=sisu-mutants.lock scripts/heavy-run.sh scripts/fuzz.sh --target "$(or $(TARGET),front_end)" "$(SECS)"

fuzz-coverage: ## Line coverage per compiler stage of TARGET's corpus and seeds; front_end by default
	scripts/heavy-run.sh scripts/fuzz.sh --target "$(or $(TARGET),front_end)" --coverage

fuzz-gaps: ## Generator gaps: functions that valid programs reach and no fixed seed reaches; fails on a new one
	scripts/heavy-run.sh scripts/fuzz.sh --target program --gaps

bench: ## Time the benchmarks in bench/ (BENCH='fib sieve' picks some)
	scripts/heavy-run.sh scripts/bench.sh $(BENCH)

compile-speed: ## Compare compile speed with rustc, clang++ and Go (ARGS='--check-only')
	scripts/heavy-run.sh sh -c 'cargo build --release --quiet -p sisuc -p sisu-runtime-mimalloc && python3 scripts/compile_speed.py "$$@"' _ $(ARGS)

scaling: ## Find the shapes of program for which a compiler stage is superlinear (ARGS='--shapes ...')
	scripts/heavy-run.sh sh -c 'cargo build --release --quiet -p sisuc -p sisu-runtime-mimalloc && python3 scripts/scaling.py "$$@"' _ $(ARGS)

structs-gate: ## Run the struct scaling gates on bench/structs/
	cargo build --release --quiet -p sisuc -p sisu-runtime-system
	python3 scripts/structs_gate.py $(ARGS)

footprint: ## Check stripped size, peak RSS and hello startup instructions against the baseline
	python3 scripts/footprint_gate.py $(ARGS)

rc-calls: ## Compare sisu_rc.* call sites against BASE
	scripts/rc-calls.sh --base "$(BASE)"

bounds-report: ## Count surviving -O2 sisu_panic_bounds calls (informational)
	scripts/rc-calls.sh --bounds

callgrind: ## Count the instructions of sisu check, as CodSpeed does
	scripts/codspeed-prep.sh
	valgrind --tool=callgrind --callgrind-out-file=/dev/null target/release/sisu check target/codspeed/large/main.sisu

site: ## Build the site into site/_site and check it
	uv run --locked --script site/build.py --test && uv run --locked --script site/build.py
