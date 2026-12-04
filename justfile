dev:
    bun tauri dev

test:
    cargo test --manifest-path src-tauri/Cargo.toml

check:
    cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
    bun run check

build:
    bun tauri build

# tiempos reales de traer/limpiar/devolver (SOLO carpetas de prueba, nunca las carpetas reales que use la app)
medir drive mac project repo:
    cargo run --release --manifest-path src-tauri/Cargo.toml --example medir -- {{drive}} {{mac}} {{project}} {{repo}}
