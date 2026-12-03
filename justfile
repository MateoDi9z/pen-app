dev:
    bun tauri dev

test:
    cargo test --manifest-path src-tauri/Cargo.toml

check:
    cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
    bun run check

build:
    bun tauri build
