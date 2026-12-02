# prostor developer commands. `make` lists them.

NODE_VERSION := $(shell cat .nvmrc)
# Tools installed per user (rustup, nvm) without touching the shell profile.
export PATH := $(HOME)/.cargo/bin:$(HOME)/.nvm/versions/node/v$(NODE_VERSION)/bin:$(PATH)
# macOS ships GNU Make 3.81, which looks up recipe commands in the original PATH; passing it to the shell fixes that.
SHELL := env PATH=$(PATH) /bin/bash

COMPOSE := docker compose -f deploy/compose.dev.yaml
# The small server of the performance budget for `make bench`, and the 8 GB one of its stress run
# for `make bench-stress` (architecture.md §7, D-032).
BENCH_COMPOSE := docker compose -f deploy/compose.bench.yaml
STRESS_COMPOSE := docker compose -f deploy/compose.stress.yaml
NPM := npm --prefix web
# The dev database (deploy/compose.dev.yaml). sqlx checks every query against it while compiling;
# `make db-prepare` saves those checks to .sqlx/, so release builds need no database (D-015).
export DATABASE_URL ?= postgres://prostor:prostor@127.0.0.1:5433/prostor
MIGRATIONS := crates/store/migrations
# A database of its own for the end-to-end tests, made fresh on every run.
E2E_DATABASE_URL := postgres://prostor:prostor@127.0.0.1:5433/prostor_e2e
# Stages print one line each; the full output goes to target/logs/<name>.log (D-039). V=1 streams it.
QUIET := python3 tools/quiet.py
# `make bench` builds with the faster-to-build `perf` profile (D-039); BENCH_PROFILE=release for the real one.
BENCH_PROFILE ?= perf
# Loopback port of the benchmark's database; another project's container may hold the default.
BENCH_PORT ?= 5450
# A loaded Mac falls asleep mid-run (D-060); `caffeinate` keeps it awake. Linux has no such
# tool and needs none, so there the long targets run as they are.
AWAKE := $(if $(shell command -v caffeinate 2>/dev/null),caffeinate -i,)

.DEFAULT_GOAL := help
.PHONY: help doctor setup dev dev-server dev-web web size build run check check-fast fmt test nextest clippy web-test wasm e2e e2e-run bench bench-server bench-stress bench-down api db-up db-down db-reset db-migrate db-prepare sqlx-check clean

help: ## List commands
	@grep -E '^[a-z-]+:.*## ' $(MAKEFILE_LIST) | awk -F':.*## ' '{printf "  make %-10s %s\n", $$1, $$2}'

doctor: ## Check that every tool is installed
	@tools/doctor.sh

setup: ## Install web dependencies and the browser for component tests (after a fresh clone)
	$(NPM) ci --no-audit --no-fund
	cd web && npx playwright install chromium

dev: db-migrate ## Run server and web app with live reload: http://localhost:5173
	@$(MAKE) --no-print-directory -j2 dev-server dev-web

