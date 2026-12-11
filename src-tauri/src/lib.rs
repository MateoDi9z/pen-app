pub mod commands;
pub mod cli;
pub mod config;
pub mod drive;
pub mod engine;
pub mod events;
pub mod library;
pub mod migration;
pub mod runtime;
pub mod setup;
pub mod state;
pub mod vault;
pub mod worker;

use config::Config;
use engine::fsutil::unique_name;
use events::{Event, Sink};
use state::{State, reconcile};
use std::path::Path;
use std::sync::Arc;
use tauri::{Emitter, Manager};

struct TauriSink(tauri::AppHandle);

impl Sink for TauriSink {
    fn emit(&self, ev: Event) {
        let _ = self.0.emit("penapp", ev);
    }
}

/// Un archivo ilegible se aparta (nunca se pisa) y se arranca con el valor por defecto.
fn load_or_quarantine<T: Default>(data_dir: &Path, file: &str, what: &str, load: impl Fn(&Path) -> engine::Result<T>, notices: &mut Vec<String>) -> T {
    load(data_dir).unwrap_or_else(|_| {
        let aside = format!("{file}.corrupto-{}", unique_name());
        match std::fs::rename(data_dir.join(file), data_dir.join(&aside)) {
            Ok(()) => notices.push(format!("Tu {file} estaba dañado: lo guardé como {aside} y arranqué con {what} por defecto.")),
            Err(e) => notices.push(format!("Tu {file} está dañado y no pude apartarlo ({e}): arranqué con {what} por defecto.")),
        }
        T::default()
    })
}

pub(crate) fn startup_reconcile(data: &Path, config: &mut Config, state: &mut State) -> engine::Result<Vec<String>> {
    migration::recover(data, config)?;
    if vault::sync_archived(config) {
        config.save(data)?;
    }
    let mut notices = reconcile(config, state, data, true);
    notices.extend(vault::purge_verified(config));
    state.save(data)?;
    Ok(notices)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let data_dir = match cli::data_dir() {
        Ok(data) => data,
        Err(e) => { eprintln!("{e}"); return; }
    };
    let owner = match runtime::Owner::acquire(&data_dir) {
        Ok(owner) => owner,
        Err(e) => { eprintln!("No pude adquirir el runtime de PENAPP: {e}"); return; }
    };
    tauri::Builder::default()
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_dialog::init())
        .setup(move |app| {
            if app.path().app_data_dir()?.canonicalize()? != data_dir.canonicalize()? {
                return Err("La carpeta de datos no coincide con la protegida por el lock.".into());
            }
            std::fs::create_dir_all(&data_dir)?;
            let mut notices = Vec::new();
            let mut config: Config = load_or_quarantine(&data_dir, "config.json", "la config", Config::load, &mut notices);
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.set_theme(commands::native_theme(config.theme)); // cosmético: si falla, queda el del sistema
            }
            let mut state: State = load_or_quarantine(&data_dir, "state.json", "el estado", State::load, &mut notices);
            match startup_reconcile(&data_dir, &mut config, &mut state) {
                Ok(warnings) => notices.extend(warnings),
                Err(e) => notices.push(format!("Migración pendiente: {e}")),
            }
            let sink: Arc<dyn Sink> = Arc::new(TauriSink(app.handle().clone()));
            let runtime = runtime::Runtime::from_loaded(&owner, data_dir.clone(), config, state, sink, notices)?;
            let core = runtime.core.clone();
            let ipc_core = core.clone();
            let server = owner.serve(move |message| runtime::handle(&ipc_core, message))?;
            let c = core.clone();
            match drive::watch_volumes(move || commands::on_volumes_changed(&c)) {
                Ok(w) => *core.watcher.lock().unwrap_or_else(|e| e.into_inner()) = Some(w),
                Err(e) => core.notices.lock().unwrap_or_else(|e| e.into_inner()).push(format!("No pude vigilar los discos: {e}")),
            }
            app.manage(core);
            app.manage(server);
            app.manage(runtime);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_view,
            commands::save_settings,
            commands::migrate_drive,
            commands::archive_project,
            commands::restore_project,
            commands::retry_vault_op,
            commands::set_theme,
            commands::save_project,
            commands::remove_project,
            commands::scan_project,
            commands::set_repos,
            commands::suggest_steps,
            commands::enqueue,
            commands::cancel_current,
            commands::dequeue,
            commands::resolve_both,
            commands::retry_setup,
            commands::cancel_setup,
            commands::read_log,
            commands::open_in,
            commands::install_cli,
            commands::list_worktrees,
            commands::remove_worktree,
            commands::clone_repo,
            commands::open_root,
            commands::repos_size,
            commands::eject_drive,
            commands::drive_holders,
            commands::force_eject,
            commands::update_app,
            commands::check_update,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
