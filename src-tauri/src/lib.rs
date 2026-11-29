mod blueprint_import;
mod inventory;
mod member_token;
mod resources;
mod storage;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
  tauri::Builder::default()
    .manage(blueprint_import::ImportState::default())
    .invoke_handler(tauri::generate_handler![
      blueprint_import::blueprint_folder,
      blueprint_import::choose_blueprint_folder,
      blueprint_import::scan_blueprints,
      blueprint_import::associate_blueprint,
      blueprint_import::prepare_blueprint_import,
      member_token::read_corpo_token,
      member_token::remember_corpo_token,
      member_token::forget_corpo_token,
    ])
    .plugin(tauri_plugin_opener::init())
    .setup(|app| {
      if cfg!(debug_assertions) {
        app.handle().plugin(
          tauri_plugin_log::Builder::default()
            .level(log::LevelFilter::Info)
            .build(),
        )?;
      }
      Ok(())
    })
    .run(tauri::generate_context!())
    .expect("error while building tauri application");
}
