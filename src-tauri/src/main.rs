// En Windows el mismo binario actúa como pen.exe: el subsistema de consola
// permite que el shell espere el resultado y redirija stdout/stderr.

fn main() {
    let mut args = std::env::args_os();
    let invoked_as_pen = args.next().is_some_and(|s| {
        std::path::Path::new(&s).file_name().is_some_and(|name| {
            #[cfg(windows)]
            return name.eq_ignore_ascii_case("pen.exe");
            #[cfg(not(windows))]
            return name == "pen";
        })
    });
    let mut rest: Vec<_> = args.collect();
    let explicit_cli = rest.first().is_some_and(|s| s == "--pen");
    #[cfg(windows)]
    if invoked_as_pen && !explicit_cli {
        match penapp_lib::cli::run_launcher(&rest) {
            Ok(code) => std::process::exit(code),
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
    }
    if invoked_as_pen || explicit_cli {
        if explicit_cli {
            rest.remove(0);
        }
        let result = rest
            .into_iter()
            .map(|s| s.into_string())
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| "Los argumentos de pen deben ser Unicode.".to_string())
            .and_then(|args| penapp_lib::cli::run(&args));
        if let Err(e) = result {
            eprintln!("{e}");
            std::process::exit(1);
        }
        return;
    }
    #[cfg(windows)]
    // SAFETY: Desasocia únicamente la consola de este proceso, en modo GUI.
    unsafe {
        windows_sys::Win32::System::Console::FreeConsole()
    };
    penapp_lib::run();
}
