use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::env;
use std::ffi::OsString;
use std::mem::{size_of, zeroed};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::os::windows::ffi::OsStringExt;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Graphics::Gdi::{EnumDisplayDevicesW, DISPLAY_DEVICEW};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, GetIfTable, MIB_IFTABLE, MIB_TCP6ROW_OWNER_PID,
    MIB_TCP6TABLE_OWNER_PID, MIB_TCPROW_OWNER_PID, MIB_TCPTABLE_OWNER_PID,
    TCP_TABLE_OWNER_PID_LISTENER,
};
use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, FindClose, FindFirstFileW, FindNextFileW,
    GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDriveStringsW, GetVolumeInformationW,
    OPEN_EXISTING, WIN32_FIND_DATAW,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::FSCTL_GET_REPARSE_POINT;
use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::{
    GetSystemTimes, OpenProcess, TerminateProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_TERMINATE, PROCESS_VM_READ,
};

const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
const IO_REPARSE_TAG_SYMLINK: u32 = 0xA000_000C;
const DRIVE_FIXED: u32 = 3;
const MIB_IF_TYPE_LOOPBACK: u32 = 24;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;

const DEV_PORTS: &[u16] = &[
    3000, 3001, 4000, 4200, 5000, 5173, 5432, 6379, 7860, 8000, 8080, 8081, 8888, 9000, 9229,
    11434, 27017,
];

const DEV_PROCESS_NAMES: &[&str] = &[
    "node.exe",
    "python.exe",
    "cargo.exe",
    "rustc.exe",
    "dotnet.exe",
    "ollama.exe",
    "pwsh.exe",
    "code.exe",
    "dsh.exe",
    "codex.exe",
    "git.exe",
];

const PROTECTED_PROCESS_NAMES: &[&str] = &[
    "system",
    "idle",
    "smss.exe",
    "csrss.exe",
    "wininit.exe",
    "services.exe",
    "lsass.exe",
    "svchost.exe",
    "winlogon.exe",
    "explorer.exe",
];

const LOCAL_PROBES: &[(u16, &str)] = &[
    (11434, "Ollama"),
    (4000, "AIOS Gateway"),
    (3000, "Web 3000"),
    (5173, "Vite 5173"),
    (8080, "HTTP 8080"),
];

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MemoryInfo {
    pub total_mb: u64,
    pub used_mb: u64,
    pub avail_mb: u64,
    pub used_percent: f32,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default)]
