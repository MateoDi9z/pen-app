//! Mide traer → limpiar → editar → devolver sobre carpetas de PRUEBA.
//! Uso: cargo run --release --example medir -- <raíz pendrive> <raíz Mac> <proyecto> <repo>
//! Nunca apuntarlo a las carpetas reales de la app (AGENTS.md regla 7): se niega si están en su config.

use penapp_lib::engine::{
    Cancel, ConflictPolicy, Excludes, Progress, RepoPaths, ReturnOutcome, bring, clean_regen, fsutil::human_bytes,
    give_back, purge_dir_contents, snapshot::total_bytes,
};
use std::{env, fs, io::Write, path::PathBuf, process::exit, time::Instant};

fn main() {
    let a: Vec<String> = env::args().skip(1).collect();
    let (drive, mac, project, repo, paso) = match a.as_slice() {
        [d, m, p, r] => (d, m, p, r, None),
        [d, m, p, r, c] => (d, m, p, r, Some(c)),
        _ => {
            eprintln!("uso: medir <raíz pendrive> <raíz Mac> <proyecto> <repo> [comando de preparación]");
            exit(2);
        }
    };
    if is_real(drive) || is_real(mac) {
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

    // Como la preparación de la app: el comando corre adentro de la copia de la Mac.
    if let Some(cmd) = paso {
        let t = Instant::now();
        let ok = std::process::Command::new("/bin/sh").arg("-c").arg(cmd).current_dir(&p.mac).status().is_ok_and(|s| s.success());
        if !ok {
            fail("preparar", cmd);
        }
        println!("preparar: {:>7.2} s  ({cmd})", t.elapsed().as_secs_f64());
    }

    // Un archivo nuevo y uno cambiado, como una sesión de trabajo corta.
    fs::write(p.mac.join("penapp-medicion.txt"), "hola\n").unwrap_or_else(|e| fail("editar", e));
    if let Ok(mut f) = fs::OpenOptions::new().append(true).open(p.mac.join(".env")) {
        let _ = writeln!(f, "# penapp-medicion");
    }

    let t = Instant::now();
    let bk = p.drive_root.join(".penapp/conflictos/medir");
    match give_back(&p, &out.snapshot, &ex, ConflictPolicy::Stop, &bk, &quiet, &cancel) {
        Ok(ReturnOutcome::Done { warnings }) => {
            // como el worker: la papelera se vacía al terminar
            let root = PathBuf::from(mac);
            purge_dir_contents(&root.join(".penapp/trash"), &root).unwrap_or_else(|e| fail("vaciar la papelera", e));
            println!("devolver: {:>7.2} s  (avisos: {warnings:?})", t.elapsed().as_secs_f64())
        }
        Ok(ReturnOutcome::Conflicts(c)) => println!("devolver: {} conflictos (no se aplicó nada)", c.len()),
        Err(e) => fail("devolver", e),
    }
}

/// ¿`dir` es (o está dentro de, o contiene) una carpeta que la app usa de verdad? Se lee su config.
fn is_real(dir: &str) -> bool {
    let home = env::var("HOME").unwrap_or_default();
    let cfg = format!("{home}/Library/Application Support/com.penapp.desktop/config.json");
    let Ok(v) = fs::read_to_string(cfg).map(|s| serde_json::from_str::<serde_json::Value>(&s).unwrap_or_default()) else {
        return false;
    };
    let mut real: Vec<String> = v["drives"].as_array().into_iter().flatten().filter_map(|d| d["root"].as_str().map(String::from)).collect();
    real.extend(v["mac_root"].as_str().map(String::from));
    let dir = PathBuf::from(dir);
    real.iter().map(PathBuf::from).any(|r| dir.starts_with(&r) || r.starts_with(&dir))
}

fn fail(what: &str, e: impl std::fmt::Display) -> ! {
    eprintln!("falló {what}: {e}");
    exit(1)
}
