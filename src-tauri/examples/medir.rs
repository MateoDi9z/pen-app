//! Mide traer → limpiar → editar → devolver sobre carpetas de PRUEBA.
//! Uso: cargo run --release --example medir -- <raíz pendrive> <raíz Mac> <proyecto> <repo>
//! Nunca apuntarlo a `pen-proyects` ni a `~/Projects` (AGENTS.md regla 7): se niega.

use penapp_lib::engine::{
    Cancel, ConflictPolicy, Excludes, Progress, RepoPaths, ReturnOutcome, bring, clean_regen, fsutil::human_bytes,
    give_back, snapshot::total_bytes,
};
use std::{env, fs, io::Write, path::PathBuf, process::exit, time::Instant};

fn main() {
    let a: Vec<String> = env::args().skip(1).collect();
    let [drive, mac, project, repo] = a.as_slice() else {
        eprintln!("uso: medir <raíz pendrive> <raíz Mac> <proyecto> <repo>");
        exit(2);
    };
    let home = env::var("HOME").unwrap_or_default();
    if drive.contains("pen-proyects") || mac.starts_with(&format!("{home}/Projects")) {
        eprintln!("Me niego: esas son las carpetas reales. Usá carpetas de prueba.");
        exit(2);
    }
    let p = RepoPaths::new(&PathBuf::from(mac), &PathBuf::from(drive), project, repo).unwrap_or_else(|e| {
        eprintln!("{e}");
        exit(1)
    });
    let (ex, cancel, quiet) = (Excludes::default(), Cancel::default(), |_: &Progress| {});

    let t = Instant::now();
    let out = bring(&p, &ex, &quiet, &cancel).unwrap_or_else(|e| fail("traer", e));
    let files = out.snapshot.len();
    println!(
        "traer:    {:>7.2} s  ({files} entradas, {}, regenerables: {:?})",
        t.elapsed().as_secs_f64(),
        human_bytes(total_bytes(&out.snapshot)),
        out.regen_dirs
    );

    let t = Instant::now();
    clean_regen(&p, &ex, &out.regen_dirs, &cancel).unwrap_or_else(|e| fail("limpiar", e));
    println!("limpiar:  {:>7.2} s", t.elapsed().as_secs_f64());

    // Un archivo nuevo y uno cambiado, como una sesión de trabajo corta.
    fs::write(p.mac.join("penapp-medicion.txt"), "hola\n").unwrap_or_else(|e| fail("editar", e));
    if let Ok(mut f) = fs::OpenOptions::new().append(true).open(p.mac.join(".env")) {
        let _ = writeln!(f, "# penapp-medicion");
    }

    let t = Instant::now();
    let bk = p.drive_root.join(".penapp/conflictos/medir");
    match give_back(&p, &out.snapshot, &ex, ConflictPolicy::Stop, &bk, &quiet, &cancel) {
        Ok(ReturnOutcome::Done { warnings }) => {
            println!("devolver: {:>7.2} s  (avisos: {warnings:?})", t.elapsed().as_secs_f64())
        }
        Ok(ReturnOutcome::Conflicts(c)) => println!("devolver: {} conflictos (no se aplicó nada)", c.len()),
        Err(e) => fail("devolver", e),
    }
}

fn fail(what: &str, e: impl std::fmt::Display) -> ! {
    eprintln!("falló {what}: {e}");
    exit(1)
}
