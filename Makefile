.PHONY: fmt fmt-check lint test build bench contracts-check e2e audit check

fmt:
	cargo fmt --all

fmt-check:
	cargo fmt --all -- --check

lint:
	cargo clippy --workspace --all-targets -- -D warnings

test:
	cargo test --workspace

build:
	cargo build --workspace

bench:
	cargo run --release --bin dacity-bench -- --txs 1000 --accounts 20 --block-interval-ms 50

contracts-check:
	cd contracts && npm run typecheck && npm run compile && npm audit --audit-level=high

e2e: build
	cd contracts && npm run compile && npm run test:e2e

audit:
	cd contracts && npm audit --audit-level=high

check: fmt-check lint test contracts-check e2e