pub struct NetworkRates {
    pub rx_kbps: f32,
    pub tx_kbps: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct GpuSummary {
    pub name: String,
    pub vram_used_mb: Option<u64>,
    pub vram_total_mb: Option<u64>,
    pub util_percent: Option<u32>,
    pub available: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalEndpoint {
    pub port: u16,
    pub label: String,
    pub reachable: bool,
    pub latency_ms: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListeningPort {
    pub port: u16,
    pub protocol: String,
    pub pid: u32,
    pub process_name: String,
    pub memory_mb: f32,
    pub is_dev_port: bool,
    pub is_protected: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DevProcessSummary {
    pub name: String,
    pub count: u32,
    pub total_memory_mb: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiskInfo {
    pub mount: String,
    pub label: String,
    pub total_gb: f32,
    pub free_gb: f32,
    pub used_percent: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JunctionInfo {
    pub path: String,
    pub target: String,
    pub healthy: bool,
    pub kind: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TelemetrySnapshot {
    pub captured_at_unix_ms: u64,
    pub cpu_percent: f32,
    pub memory: MemoryInfo,
    pub network: NetworkRates,
    pub gpu: GpuSummary,
    pub endpoints: Vec<LocalEndpoint>,
    pub listening_ports: Vec<ListeningPort>,
    pub dev_port_count: usize,
    pub dev_processes: Vec<DevProcessSummary>,
    pub disks: Vec<DiskInfo>,
    pub junctions: Vec<JunctionInfo>,
}

/// 基于 `GetSystemTimes` 的无子进程 CPU 差分采样器
pub struct CpuSampler {
    prev_idle: u64,
    prev_kernel: u64,
    prev_user: u64,
    initialized: bool,
}

impl Default for CpuSampler {
    fn default() -> Self {
        Self::new()
    }
}

impl CpuSampler {
    pub fn new() -> Self {
        let mut s = Self {
            prev_idle: 0,
            prev_kernel: 0,
            prev_user: 0,
            initialized: false,
        };
        let _ = s.sample();
        s
    }

    pub fn sample(&mut self) -> f32 {
        let Some((idle, kernel, user)) = read_system_times() else {
            return 0.0;
        };
        if !self.initialized {
            self.prev_idle = idle;
            self.prev_kernel = kernel;
            self.prev_user = user;
            self.initialized = true;
            return 0.0;
        }
        let d_idle = idle.saturating_sub(self.prev_idle);
        let d_kernel = kernel.saturating_sub(self.prev_kernel);
        let d_user = user.saturating_sub(self.prev_user);
        self.prev_idle = idle;
        self.prev_kernel = kernel;
        self.prev_user = user;

        let total = d_kernel.saturating_add(d_user);
        if total == 0 {
            return 0.0;
        }
        let busy = total.saturating_sub(d_idle);
        ((busy as f64 / total as f64) * 100.0).clamp(0.0, 100.0) as f32
    }
}

fn filetime_to_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

fn read_system_times() -> Option<(u64, u64, u64)> {
    unsafe {
        let mut idle: FILETIME = zeroed();
        let mut kernel: FILETIME = zeroed();
        let mut user: FILETIME = zeroed();
        if GetSystemTimes(&mut idle, &mut kernel, &mut user) == 0 {
            return None;
        }
        Some((
            filetime_to_u64(idle),
            filetime_to_u64(kernel),
            filetime_to_u64(user),
        ))
    }
}

pub fn sample_cpu_blocking(interval_ms: u64) -> f32 {
    let mut sampler = CpuSampler::new();
    std::thread::sleep(Duration::from_millis(interval_ms));
    sampler.sample()
}

/// 基于 `GetIfTable` 的非回环网卡速率差分采样器
pub struct NetworkSampler {
    prev_in: u64,
    prev_out: u64,
    prev_at: Option<Instant>,
}

impl Default for NetworkSampler {
    fn default() -> Self {
        Self::new()
    }
}

impl NetworkSampler {
    pub fn new() -> Self {
        let mut s = Self {
            prev_in: 0,
            prev_out: 0,
            prev_at: None,
        };
        let _ = s.sample();
        s
    }

    pub fn sample(&mut self) -> NetworkRates {
        let Some((in_bytes, out_bytes)) = read_if_totals() else {
            return NetworkRates::default();
        };
        let now = Instant::now();
        let Some(prev_at) = self.prev_at else {
            self.prev_in = in_bytes;
            self.prev_out = out_bytes;
            self.prev_at = Some(now);
            return NetworkRates::default();
        };
        let elapsed = now.duration_since(prev_at).as_secs_f64();
        // 处理 32 位计数器回绕或网卡重置
        let d_in = if in_bytes >= self.prev_in {
            in_bytes - self.prev_in
        } else {
            0
        };
        let d_out = if out_bytes >= self.prev_out {
            out_bytes - self.prev_out
        } else {
            0
        };
        self.prev_in = in_bytes;
        self.prev_out = out_bytes;
        self.prev_at = Some(now);
        if elapsed < 0.05 {
            return NetworkRates::default();
        }
        NetworkRates {
            rx_kbps: (d_in as f64 / 1024.0 / elapsed) as f32,
            tx_kbps: (d_out as f64 / 1024.0 / elapsed) as f32,
        }
    }
}

fn read_if_totals() -> Option<(u64, u64)> {
    unsafe {
        let mut size: u32 = 0;
        let ret = GetIfTable(null_mut(), &mut size, 0);
        if ret != ERROR_INSUFFICIENT_BUFFER && ret != 0 {
            return None;
        }
        if size == 0 {
            return None;
        }
        let mut buf = vec![0u64; ((size as usize) + 7) / 8];
        let ptr = buf.as_mut_ptr() as *mut MIB_IFTABLE;
        if GetIfTable(ptr, &mut size, 0) != 0 {
            return None;
        }
        let count = (*ptr).dwNumEntries as usize;
        let rows = std::slice::from_raw_parts((*ptr).table.as_ptr(), count);
        let mut total_in = 0u64;
        let mut total_out = 0u64;
        for row in rows {
            if row.dwType == MIB_IF_TYPE_LOOPBACK {
                continue;
            }
            // MIB_IFROW 计数器为 u32，按网卡累加到 u64
            total_in = total_in.saturating_add(row.dwInOctets as u64);
            total_out = total_out.saturating_add(row.dwOutOctets as u64);
        }
        Some((total_in, total_out))
    }
}

pub fn get_memory_info() -> MemoryInfo {
    unsafe {
        let mut status: MEMORYSTATUSEX = zeroed();
        status.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        if GlobalMemoryStatusEx(&mut status) == 0 {
            return MemoryInfo::default();
        }
        let total_mb = status.ullTotalPhys / (1024 * 1024);
        let avail_mb = status.ullAvailPhys / (1024 * 1024);
        let used_mb = total_mb.saturating_sub(avail_mb);
        let used_percent = if total_mb > 0 {
            (used_mb as f64 / total_mb as f64 * 100.0) as f32
        } else {
            status.dwMemoryLoad as f32
        };
        MemoryInfo {
            total_mb,
            used_mb,
            avail_mb,
            used_percent,
        }
    }
}

pub fn get_gpu_summary() -> GpuSummary {
    let mut name = String::new();
    unsafe {
        let mut idx = 0u32;
        while idx < 16 {
            let mut dev: DISPLAY_DEVICEW = zeroed();
            dev.cb = size_of::<DISPLAY_DEVICEW>() as u32;
            if EnumDisplayDevicesW(null(), idx, &mut dev, 0) == 0 {
                break;
            }
            let raw_name = utf16_z_to_string(&dev.DeviceString);
            if !raw_name.is_empty()
                && !raw_name.to_ascii_lowercase().contains("microsoft basic")
            {
                // 优先取主显示设备 (DISPLAY_DEVICE_PRIMARY_DEVICE = 0x4)
                if (dev.StateFlags & 0x4) != 0 || name.is_empty() {
                    name = raw_name;
                    if (dev.StateFlags & 0x4) != 0 {
                        break;
                    }
                }
            }
            idx += 1;
        }
    }

    if name.is_empty() {
        return GpuSummary {
            name: "未检测到独立/主显卡".to_string(),
            available: false,
            ..Default::default()
        };
    }

    GpuSummary {
        name,
        vram_used_mb: None,
        vram_total_mb: None,
        util_percent: None,
        available: true,
    }
}

pub fn probe_local_endpoints() -> Vec<LocalEndpoint> {
    let timeout = Duration::from_millis(80);
    LOCAL_PROBES
        .iter()
        .map(|&(port, label)| {
            let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
            let start = Instant::now();
            match TcpStream::connect_timeout(&addr, timeout) {
                Ok(_) => LocalEndpoint {
                    port,
                    label: label.to_string(),
                    reachable: true,
                    latency_ms: Some(start.elapsed().as_millis().min(9999) as u32),
                },
                Err(_) => LocalEndpoint {
                    port,
                    label: label.to_string(),
                    reachable: false,
                    latency_ms: None,
                },
            }
        })
        .collect()
}

pub fn is_dev_port(port: u16) -> bool {
    DEV_PORTS.contains(&port)
}

pub fn is_protected_process(pid: u32, name: &str) -> bool {
    if pid <= 4 || pid == std::process::id() {
        return true;
    }
    let lower = name.trim().to_ascii_lowercase();
    PROTECTED_PROCESS_NAMES.contains(&lower.as_str())
}

pub fn get_process_memory_mb(pid: u32) -> f32 {
    if pid <= 4 {
        return 0.0;
    }
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ, 0, pid);
        if handle.is_null() {
            return 0.0;
        }
        let mut counters: PROCESS_MEMORY_COUNTERS = zeroed();
        counters.cb = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        let ok = K32GetProcessMemoryInfo(handle, &mut counters, counters.cb);
        CloseHandle(handle);
        if ok == 0 {
            return 0.0;
        }
        counters.WorkingSetSize as f32 / (1024.0 * 1024.0)
    }
}

pub fn snapshot_processes() -> HashMap<u32, (String, f32)> {
    let mut map = HashMap::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return map;
        }
        let mut entry: PROCESSENTRY32W = zeroed();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snap, &mut entry) != 0 {
            loop {
                let name = utf16_z_to_string(&entry.szExeFile);
                let mem_mb = get_process_memory_mb(entry.th32ProcessID);
                map.insert(entry.th32ProcessID, (name, mem_mb));
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
    }
    map
}

pub fn scan_listening_ports(proc_map: Option<&HashMap<u32, (String, f32)>>) -> Vec<ListeningPort> {
    let owned_map;
    let map = match proc_map {
        Some(m) => m,
        None => {
            owned_map = snapshot_processes();
            &owned_map
        }
    };

    let mut seen: HashMap<(u16, u32, bool), ListeningPort> = HashMap::new();

    // IPv4
    if let Some(entries) = query_tcp4_listeners() {
        for row in entries {
            let port = u16::from_be((row.dwLocalPort & 0xFFFF) as u16);
            let pid = row.dwOwningPid;
            let (name, mem) = map
                .get(&pid)
                .cloned()
                .unwrap_or_else(|| ("未知进程".to_string(), 0.0));
            let key = (port, pid, false);
            seen.entry(key).or_insert_with(|| ListeningPort {
                port,
                protocol: "TCP".to_string(),
                pid,
                is_protected: is_protected_process(pid, &name),
                process_name: name,
                memory_mb: (mem * 10.0).round() / 10.0,
                is_dev_port: is_dev_port(port),
            });
        }
    }

    // IPv6
    if let Some(entries) = query_tcp6_listeners() {
        for row in entries {
            let port = u16::from_be((row.dwLocalPort & 0xFFFF) as u16);
            let pid = row.dwOwningPid;
            // 若同端口同 PID 已在 IPv4 记录则合并为 TCP/6 标记，避免重复行
            if let Some(existing) = seen.get_mut(&(port, pid, false)) {
                existing.protocol = "TCP4/6".to_string();
                continue;
            }
            let (name, mem) = map
                .get(&pid)
                .cloned()
                .unwrap_or_else(|| ("未知进程".to_string(), 0.0));
            let key = (port, pid, true);
            seen.entry(key).or_insert_with(|| ListeningPort {
                port,
                protocol: "TCP6".to_string(),
                pid,
                is_protected: is_protected_process(pid, &name),
                process_name: name,
                memory_mb: (mem * 10.0).round() / 10.0,
                is_dev_port: is_dev_port(port),
            });
        }
    }

    let mut list: Vec<ListeningPort> = seen.into_values().collect();
    list.sort_by(|a, b| {
        b.is_dev_port
            .cmp(&a.is_dev_port)
            .then_with(|| a.port.cmp(&b.port))
            .then_with(|| a.pid.cmp(&b.pid))
    });
    list
}

fn query_tcp4_listeners() -> Option<Vec<MIB_TCPROW_OWNER_PID>> {
    unsafe {
        let mut size = 0u32;
        let ret = GetExtendedTcpTable(
            null_mut(),
            &mut size,
            1,
            AF_INET as u32,
            TCP_TABLE_OWNER_PID_LISTENER,
            0,
        );
        if ret != ERROR_INSUFFICIENT_BUFFER && ret != 0 {
            return None;
        }
        if size == 0 {
            return None;
        }
        let mut buf = vec![0u64; ((size as usize) + 7) / 8];
        if GetExtendedTcpTable(
            buf.as_mut_ptr() as *mut _,
            &mut size,
            1,
            AF_INET as u32,
            TCP_TABLE_OWNER_PID_LISTENER,
            0,
        ) != 0
        {
            return None;
        }
        let table = &*(buf.as_ptr() as *const MIB_TCPTABLE_OWNER_PID);
        let rows = std::slice::from_raw_parts(table.table.as_ptr(), table.dwNumEntries as usize);
        Some(rows.to_vec())
    }
}

fn query_tcp6_listeners() -> Option<Vec<MIB_TCP6ROW_OWNER_PID>> {
    unsafe {
        let mut size = 0u32;
        let ret = GetExtendedTcpTable(
            null_mut(),
            &mut size,
            1,
            AF_INET6 as u32,
            TCP_TABLE_OWNER_PID_LISTENER,
            0,
        );
        if ret != ERROR_INSUFFICIENT_BUFFER && ret != 0 {
            return None;
        }
        if size == 0 {
            return None;
        }
        let mut buf = vec![0u64; ((size as usize) + 7) / 8];
        if GetExtendedTcpTable(
            buf.as_mut_ptr() as *mut _,
            &mut size,
            1,
            AF_INET6 as u32,
            TCP_TABLE_OWNER_PID_LISTENER,
            0,
        ) != 0
        {
            return None;
        }
        let table = &*(buf.as_ptr() as *const MIB_TCP6TABLE_OWNER_PID);
        let rows = std::slice::from_raw_parts(table.table.as_ptr(), table.dwNumEntries as usize);
        Some(rows.to_vec())
    }
}

pub fn kill_port_process(pid: u32) -> Result<(), String> {
    let procs = snapshot_processes();
    let name = procs
        .get(&pid)
        .map(|(n, _)| n.as_str())
        .unwrap_or("unknown");
    if is_protected_process(pid, name) {
        return Err(format!("安全策略拦截：拒绝终止受保护进程 {} (PID {})", name, pid));
    }
    unsafe {
        let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if handle.is_null() {
            return Err(format!("无法打开进程 {} (PID {})，可能需要更高权限", name, pid));
        }
        let ok = TerminateProcess(handle, 1);
        CloseHandle(handle);
        if ok == 0 {
            return Err(format!("终止进程 {} (PID {}) 失败", name, pid));
        }
    }
    Ok(())
}

pub fn scan_dev_processes(proc_map: Option<&HashMap<u32, (String, f32)>>) -> Vec<DevProcessSummary> {
    let owned_map;
    let map = match proc_map {
        Some(m) => m,
        None => {
            owned_map = snapshot_processes();
            &owned_map
        }
    };

    let mut agg: HashMap<String, (u32, f32)> = HashMap::new();
    for (name, mem) in map.values() {
        let lower = name.to_ascii_lowercase();
        if DEV_PROCESS_NAMES.contains(&lower.as_str()) {
            let e = agg.entry(lower).or_insert((0, 0.0));
            e.0 += 1;
            e.1 += *mem;
        }
    }

    let mut result: Vec<DevProcessSummary> = agg
        .into_iter()
        .map(|(name, (count, total_mem))| DevProcessSummary {
            name,
            count,
            total_memory_mb: (total_mem * 10.0).round() / 10.0,
        })
        .collect();
    result.sort_by(|a, b| {
        b.total_memory_mb
            .partial_cmp(&a.total_memory_mb)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    result
}

pub fn scan_disks() -> Vec<DiskInfo> {
    let mut disks = Vec::new();
    unsafe {
        let mut buf = [0u16; 512];
        let len = GetLogicalDriveStringsW(buf.len() as u32, buf.as_mut_ptr()) as usize;
        if len == 0 || len >= buf.len() {
            return disks;
        }
        let mut start = 0usize;
        while start < len {
            let end = buf[start..len]
                .iter()
                .position(|&c| c == 0)
                .map(|p| start + p)
                .unwrap_or(len);
            if end == start {
                break;
            }
            let root_slice = &buf[start..=end];
            start = end + 1;
            if GetDriveTypeW(root_slice.as_ptr()) != DRIVE_FIXED {
                continue;
            }
            let mount = String::from_utf16_lossy(&root_slice[..root_slice.len() - 1]);
            let mut free_avail = 0u64;
            let mut total_bytes = 0u64;
            let mut total_free = 0u64;
            if GetDiskFreeSpaceExW(
                root_slice.as_ptr(),
                &mut free_avail,
                &mut total_bytes,
                &mut total_free,
            ) == 0
                || total_bytes == 0
            {
                continue;
            }
            let mut vol_name = [0u16; 128];
            let mut serial = 0u32;
            let mut max_comp = 0u32;
            let mut fs_flags = 0u32;
            let mut fs_name = [0u16; 32];
            let label = if GetVolumeInformationW(
                root_slice.as_ptr(),
                vol_name.as_mut_ptr(),
                vol_name.len() as u32,
                &mut serial,
                &mut max_comp,
                &mut fs_flags,
                fs_name.as_mut_ptr(),
                fs_name.len() as u32,
            ) != 0
            {
                utf16_z_to_string(&vol_name)
            } else {
                String::new()
            };
            let gb = 1024.0 * 1024.0 * 1024.0;
            let total_gb = (total_bytes as f64 / gb) as f32;
            let free_gb = (total_free as f64 / gb) as f32;
            let used_pct = (((total_bytes.saturating_sub(total_free)) as f64 / total_bytes as f64)
                * 100.0) as f32;
            disks.push(DiskInfo {
                mount,
                label,
                total_gb: (total_gb * 10.0).round() / 10.0,
                free_gb: (free_gb * 10.0).round() / 10.0,
                used_percent: (used_pct * 10.0).round() / 10.0,
            });
        }
    }
    disks
}

/// 剥离 Windows ReparsePoint 目标路径中的 `\??\` 或 `\\?\` 前缀
pub fn clean_reparse_target(raw: &str) -> String {
    let trimmed = raw.trim_end_matches('\0');
    if let Some(rest) = trimmed.strip_prefix(r"\??\") {
        rest.to_string()
    } else if let Some(rest) = trimmed.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        trimmed.to_string()
    }
}

/// 解析 Windows `REPARSE_DATA_BUFFER` 原始字节，支持 NTFS Junction 与目录符号链接
pub fn parse_reparse_buffer(buf: &[u8]) -> Option<(String, String)> {
    if buf.len() < 16 {
        return None;
    }
    let tag = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
    let (kind, path_offset, sub_off_idx, sub_len_idx, print_off_idx, print_len_idx) = match tag {
        IO_REPARSE_TAG_MOUNT_POINT => ("Junction", 16usize, 8usize, 10usize, 12usize, 14usize),
        IO_REPARSE_TAG_SYMLINK => ("Symlink", 20usize, 8usize, 10usize, 12usize, 14usize),
        _ => return None,
    };
    if buf.len() < path_offset {
        return None;
    }
    let sub_off = u16::from_le_bytes([buf[sub_off_idx], buf[sub_off_idx + 1]]) as usize;
    let sub_len = u16::from_le_bytes([buf[sub_len_idx], buf[sub_len_idx + 1]]) as usize;
    let print_off = u16::from_le_bytes([buf[print_off_idx], buf[print_off_idx + 1]]) as usize;
    let print_len = u16::from_le_bytes([buf[print_len_idx], buf[print_len_idx + 1]]) as usize;

    let read_utf16 = |off: usize, len: usize| -> Option<String> {
        if len == 0 || len % 2 != 0 {
            return None;
        }
        let start = path_offset.checked_add(off)?;
        let end = start.checked_add(len)?;
        if end > buf.len() {
            return None;
        }
        let units: Vec<u16> = buf[start..end]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        Some(String::from_utf16_lossy(&units))
    };

    let raw = read_utf16(sub_off, sub_len).or_else(|| read_utf16(print_off, print_len))?;
    let cleaned = clean_reparse_target(&raw);
    if cleaned.is_empty() {
        None
    } else {
        Some((kind.to_string(), cleaned))
    }
}

pub fn read_junction_target(path: &Path) -> Option<(String, String)> {
    let wide: Vec<u16> = path
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let handle: HANDLE = CreateFileW(
            wide.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            null_mut(),
        );
        if handle == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut buf = [0u8; 4096];
        let mut returned = 0u32;
        let ok = DeviceIoControl(
            handle,
            FSCTL_GET_REPARSE_POINT,
            null(),
            0,
            buf.as_mut_ptr() as *mut _,
            buf.len() as u32,
            &mut returned,
            null_mut(),
        );
        CloseHandle(handle);
        if ok == 0 || returned == 0 {
            return None;
        }
        parse_reparse_buffer(&buf[..returned as usize])
    }
}

pub fn scan_junctions(custom_roots: &[String]) -> Vec<JunctionInfo> {
    let mut roots: Vec<String> = Vec::new();
    if let Ok(profile) = env::var("USERPROFILE") {
        if !profile.is_empty() {
            roots.push(profile);
        }
    }
    if Path::new(r"D:\AgentWorkspace").exists() {
        roots.push(r"D:\AgentWorkspace".to_string());
    }
    for r in custom_roots {
        if !r.trim().is_empty() && !roots.iter().any(|x| x.eq_ignore_ascii_case(r)) {
            roots.push(r.clone());
        }
    }

    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();

    for root in roots {
        let pattern: Vec<u16> = format!(r"{}\*", root.trim_end_matches('\\'))
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            let mut data: WIN32_FIND_DATAW = zeroed();
            let find = FindFirstFileW(pattern.as_ptr(), &mut data);
            if find == INVALID_HANDLE_VALUE {
                continue;
            }
            loop {
                let name = utf16_z_to_string(&data.cFileName);
                if name != "." && name != ".." {
                    let attrs = data.dwFileAttributes;
                    if (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0
                        && (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0
                    {
                        let full = format!(r"{}\{}", root.trim_end_matches('\\'), name);
                        let key = full.to_ascii_lowercase();
                        if seen.insert(key) {
                            if let Some((kind, target)) = read_junction_target(Path::new(&full)) {
                                let healthy = Path::new(&target).exists();
                                out.push(JunctionInfo {
                                    path: full,
                                    target,
                                    healthy,
                                    kind,
                                });
                            }
                        }
                    }
                }
                if FindNextFileW(find, &mut data) == 0 {
                    break;
                }
            }
            FindClose(find);
        }
    }
    out.sort_by(|a, b| a.healthy.cmp(&b.healthy).then_with(|| a.path.cmp(&b.path)));
    out
}

pub fn collect_snapshot(custom_junction_roots: &[String]) -> TelemetrySnapshot {
    let mut net_sampler = NetworkSampler::new();
    let cpu_percent = sample_cpu_blocking(120);
    let network = net_sampler.sample();
    let memory = get_memory_info();
    let gpu = get_gpu_summary();
    let endpoints = probe_local_endpoints();
    let proc_map = snapshot_processes();
    let listening_ports = scan_listening_ports(Some(&proc_map));
    let dev_port_count = listening_ports.iter().filter(|p| p.is_dev_port).count();
    let dev_processes = scan_dev_processes(Some(&proc_map));
    let disks = scan_disks();
    let junctions = scan_junctions(custom_junction_roots);

    let captured_at_unix_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);

    TelemetrySnapshot {
        captured_at_unix_ms,
        cpu_percent: (cpu_percent * 10.0).round() / 10.0,
        memory,
        network: NetworkRates {
            rx_kbps: (network.rx_kbps * 10.0).round() / 10.0,
            tx_kbps: (network.tx_kbps * 10.0).round() / 10.0,
        },
        gpu,
        endpoints,
        listening_ports,
        dev_port_count,
        dev_processes,
        disks,
        junctions,
    }
}

pub fn format_rate(kbps: f32) -> String {
    if kbps >= 1024.0 {
        format!("{:.1} MB/s", kbps / 1024.0)
    } else if kbps >= 10.0 {
        format!("{:.0} KB/s", kbps)
    } else {
        format!("{:.1} KB/s", kbps)
    }
}

pub fn utf16_z_to_string(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    OsString::from_wide(&buf[..len])
        .to_string_lossy()
        .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protected_process_whitelist_blocks_critical_processes() {
        assert!(is_protected_process(0, "System"));
        assert!(is_protected_process(4, "System"));
        assert!(is_protected_process(std::process::id(), "dev-capsule.exe"));
        assert!(is_protected_process(512, "csrss.exe"));
        assert!(is_protected_process(600, "LSASS.EXE"));
        assert!(is_protected_process(1200, "explorer.exe"));
        assert!(is_protected_process(900, "svchost.exe"));
        assert!(!is_protected_process(99999, "node.exe"));
        assert!(!is_protected_process(88888, "python.exe"));
    }

    #[test]
    fn dev_port_classification() {
        assert!(is_dev_port(3000));
        assert!(is_dev_port(5173));
        assert!(is_dev_port(11434));
        assert!(is_dev_port(4000));
        assert!(is_dev_port(8080));
        assert!(!is_dev_port(135));
        assert!(!is_dev_port(445));
    }

    #[test]
    fn parse_mount_point_reparse_buffer_strips_prefix() {
        let target = r"\??\D:\SampleTarget";
        let utf16: Vec<u8> = target
            .encode_utf16()
            .flat_map(|u| u.to_le_bytes())
            .collect();
        let sub_len = utf16.len() as u16;
        let data_len = 8 + sub_len + 2;
        let mut buf = Vec::new();
        buf.extend_from_slice(&IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes());
        buf.extend_from_slice(&data_len.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes()); // reserved
        buf.extend_from_slice(&0u16.to_le_bytes()); // SubstituteNameOffset
        buf.extend_from_slice(&sub_len.to_le_bytes()); // SubstituteNameLength
        buf.extend_from_slice(&(sub_len + 2).to_le_bytes()); // PrintNameOffset
        buf.extend_from_slice(&0u16.to_le_bytes()); // PrintNameLength
        buf.extend_from_slice(&utf16);
        buf.extend_from_slice(&[0u8, 0u8]);

        let parsed = parse_reparse_buffer(&buf).expect("应成功解析 Junction");
        assert_eq!(parsed.0, "Junction");
        assert_eq!(parsed.1, r"D:\SampleTarget");
    }

    #[test]
    fn parse_symlink_reparse_buffer() {
        let target = r"\\?\D:\LinkedFolder";
        let utf16: Vec<u8> = target
            .encode_utf16()
            .flat_map(|u| u.to_le_bytes())
            .collect();
        let sub_len = utf16.len() as u16;
        let data_len = 12 + sub_len + 2;
        let mut buf = Vec::new();
        buf.extend_from_slice(&IO_REPARSE_TAG_SYMLINK.to_le_bytes());
        buf.extend_from_slice(&data_len.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes()); // reserved
        buf.extend_from_slice(&0u16.to_le_bytes()); // SubstituteNameOffset
        buf.extend_from_slice(&sub_len.to_le_bytes()); // SubstituteNameLength
        buf.extend_from_slice(&(sub_len + 2).to_le_bytes()); // PrintNameOffset
        buf.extend_from_slice(&0u16.to_le_bytes()); // PrintNameLength
        buf.extend_from_slice(&0u32.to_le_bytes()); // Flags
        buf.extend_from_slice(&utf16);
        buf.extend_from_slice(&[0u8, 0u8]);

        let parsed = parse_reparse_buffer(&buf).expect("应成功解析 Symlink");
        assert_eq!(parsed.0, "Symlink");
        assert_eq!(parsed.1, r"D:\LinkedFolder");
    }

    #[test]
    fn snapshot_serializes_required_fields() {
        let snap = collect_snapshot(&[]);
        assert!(snap.memory.total_mb > 0);
        assert!(!snap.endpoints.is_empty());
        let json = serde_json::to_value(&snap).expect("JSON 序列化失败");
        assert!(json.get("cpu_percent").is_some());
        assert!(json.get("memory").is_some());
        assert!(json.get("network").is_some());
        assert!(json.get("gpu").is_some());
        assert!(json.get("listening_ports").is_some());
        assert!(json.get("dev_processes").is_some());
        assert!(json.get("disks").is_some());
        assert!(json.get("junctions").is_some());
    }

    #[test]
    fn format_rate_units() {
        assert_eq!(format_rate(2.4), "2.4 KB/s");
        assert_eq!(format_rate(128.6), "129 KB/s");
        assert_eq!(format_rate(2048.0), "2.0 MB/s");
    }
}
