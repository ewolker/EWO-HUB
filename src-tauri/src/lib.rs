//! Project Hub - core of the modular desktop application hub.
//!
//! The crate is split into three layers:
//!  * `core`   - application lifecycle, configuration, events, logging, diagnostics.
//!  * `plugin` - manifest parsing, module registry, permissions and the WASM sandbox.
//!  * `commands` - the IPC surface consumed by the frontend.

pub mod commands;
pub mod core;
pub mod plugin;

use std::time::Instant;

use tauri::Manager;

use crate::core::app::AppContext;

pub fn run() {
    let started = Instant::now();

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(move |app| {
            let context = AppContext::bootstrap(app.handle().clone(), started)?;
            app.manage(context);

            // The window is created hidden to avoid a white flash on cold start;
            // it is revealed once the core finished booting.
            if let Some(window) = app.get_webview_window("main") {
                fit_to_screen(&window)?;
                window.show()?;
                window.set_focus()?;
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::app::get_app_info,
            commands::app::get_permissions_catalog,
            commands::app::open_external_url,
            commands::app::report_first_paint,
            commands::settings::get_settings,
            commands::settings::update_settings,
            commands::themes::list_custom_themes,
            commands::themes::read_custom_theme,
            commands::themes::import_theme,
            commands::themes::delete_custom_theme,
            commands::wallpapers::import_wallpaper,
            commands::wallpapers::read_wallpaper,
            commands::wallpapers::delete_wallpaper,
            commands::modules::list_modules,
            commands::modules::describe_module,
            commands::modules::dispatch_module_event,
            commands::modules::activate_module,
            commands::modules::deactivate_module,
            commands::modules::install_module,
            commands::modules::inspect_module_package,
            commands::modules::install_module_package,
            commands::modules::uninstall_module,
            commands::modules::set_module_enabled,
            commands::modules::set_module_permission,
            commands::media::get_media_state,
            commands::media::get_music_edition,
            commands::media::set_music_edition,
            commands::media::control_media,
            commands::media::start_track_wave,
            commands::media::start_artist_wave,
            commands::media::set_queue_dislike,
            commands::media::refresh_media_stream,
            commands::media::restore_queue,
            commands::media::get_track_lyrics,
            commands::media::get_track_timed_lyrics,
            commands::local_music::list_local_tracks,
            commands::local_music::get_local_track,
            commands::local_music::query_local_tracks,
            commands::local_music::import_local_tracks,
            commands::local_music::export_local_track,
            commands::local_music::list_local_roots,
            commands::local_music::add_local_root,
            commands::local_music::remove_local_root,
            commands::local_music::scan_local_music,
            commands::local_music::cancel_local_scan,
            commands::local_music::update_local_metadata,
            commands::local_music::reset_local_metadata,
            commands::local_music::list_local_playlists,
            commands::local_music::create_local_playlist,
            commands::local_music::rename_local_playlist,
            commands::local_music::delete_local_playlist,
            commands::local_music::add_local_playlist_track,
            commands::local_music::remove_local_playlist_track,
            commands::local_music::move_local_playlist_track,
            commands::local_music::play_local_playlist,
            commands::local_music::queue_local_playlist,
            commands::local_music::choose_local_replacement,
            commands::local_music::confirm_local_relink,
            commands::local_music::cancel_local_relink,
            commands::local_music::remove_local_track,
            commands::local_music::play_local_track,
            commands::local_music::queue_local_track,
            commands::collection::get_music_collection,
            commands::collection::get_music_collection_liked_page,
            commands::collection::search_hitmoz,
            commands::collection::suggest_music_artists,
            commands::collection::music_releases,
            commands::collection::music_search_history,
            commands::collection::music_search_library,
            commands::collection::search_audius,
            commands::collection::search_external_catalog,
            commands::collection::get_external_track_link,
            commands::collection::get_artist_page,
            commands::collection::list_favorite_artists,
            commands::collection::set_favorite_artist,
            commands::collection::get_artist_album_tracks,
            commands::collection::play_artist_rows,
            commands::collection::resolve_artist_track,
            commands::collection::get_hitmoz_download,
            commands::collection::get_hitmoz_page,
            commands::collection::set_collection_like,
            commands::collection::set_collection_recording,
            commands::collection::automatic_collection_recording,
            commands::collection::play_collection_tracks,
            commands::collection::enqueue_collection_tracks,
            commands::collection::create_collection_playlist,
            commands::collection::rename_collection_playlist,
            commands::collection::delete_collection_playlist,
            commands::collection::add_collection_playlist_track,
            commands::collection::remove_collection_playlist_track,
            commands::collection::move_collection_playlist_track,
            commands::collection::play_collection_playlist,
            commands::collection::enqueue_collection_playlist,
            commands::store::get_catalog,
            commands::diagnostics::get_diagnostics,
            commands::diagnostics::get_system_metrics,
            commands::diagnostics::get_logs,
        ])
        .run(tauri::generate_context!())
        .expect("failed to run Project Hub");
}

/// Sizes the main window to the work area of its monitor.
///
/// A window size given in the configuration is a logical size: on a display
/// with 150 % scaling it is 1.5 times bigger in pixels and may not fit the
/// screen at all. The window therefore follows the monitor it opens on.
fn fit_to_screen(window: &tauri::WebviewWindow) -> tauri::Result<()> {
    let Some(monitor) = window.current_monitor()? else {
        return Ok(());
    };

    let scale = monitor.scale_factor();
    let work = monitor.work_area().size.to_logical::<f64>(scale);
    let width = (work.width * 0.94).clamp(640.0, 1280.0);
    let height = (work.height * 0.92).clamp(480.0, 820.0);

    window.set_size(tauri::LogicalSize::new(width, height))?;
    window.center()?;
    Ok(())
}
