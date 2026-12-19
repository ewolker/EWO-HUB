use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, RwLock};
use std::time::Instant;

use tauri::{AppHandle, Emitter, Manager};

use crate::core::config::ConfigStore;
use crate::core::diagnostics::CpuSampler;
use crate::core::error::{AppError, AppResult};
use crate::core::events::EventBus;
use crate::core::logging::{LogLevel, Logger};
use crate::core::state::AppPhase;
use crate::plugin::api::CORE_API_VERSION;
use crate::plugin::host::MetricsSnapshot;
use crate::plugin::manager::PluginManager;
use crate::plugin::services::artist::ArtistService;
use crate::plugin::services::collection::CollectionService;
use crate::plugin::services::favorite_artists::FavoriteArtists;
use crate::plugin::services::hitmoz::HitMozService;
use crate::plugin::services::liked_order::LikedOrder;
use crate::plugin::services::likes::LikeStore;
use crate::plugin::services::local::LocalLibrary;
use crate::plugin::services::local_music::{LocalMusicService, LocalStreams};
use crate::plugin::services::local_playlists::LocalPlaylists;
use crate::plugin::services::local_roots::LocalRoots;
use crate::plugin::services::media::MediaService;
use crate::plugin::services::mix::MixService;
use crate::plugin::services::music::MusicService;

/// Shared application context handed to every IPC command.
pub struct AppContext {
    pub config: Arc<ConfigStore>,
    pub logger: Arc<Logger>,
    pub events: EventBus,
    pub plugins: Arc<PluginManager>,
    pub metrics: Arc<RwLock<MetricsSnapshot>>,
    pub music: Arc<MusicService>,
    pub media: Arc<MediaService>,
    /// Local file source of the shell. Modules never receive this service.
    pub local_music: Arc<LocalMusicService>,
    /// Unified collection of local and Yandex tracks.
    pub collection: Arc<CollectionService>,
    pub artists: Arc<ArtistService>,
    pub favorite_artists: Arc<FavoriteArtists>,
    /// External catalogue of whole recordings. It has no account and no
    /// module, so the shell owns the adapter itself.
    pub hitmoz: Arc<HitMozService>,
    pub phase: RwLock<AppPhase>,
    pub startup_ms: AtomicU64,
    pub started: Instant,
    pub data_dir: PathBuf,
    /// Keeps the previous CPU sample so the load can be computed between calls.
    pub cpu_sampler: CpuSampler,
}