# Account emails go to Mailpit (http://127.0.0.1:8025); uploaded files to data/files.
dev-server:
	PROSTOR_SMTP_URL=$${PROSTOR_SMTP_URL:-smtp://127.0.0.1:1025} \
	PROSTOR_MAIL_FROM="$${PROSTOR_MAIL_FROM:-Prostor <prostor@localhost>}" \
	cargo run -p prostor-server

dev-web: wasm
	$(NPM) run -s dev

# The query language for the browser (D-038), copied where the web app imports it (not committed).
WASM_OUT := target/wasm32-unknown-unknown/wasm/prostor_query_wasm.wasm
wasm: ## Build the query language's WebAssembly module into web/src/lib/query
	@cargo build --quiet --locked -p prostor-query-wasm --target wasm32-unknown-unknown --profile wasm
	@cp $(WASM_OUT) web/src/lib/query/query.wasm

web: wasm ## Build the web app into web/build
	$(NPM) run -s build

size: web ## Size of the web app's shell (gzip) against the budget (architecture.md §7)
	python3 tools/web_size.py

build: web ## Build the release binary with the web app inside: target/release/prostor
	SQLX_OFFLINE=true cargo build --release --locked -p prostor-server

run: build ## Run the release binary: http://127.0.0.1:7700
	./target/release/prostor

# The stages of the gate; `check` adds the web build, the shell size and e2e on a fresh
# database (D-060). A label prefixed & runs in a parallel lane, started as soon as the walk
# reaches it; ! is a barrier - every & stage must pass before it runs. The web stages go
# first, so they overlap the Rust ones. The sqlx cache is not in the gate (D-060): refresh
# it with `make db-prepare` after changing SQL, verify with `make sqlx-check`.
CHECK_STAGES := \
  '&web lint: $(NPM) run -s lint' \
  '&web types: $(NPM) run -s typecheck' \
  '&web tests: $(NPM) run -s test' \
  '&api types: $(NPM) run -s api:check' \
  'fmt: cargo fmt --check' \
  'clippy: cargo clippy --all-targets --locked' \
  'rust tests: cargo nextest run --locked'

CHECK_BUILD_STAGES := \
  '&web build: $(NPM) run -s build' \
  '!shell size: python3 tools/web_size.py' \
  '!e2e: $(MAKE) --no-print-directory e2e-run'

check: db-migrate wasm ## Everything that must be green before a commit (needs Docker); log in target/logs/check.log
	@$(AWAKE) $(QUIET) --name check \
	  $(CHECK_STAGES) \
	  $(CHECK_BUILD_STAGES)

check-fast: db-migrate wasm ## The same stages without the web build, the shell size and e2e: only while e2e cannot run; never a step before check, which repeats all it ran (D-060)
	@$(AWAKE) $(QUIET) --name check-fast $(CHECK_STAGES)

fmt: ## Format all code
	cargo fmt
	$(NPM) run -s format

test: db-migrate wasm ## Run all tests
	@$(AWAKE) $(QUIET) --name test 'rust tests: cargo nextest run' 'web tests: $(NPM) run -s test'

nextest: db-migrate ## Rust tests, short output. ARGS="-p prostor-service --test search qry_013"
	@$(QUIET) --name nextest 'rust tests: cargo nextest run --no-fail-fast $(ARGS)'

clippy: ## Lints, short output. ARGS="-p prostor-query"
	@$(QUIET) --name clippy 'clippy: cargo clippy --all-targets --locked $(ARGS)'

web-test: wasm ## Web tests, short output. ARGS="src/lib/query"
	@$(QUIET) --name web-test 'web tests: $(NPM) run -s test -- $(ARGS)'

e2e: db-up wasm ## Run the end-to-end tests (Playwright) against a fresh database
	@$(AWAKE) $(QUIET) --name e2e \
	  'web build: $(NPM) run -s build' \
	  'shell size: python3 tools/web_size.py' \
	  'e2e: $(MAKE) --no-print-directory e2e-run'

# The server binary reads the built web app from web/build; `check` and `e2e` build it first.
e2e-run:
	cargo build --locked -p prostor-server
	sqlx database drop -y --database-url $(E2E_DATABASE_URL)
	sqlx database create --database-url $(E2E_DATABASE_URL)
	rm -rf web/.playwright/files
	cd web && PROSTOR_E2E_DATABASE_URL=$(E2E_DATABASE_URL) npx playwright test

bench: ## The budget on the target dataset (100k issues) on this machine — a smoke run; the numbers that count come from the server (D-081). Options: BENCH_ARGS=--help, BENCH_KEEP=1, BENCH_PROFILE=release, BENCH_PORT
	@PROSTOR_BENCH_PORT=$(BENCH_PORT) $(BENCH_COMPOSE) --progress quiet up -d --wait
	@set -o pipefail; SQLX_OFFLINE=true PROSTOR_BENCH_DATABASE_URL=postgres://prostor:prostor@127.0.0.1:$(BENCH_PORT)/prostor_bench cargo run --profile $(BENCH_PROFILE) --locked -p prostor-bench -- $(BENCH_ARGS) 2>&1 | $(QUIET) --filter; \
	status=$$?; [ -n "$(BENCH_KEEP)" ] || $(BENCH_COMPOSE) --progress quiet down; exit $$status

bench-stress: ## Stress run on 1M issues, at the end of a phase (D-032); the first run generates them (about six minutes)
	@$(STRESS_COMPOSE) --progress quiet up -d --wait
	@set -o pipefail; SQLX_OFFLINE=true PROSTOR_BENCH_DATABASE_URL=postgres://prostor:prostor@127.0.0.1:5435/prostor_stress \
	cargo run --release --locked -p prostor-bench -- --scale 1 $(BENCH_ARGS) 2>&1 | $(QUIET) --filter; \
	status=$$?; [ -n "$(BENCH_KEEP)" ] || $(STRESS_COMPOSE) --progress quiet down; exit $$status

bench-down: ## Stop the benchmark databases, keep their datasets
	$(BENCH_COMPOSE) down
	$(STRESS_COMPOSE) down

api: db-migrate ## Regenerate the API document and the web app's TypeScript types from the server
	@$(QUIET) --name api \
	  'api document: PROSTOR_UPDATE_API=1 cargo nextest run -p prostor-server --test openapi' \
	  'api types: $(NPM) run -s api'

db-up: ## Start PostgreSQL (port 5433) and Mailpit (http://127.0.0.1:8025)
	@$(COMPOSE) --progress quiet up -d --wait

db-down: ## Stop PostgreSQL and Mailpit, keep their data
	$(COMPOSE) down

db-reset: ## Stop PostgreSQL and Mailpit and delete their data (also test databases)
	$(COMPOSE) down -v

db-migrate: db-up ## Apply migrations to the dev database
	@sqlx migrate run --source $(MIGRATIONS)

db-prepare: db-migrate ## Save compile-time query checks to .sqlx/ (after changing SQL)
	@$(AWAKE) $(QUIET) --name db-prepare 'sqlx cache: cargo sqlx prepare --workspace -- --all-targets'

sqlx-check: db-migrate ## Verify the committed .sqlx/ against the database without refreshing it (not in the gate, D-060)
	@$(AWAKE) $(QUIET) --name sqlx-check 'sqlx cache: cargo sqlx prepare --workspace --check -- --all-targets'

clean: ## Remove build outputs
	cargo clean
	rm -rf web/build web/.svelte-kit web/.vitest
