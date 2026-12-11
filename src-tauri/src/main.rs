// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    let mut args = std::env::args();
    let invoked_as_pen = args.next().and_then(|s| std::path::Path::new(&s).file_name().map(|s| s == "pen")).unwrap_or(false);
    let mut rest: Vec<String> = args.collect();
    if invoked_as_pen || rest.first().is_some_and(|s| s == "--pen") {
        if !invoked_as_pen { rest.remove(0); }
        if let Err(e) = penapp_lib::cli::run(&rest) {
            eprintln!("{e}");
            std::process::exit(1);
        }
        return;
    }
    penapp_lib::run();
}
