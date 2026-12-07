use tauri::State;

use crate::core::app::AppContext;
use crate::core::diagnostics::{
    committed_bytes, disk_status, memory_status, volume_label, working_set_bytes, Diagnostics,
    SystemMetrics,
};
use crate::core::logging::LogEntry;
use crate::plugin::api::CORE_API_VERSION;

#[tauri::command]
pub fn get_diagnostics(context: State<'_, AppContext>) -> Diagnostics {
    let modules = context.plugins.discover();
    let mut metrics = context.metrics.write().unwrap();
    metrics.modules_installed = modules.len();
    metrics.modules_enabled = modules.iter().filter(|module| module.enabled).count();
    metrics.wasm_instances = context.plugins.instance_count();

    Diagnostics {
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        core_api_version: CORE_API_VERSION.to_string(),
        platform: format!("{} / {}", std::env::consts::OS, std::env::consts::ARCH),
        startup_ms: context
            .startup_ms
            .load(std::sync::atomic::Ordering::Relaxed) as f64,
        uptime_ms: context.uptime_ms() as f64,
        rss_bytes: working_set_bytes(),
        virtual_bytes: committed_bytes(),
        modules_installed: metrics.modules_installed,
        modules_enabled: metrics.modules_enabled,
        wasm_instances: metrics.wasm_instances,
        plugin_calls: metrics.plugin_calls,
        event_subscribers: context.events.subscriber_count(),
        lyrics_providers: context.music.provider_stats(),
    }
}

/// Resource usage of the machine the application runs on.
#[tauri::command]
pub fn get_system_metrics(context: State<'_, AppContext>) -> SystemMetrics {
    let cpu_percent = context.cpu_sampler.sample();
    let (memory_total, memory_available) = memory_status().unwrap_or((0, 0));
    let (disk_total, disk_free) = disk_status(&context.data_dir).unwrap_or((0, 0));
    let memory_used = memory_total.saturating_sub(memory_available);
    let disk_used = disk_total.saturating_sub(disk_free);

    SystemMetrics {
        cpu_percent,
        cpu_cores: std::thread::available_parallelism()
            .map(|cores| cores.get())
            .unwrap_or(1),
        memory_percent: percent(memory_used, memory_total),
        memory_used_bytes: memory_used,
        memory_total_bytes: memory_total,
        memory_available_bytes: memory_available,
        disk_percent: percent(disk_used, disk_total),
        disk_used_bytes: disk_used,
        disk_total_bytes: disk_total,
        disk_free_bytes: disk_free,
        disk_label: volume_label(&context.data_dir),
    }
}

#[tauri::command]
pub fn get_logs(context: State<'_, AppContext>, limit: usize) -> Vec<LogEntry> {
    context.logger.entries(limit)
}

fn percent(part: u64, total: u64) -> f64 {
    if total == 0 {
        0.0
    } else {
        (part as f64 / total as f64 * 100.0).clamp(0.0, 100.0)
    }
}
