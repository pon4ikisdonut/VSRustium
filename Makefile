.PHONY: build release run test lint fmt fmt-fix check-features smoke clean

CRATES := vsr-core vsr-config vsr-editor vsr-syntax vsr-workspace vsr-git vsr-terminal vsr-lsp vsr-app

build:
	cargo build --workspace

release:
	cargo build --release -p vsr-app

run:
	cargo run -p vsr-app -- $(ARGS)

smoke:
	cargo run -p vsr-app -- --version
	cargo run -p vsr-app -- --smoke-test

test:
	cargo test --workspace

lint:
	cargo clippy --workspace --all-targets -- -D warnings

fmt:
	cargo fmt --all -- --check

fmt-fix:
	cargo fmt --all

check-features:
	@for crate in $(CRATES); do \
		echo "==> cargo check -p $$crate"; \
		cargo check -p $$crate || exit 1; \
	done

clean:
	cargo clean