impl AppContext {
    /// Boots the core: directories, configuration, logging, module registry.
    pub fn bootstrap(app: AppHandle, started: Instant) -> AppResult<Self> {
        let phase_ms = |started: &Instant| started.elapsed().as_secs_f64() * 1000.0;
        let enter_ms = phase_ms(&started);

        let data_dir = app
            .path()
            .app_data_dir()
            .map_err(|err| AppError::Io(std::io::Error::other(err.to_string())))?;
        #[cfg(debug_assertions)]
        let audit_path = std::env::var_os("EWO_LIKED_AUDIO_AUDIT").map(std::path::PathBuf::from);

        let plugins_dir = data_dir.join("plugins");
        let state_dir = data_dir.join("state");
        let logs_dir = data_dir.join("logs");
        let themes_dir = data_dir.join("themes");
        let wallpapers_dir = data_dir.join("wallpapers");
        let music_dir = data_dir.join("music");
        for dir in [
            &plugins_dir,
            &state_dir,
            &logs_dir,
            &themes_dir,
            &wallpapers_dir,
            &music_dir,
        ] {
            std::fs::create_dir_all(dir)?;
        }

        let config = Arc::new(ConfigStore::load(&data_dir)?);
        config.set_music_edition(ewo_music_core::TrackSearchEdition::Uncensored)?;
        let settings = config.snapshot().settings;
        let events = EventBus::new();
        let logger = Arc::new(Logger::new(
            &logs_dir,
            LogLevel::parse(&settings.log_level).unwrap_or(LogLevel::Info),
            settings.max_log_entries,
            events.clone(),
        )?);

        let metrics = Arc::new(RwLock::new(MetricsSnapshot {
            core_api_version: CORE_API_VERSION.to_string(),
            ..Default::default()
        }));

        // The music credential lives outside the module sandbox and is bound
        // to the Windows user profile through DPAPI.
        let music = Arc::new(MusicService::with_config_and_lyrics(
            data_dir.join("secrets").join("yandex-music.bin"),
            config.clone(),
            music_dir.join("lyrics.json"),
        )?);
        // The HitMoz catalogue is an external source of whole recordings.
        // It needs no account and no module, so the adapter is attached to
        // the shared player right here. Confirmed file links are kept in the
        // music directory: the delivery network serves them by a stable
        // address, so a known track starts without a page request.
        let hitmoz = Arc::new(HitMozService::with_cache(
            music_dir.join("hitmoz_links.json"),
        )?);
        music.attach_hitmoz(hitmoz.clone());
        // Likes of the local library and future providers live in the shell,
        // never in the Yandex account and never inside a module sandbox.
        #[cfg(debug_assertions)]
        let likes = Arc::new(if audit_path.is_some() {
            LikeStore::open_with_migration(music_dir.clone(), false)?
        } else {
            LikeStore::open(music_dir.clone())?
        });
        #[cfg(not(debug_assertions))]
        let likes = Arc::new(LikeStore::open(music_dir.clone())?);
        // The account does not tell when a track was liked. The shell keeps
        // that moment to show the likes of every source in one order.
        let like_order = Arc::new(LikedOrder::open(music_dir.clone())?);
        let media = Arc::new(MediaService::with_likes(
            events.clone(),
            music.clone(),
            likes.clone(),
            data_dir.join("media-history.json"),
        ));
        // EWO MIX belongs to the host: it sees the account, the external
        // catalogues, the local likes and the listening history, none of which
        // a sandboxed module is allowed to read.
        let favorite_artists = Arc::new(FavoriteArtists::open(
            music_dir.join("favorite-artists.json"),
        )?);
        let local_playlists = Arc::new(LocalPlaylists::open(music_dir.clone())?);
        let mix = Arc::new(
            MixService::open(music_dir.clone(), music.clone(), likes.clone())?
                .with_playlists(local_playlists.clone())
                .with_favorite_artists(favorite_artists.clone())
                .with_logger(logger.clone()),
        );
        media.attach_mix(mix);

        // The local source is a shell feature: the library owns the files and
        // the asset scope, while the shared player only sees a prepared URL.
        let local_library = Arc::new(LocalLibrary::open(music_dir.clone())?);
        let local_streams = Arc::new(LocalStreams::new(app.clone(), local_library));
        local_streams.restore_permissions();
        music.attach_local_streams(local_streams.clone());
        let local_roots = Arc::new(LocalRoots::open(music_dir.clone())?);
        let local_music = Arc::new(LocalMusicService::new(
            local_streams,
            media.clone(),
            local_roots,
            local_playlists.clone(),
            app.clone(),
        ));
        let collection = Arc::new(CollectionService::new(
            local_music.clone(),
            local_playlists,
            likes,
            like_order,
            music.clone(),
            media.clone(),
        ));
        #[cfg(debug_assertions)]
        if let Some(path) = audit_path {
            let service = collection.clone();
            tauri::async_runtime::spawn_blocking(move || service.audit_liked_audio(&path));
        }
        let artists = Arc::new(ArtistService::new(
            music.clone(),
            hitmoz.clone(),
            local_music.clone(),
            collection.clone(),
        )?);

        let plugins = Arc::new(PluginManager::new(
            app.clone(),
            config.clone(),
            logger.clone(),
            events.clone(),
            plugins_dir,
            state_dir,
            metrics.clone(),
            music.clone(),
            media.clone(),
        )?);

        let core_ms = phase_ms(&started);

        plugins.seed_builtin_modules();
        plugins.refresh_metrics();
        let modules_ms = phase_ms(&started);

        // Forward core events to the frontend so the UI can react to
        // installations, permission changes and log entries.
        let bus = events.clone();
        let handle = app.clone();
        tauri::async_runtime::spawn(async move {
            let mut receiver = bus.subscribe();
            while let Ok(event) = receiver.recv().await {
                let _ = handle.emit("hub://event", event);
            }
        });

        let startup_ms = started.elapsed().as_secs_f64() * 1000.0;
        metrics.write().unwrap().startup_ms = startup_ms as u64;

        logger.info(
            "core",
            format!(
                "core ready in {startup_ms:.1} ms (api {CORE_API_VERSION}) \
                 [runtime init {enter_ms:.1} ms, core {core_ms:.1} ms, modules {modules_ms:.1} ms]"
            ),
        );

        Ok(Self {
            config,
            logger,
            events,
            plugins,
            metrics,
            music,
            media,
            local_music,
            collection,
            artists,
            favorite_artists,
            hitmoz,
            phase: RwLock::new(AppPhase::Ready),
            startup_ms: AtomicU64::new(startup_ms as u64),
            started,
            data_dir,
            cpu_sampler: CpuSampler::new(),
        })
    }

    /// Uptime of the core in milliseconds.
    pub fn uptime_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }
}
