//! How full and how busy the machine is, for the operator's dashboard. A container sees the host's load and memory in
//! `/proc`, and its own disk is the host's.

use serde::Serialize;
use utoipa::ToSchema;

#[derive(Serialize, ToSchema)]
pub struct AdminServer {
    pub cpus: u32,
    /// Programs that wanted a processor, averaged over 15 minutes. Above `cpus` they wait for each other.
    pub load: f64,
    pub memory_bytes: u64,
    /// What programs hold, without the file cache the kernel gives back when asked.
    pub memory_used: u64,
    pub swap_bytes: u64,
    pub swap_used: u64,
    pub disk_bytes: u64,
    pub disk_used: u64,
}

/// None where the system does not tell, on a developer's Mac for example.
pub fn now() -> Option<AdminServer> {
    let load = std::fs::read_to_string("/proc/loadavg").ok()?.split_whitespace().nth(2)?.parse().ok()?;
    let memory = std::fs::read_to_string("/proc/meminfo").ok()?;
    let bytes = |name: &str| {
        let line = memory.lines().find_map(|line| line.strip_prefix(name)?.strip_prefix(':'))?;
        Some(line.split_whitespace().next()?.parse::<u64>().ok()? * 1024)
    };
    let cpus = std::fs::read_to_string("/proc/cpuinfo").ok()?.lines().filter(|line| line.starts_with("processor")).count();
    let disk = rustix::fs::statvfs("/").ok()?;
    let memory_bytes = bytes("MemTotal")?;
    let swap_bytes = bytes("SwapTotal")?;
    Some(AdminServer {
        cpus: u32::try_from(cpus).ok()?,
        load,
        memory_bytes,
        memory_used: memory_bytes.saturating_sub(bytes("MemAvailable")?),
        swap_bytes,
        swap_used: swap_bytes.saturating_sub(bytes("SwapFree")?),
        disk_bytes: disk.f_blocks * disk.f_frsize,
        // What is kept for root counts as used, nobody else can write there.
        disk_used: disk.f_blocks.saturating_sub(disk.f_bavail) * disk.f_frsize,
    })
}
