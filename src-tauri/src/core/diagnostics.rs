use std::path::Path;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

/// Local counters of one lyrics provider. They contain no user data.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderStat {
    pub provider: String,
    pub calls: u64,
    pub successes: u64,
    pub empty: u64,
    pub errors: u64,
    pub rate_limited: u64,
    pub unavailable: u64,
    pub total_ms: u64,
    pub last_ms: u64,
}

/// Runtime counters reported by the diagnostics page.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Diagnostics {
    pub app_version: String,
    pub core_api_version: String,
    pub platform: String,
    pub startup_ms: f64,
    pub uptime_ms: f64,
    pub rss_bytes: u64,
    pub virtual_bytes: u64,
    pub modules_installed: usize,
    pub modules_enabled: usize,
    pub wasm_instances: usize,
    pub plugin_calls: u64,
    pub event_subscribers: usize,
    /// Provider counters live in memory only; no request ever leaves the app.
    pub lyrics_providers: Vec<ProviderStat>,
}

/// Resource usage of the machine the application runs on.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemMetrics {
    /// Load of the whole machine in percent, averaged between two samples.
    pub cpu_percent: f64,
    pub cpu_cores: usize,
    pub memory_percent: f64,
    pub memory_used_bytes: u64,
    pub memory_total_bytes: u64,
    pub memory_available_bytes: u64,
    pub disk_percent: f64,
    pub disk_used_bytes: u64,
    pub disk_total_bytes: u64,
    pub disk_free_bytes: u64,
    /// Volume the application data lives on, for example `C:`.
    pub disk_label: String,
}

/// Working set size of the current process in bytes.
#[cfg(windows)]
pub fn working_set_bytes() -> u64 {
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    unsafe {
        let mut counters: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        counters.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        let handle = GetCurrentProcess();
        if GetProcessMemoryInfo(
            handle,
            &mut counters,
            std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ) != 0
        {
            counters.WorkingSetSize as u64
        } else {
            0
        }
    }
}

#[cfg(not(windows))]
pub fn working_set_bytes() -> u64 {
    0
}

/// Committed (pagefile) memory of the current process in bytes.
#[cfg(windows)]
pub fn committed_bytes() -> u64 {
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    unsafe {
        let mut counters: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        counters.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        let handle = GetCurrentProcess();
        if GetProcessMemoryInfo(
            handle,
            &mut counters,
            std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ) != 0
        {
            counters.PagefileUsage as u64
        } else {
            0
        }
    }
}

#[cfg(not(windows))]
pub fn committed_bytes() -> u64 {
    0
}

/// CPU time counters of the machine.
#[derive(Debug, Clone, Copy, Default)]
struct CpuTimes {
    idle: u64,
    kernel: u64,
    user: u64,
}

/// Reads the CPU time counters of the machine.
#[cfg(windows)]
fn read_cpu_times() -> Option<CpuTimes> {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::GetSystemTimes;

    unsafe {
        let mut idle: FILETIME = std::mem::zeroed();
        let mut kernel: FILETIME = std::mem::zeroed();
        let mut user: FILETIME = std::mem::zeroed();
        if GetSystemTimes(&mut idle, &mut kernel, &mut user) == 0 {
            return None;
        }
        Some(CpuTimes {
            idle: filetime_value(idle),
            kernel: filetime_value(kernel),
            user: filetime_value(user),
        })
    }
}

#[cfg(not(windows))]
fn read_cpu_times() -> Option<CpuTimes> {
    None
}

/// Converts a FILETIME into a count of 100 nanosecond ticks.
#[cfg(windows)]
fn filetime_value(value: windows_sys::Win32::Foundation::FILETIME) -> u64 {
    ((value.dwHighDateTime as u64) << 32) | value.dwLowDateTime as u64
}

/// Keeps the previous CPU sample so the load can be computed between calls.
#[derive(Default)]
pub struct CpuSampler {
    previous: Mutex<Option<CpuTimes>>,
}

impl CpuSampler {
    pub fn new() -> Self {
        Self {
            previous: Mutex::new(None),
        }
    }

    /// Returns the load since the previous call; the first call reports zero.
    pub fn sample(&self) -> f64 {
        let Some(current) = read_cpu_times() else {
            return 0.0;
        };

        let mut guard = self.previous.lock().unwrap_or_else(|err| err.into_inner());
        let load = match *guard {
            Some(previous) => {
                let idle = current.idle.saturating_sub(previous.idle);
                let kernel = current.kernel.saturating_sub(previous.kernel);
                let user = current.user.saturating_sub(previous.user);
                let total = kernel + user;
                if total == 0 {
                    0.0
                } else {
                    let busy = total.saturating_sub(idle.min(total));
                    busy as f64 / total as f64 * 100.0
                }
            }
            None => 0.0,
        };
        *guard = Some(current);
        load.clamp(0.0, 100.0)
    }
}

/// Total and available physical memory of the machine.
pub fn memory_status() -> Option<(u64, u64)> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

        unsafe {
            let mut status: MEMORYSTATUSEX = std::mem::zeroed();
            status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
            if GlobalMemoryStatusEx(&mut status) == 0 {
                return None;
            }
            Some((status.ullTotalPhys, status.ullAvailPhys))
        }
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Total and free space of the volume that holds `path`.
pub fn disk_status(path: &Path) -> Option<(u64, u64)> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

        let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        wide.push(0);

        unsafe {
            let mut available = 0u64;
            let mut total = 0u64;
            let mut free = 0u64;
            if GetDiskFreeSpaceExW(wide.as_ptr(), &mut available, &mut total, &mut free) == 0 {
                return None;
            }
            Some((total, free))
        }
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        None
    }
}

/// Volume label of a path, for example `C:`.
pub fn volume_label(path: &Path) -> String {
    let text = path.to_string_lossy();
    if text.len() >= 2 && text.as_bytes()[1] == b':' {
        text[..2].to_string()
    } else {
        String::new()
    }
}
