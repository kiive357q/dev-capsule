use serde_json::json;
use std::ffi::OsString;
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::OsStringExt;
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, GetFileType, WriteFile, FILE_GENERIC_WRITE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FILE_TYPE_CHAR, FILE_TYPE_DISK, FILE_TYPE_PIPE, OPEN_EXISTING,
};
use windows_sys::Win32::System::Console::{
    AttachConsole, GetStdHandle, ATTACH_PARENT_PROCESS, STD_OUTPUT_HANDLE,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, FILE_MAP_ALL_ACCESS,
    FILE_MAP_READ, PAGE_READWRITE,
};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegEnumValueW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, CreateMutexW, CreateProcessW, OpenEventW, SetEvent, CREATE_NO_WINDOW,
    DETACHED_PROCESS, EVENT_MODIFY_STATE, PROCESS_INFORMATION, STARTUPINFOW,
};

use crate::config::Config;
use crate::telemetry::{collect_snapshot, get_process_memory_mb, utf16_z_to_string};

pub const MUTEX_NAME: &str = r"Local\DevCapsule_SingleInstance_v1";
pub const STOP_EVENT_NAME: &str = r"Local\DevCapsule_Stop_Event_v1";
pub const SUMMON_EVENT_NAME: &str = r"Local\DevCapsule_Summon_Event_v1";
pub const STATE_MAP_NAME: &str = r"Local\DevCapsule_State_v1";
pub const ARCHITECTURE: &str = "pure-rust-win32-layered-zero-injection";
const STATE_MAGIC: u32 = 0x4445_5643; // "DEVC"
const STATE_VERSION: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy)]
struct SharedState {
    magic: u32,
    version: u32,
    pid: u32,
    reserved: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliCommand {
    Run,
    Toggle,
    Stop,
    Status,
    Snapshot { json: bool },
    Help,
    Version,
    Unknown(String),
}

pub fn parse_cli_args(args: &[String]) -> CliCommand {
    if args.is_empty() {
        return CliCommand::Run;
    }
    let first = args[0].to_ascii_lowercase();
    match first.as_str() {
        "run" | "--run" => CliCommand::Run,
        "--toggle" | "toggle" => CliCommand::Toggle,
        "--stop" | "stop" => CliCommand::Stop,
        "--status" | "status" => CliCommand::Status,
        "--snapshot" | "snapshot" => {
            let json = args.iter().skip(1).any(|a| a.eq_ignore_ascii_case("--json"))
                || args.len() == 1;
            CliCommand::Snapshot { json }
        }
        "--help" | "-h" | "help" => CliCommand::Help,
        "--version" | "-v" | "version" => CliCommand::Version,
        _ => CliCommand::Unknown(args[0].clone()),
    }
}

/// 持有单实例互斥体、控制事件与共享内存 PID 映射的守卫，Drop 时自动释放零残留。
pub struct InstanceGuard {
    mutex: HANDLE,
    pub stop_event: HANDLE,
    pub summon_event: HANDLE,
    state_map: HANDLE,
}

pub enum AcquireResult {
    Primary(InstanceGuard),
    AlreadyRunning,
    Failed(#[allow(dead_code)] u32),
}

impl InstanceGuard {
    pub fn acquire() -> AcquireResult {
        unsafe {
            let m_name = to_wide_z(MUTEX_NAME);
            let mutex = CreateMutexW(null(), 1, m_name.as_ptr());
            if mutex.is_null() {
                return AcquireResult::Failed(GetLastError());
            }
            if GetLastError() == ERROR_ALREADY_EXISTS {
                CloseHandle(mutex);
                return AcquireResult::AlreadyRunning;
            }

            let stop_name = to_wide_z(STOP_EVENT_NAME);
            let stop_event = CreateEventW(null(), 0, 0, stop_name.as_ptr());
            let summon_name = to_wide_z(SUMMON_EVENT_NAME);
            let summon_event = CreateEventW(null(), 0, 0, summon_name.as_ptr());
            if stop_event.is_null() || summon_event.is_null() {
                let err = GetLastError();
                if !stop_event.is_null() {
                    CloseHandle(stop_event);
                }
                if !summon_event.is_null() {
                    CloseHandle(summon_event);
                }
                CloseHandle(mutex);
                return AcquireResult::Failed(err);
            }

            // 使用命名文件映射记录 PID，进程退出即由内核自动销毁，零磁盘残留
            let map_name = to_wide_z(STATE_MAP_NAME);
            let state_map = CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                null(),
                PAGE_READWRITE,
                0,
                size_of::<SharedState>() as u32,
                map_name.as_ptr(),
            );
            if !state_map.is_null() {
                let view = MapViewOfFile(state_map, FILE_MAP_ALL_ACCESS, 0, 0, size_of::<SharedState>());
                if !view.Value.is_null() {
                    let st = view.Value as *mut SharedState;
                    *st = SharedState {
                        magic: STATE_MAGIC,
                        version: STATE_VERSION,
                        pid: std::process::id(),
                        reserved: 0,
                    };
                    UnmapViewOfFile(view);
                }
            }

            AcquireResult::Primary(Self {
                mutex,
                stop_event,
                summon_event,
                state_map,
            })
        }
    }
}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        unsafe {
            if !self.state_map.is_null() {
                CloseHandle(self.state_map);
            }
            if !self.summon_event.is_null() {
                CloseHandle(self.summon_event);
            }
            if !self.stop_event.is_null() {
                CloseHandle(self.stop_event);
            }
            if !self.mutex.is_null() {
                CloseHandle(self.mutex);
            }
        }
    }
}

pub fn read_running_pid() -> Option<u32> {
    unsafe {
        let map_name = to_wide_z(STATE_MAP_NAME);
        let h = OpenFileMappingW(FILE_MAP_READ, 0, map_name.as_ptr());
        if h.is_null() {
            return None;
        }
        let view = MapViewOfFile(h, FILE_MAP_READ, 0, 0, size_of::<SharedState>());
        let mut pid = None;
        if !view.Value.is_null() {
            let st = *(view.Value as *const SharedState);
            if st.magic == STATE_MAGIC && st.version == STATE_VERSION && st.pid > 0 {
                pid = Some(st.pid);
            }
            UnmapViewOfFile(view);
        }
        CloseHandle(h);
        pid
    }
}

pub fn is_instance_running() -> bool {
    unsafe {
        let m_name = to_wide_z(MUTEX_NAME);
        let m = CreateMutexW(null(), 0, m_name.as_ptr());
        if m.is_null() {
            return false;
        }
        let exists = GetLastError() == ERROR_ALREADY_EXISTS;
        CloseHandle(m);
        exists
    }
}

pub fn signal_event(name: &str) -> bool {
    unsafe {
        let wide = to_wide_z(name);
        let h = OpenEventW(EVENT_MODIFY_STATE, 0, wide.as_ptr());
        if h.is_null() {
            return false;
        }
        let ok = SetEvent(h) != 0;
        CloseHandle(h);
        ok
    }
}

pub fn count_other_instances(self_pid: u32) -> usize {
    let mut count = 0usize;
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return 0;
        }
        let mut entry: PROCESSENTRY32W = zeroed();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snap, &mut entry) != 0 {
            loop {
                if entry.th32ProcessID != self_pid {
                    let name = utf16_z_to_string(&entry.szExeFile).to_ascii_lowercase();
                    if name == "dev-capsule.exe" {
                        count += 1;
                    }
                }
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
    }
    count
}

pub fn signal_stop_and_wait(timeout_ms: u64) -> (bool, usize) {
    let self_pid = std::process::id();
    let had_instance = is_instance_running() || count_other_instances(self_pid) > 0;
    if !had_instance {
        return (false, 0);
    }
    let _ = signal_event(STOP_EVENT_NAME);
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    while Instant::now() < deadline {
        if !is_instance_running() && count_other_instances(self_pid) == 0 {
            return (true, 0);
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let residue = count_other_instances(self_pid);
    (true, residue)
}

fn spawn_self_detached() -> Result<u32, u32> {
    unsafe {
        let mut path_buf = vec![0u16; 1024];
        let len = GetModuleFileNameW(null_mut(), path_buf.as_mut_ptr(), path_buf.len() as u32);
        if len == 0 {
            return Err(GetLastError());
        }
        let exe_path = OsString::from_wide(&path_buf[..len as usize])
            .to_string_lossy()
            .into_owned();
        let mut cmd_line = to_wide_z(&format!("\"{}\"", exe_path));
        let mut si: STARTUPINFOW = zeroed();
        si.cb = size_of::<STARTUPINFOW>() as u32;
        let mut pi: PROCESS_INFORMATION = zeroed();
        let ok = CreateProcessW(
            null(),
            cmd_line.as_mut_ptr(),
            null(),
            null(),
            0,
            DETACHED_PROCESS | CREATE_NO_WINDOW,
            null(),
            null(),
            &si,
            &mut pi,
        );
        if ok == 0 {
            return Err(GetLastError());
        }
        let pid = pi.dwProcessId;
        CloseHandle(pi.hThread);
        CloseHandle(pi.hProcess);
        Ok(pid)
    }
}

pub fn check_autostart_registry_entries() -> usize {
    let mut hits = 0usize;
    let subkey = r"Software\Microsoft\Windows\CurrentVersion\Run";
    hits += count_run_key_matches(HKEY_CURRENT_USER, subkey);
    hits += count_run_key_matches(HKEY_LOCAL_MACHINE, subkey);
    hits
}

fn count_run_key_matches(root: HKEY, subkey: &str) -> usize {
    let mut count = 0usize;
    unsafe {
        let sk = to_wide_z(subkey);
        let mut hkey: HKEY = null_mut();
        if RegOpenKeyExW(root, sk.as_ptr(), 0, KEY_READ, &mut hkey) != 0 || hkey.is_null() {
            return 0;
        }
        let mut idx = 0u32;
        loop {
            let mut name_buf = [0u16; 256];
            let mut name_len = name_buf.len() as u32;
            let mut val_type = 0u32;
            let mut data_buf = [0u8; 2048];
            let mut data_len = data_buf.len() as u32;
            let ret = RegEnumValueW(
                hkey,
                idx,
                name_buf.as_mut_ptr(),
                &mut name_len,
                null_mut(),
                &mut val_type,
                data_buf.as_mut_ptr(),
                &mut data_len,
            );
            if ret != 0 {
                break;
            }
            idx += 1;
            let name = String::from_utf16_lossy(&name_buf[..name_len as usize]).to_ascii_lowercase();
            let val = if (val_type == 1 || val_type == 2) && data_len >= 2 {
                let u16s: Vec<u16> = data_buf[..data_len as usize]
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .collect();
                utf16_z_to_string(&u16s).to_ascii_lowercase()
            } else {
                String::new()
            };
            if name.contains("devcapsule")
                || name.contains("dev-capsule")
                || val.contains("devcapsule")
                || val.contains("dev-capsule")
            {
                count += 1;
            }
        }
        RegCloseKey(hkey);
    }
    count
}

/// 写出 UTF-8 到 stdout：优先复用已重定向管道/控制台句柄，否则尝试附加父控制台。
pub fn write_cli_stdout(text: &str) {
    unsafe {
        let mut handle = GetStdHandle(STD_OUTPUT_HANDLE);
        let mut owns_handle = false;
        let is_valid = |h: HANDLE| -> bool {
            if h.is_null() || h == INVALID_HANDLE_VALUE {
                return false;
            }
            let ft = GetFileType(h);
            ft == FILE_TYPE_PIPE || ft == FILE_TYPE_DISK || ft == FILE_TYPE_CHAR
        };
        if !is_valid(handle) {
            if AttachConsole(ATTACH_PARENT_PROCESS) != 0 {
                let conout = to_wide_z("CONOUT$");
                let h = CreateFileW(
                    conout.as_ptr(),
                    FILE_GENERIC_WRITE,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    null(),
                    OPEN_EXISTING,
                    0,
                    null_mut(),
                );
                if h != INVALID_HANDLE_VALUE {
                    handle = h;
                    owns_handle = true;
                }
            }
        }
        if !handle.is_null() && handle != INVALID_HANDLE_VALUE {
            let bytes = text.as_bytes();
            let mut written = 0u32;
            WriteFile(handle, bytes.as_ptr(), bytes.len() as u32, &mut written, null_mut());
            if owns_handle {
                CloseHandle(handle);
            }
        }
    }
}

pub fn execute_cli(cmd: CliCommand) -> i32 {
    match cmd {
        CliCommand::Toggle => {
            if is_instance_running() {
                let (_, residue) = signal_stop_and_wait(2500);
                let out = json!({
                    "action": "stopped",
                    "running": residue > 0,
                    "residue_processes": residue
                });
                write_cli_stdout(&format!("{}\n", out));
                if residue == 0 { 0 } else { 1 }
            } else {
                match spawn_self_detached() {
                    Ok(spawned_pid) => {
                        let deadline = Instant::now() + Duration::from_millis(1500);
                        let mut ready = false;
                        while Instant::now() < deadline {
                            if is_instance_running() {
                                ready = true;
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(25));
                        }
                        let pid = read_running_pid().unwrap_or(spawned_pid);
                        let out = json!({
                            "action": "started",
                            "running": ready,
                            "pid": pid
                        });
                        write_cli_stdout(&format!("{}\n", out));
                        if ready { 0 } else { 1 }
                    }
                    Err(code) => {
                        let out = json!({
                            "action": "error",
                            "running": false,
                            "error_code": code
                        });
                        write_cli_stdout(&format!("{}\n", out));
                        1
                    }
                }
            }
        }
        CliCommand::Stop => {
            let (was_running, residue) = signal_stop_and_wait(2500);
            let out = json!({
                "action": "stop",
                "was_running": was_running,
                "running": residue > 0,
                "residue_processes": residue
            });
            write_cli_stdout(&format!("{}\n", out));
            if residue == 0 { 0 } else { 1 }
        }
        CliCommand::Status => {
            let running = is_instance_running();
            let pid = if running { read_running_pid() } else { None };
            let ws_mb = pid
                .map(|p| ((get_process_memory_mb(p) as f64) * 10.0).round() / 10.0)
                .unwrap_or(0.0);
            let autostart = check_autostart_registry_entries();
            let out = json!({
                "running": running,
                "pid": pid,
                "working_set_mb": ws_mb,
                "autostart_registry_entries": autostart,
                "architecture": ARCHITECTURE
            });
            write_cli_stdout(&format!("{}\n", serde_json::to_string_pretty(&out).unwrap_or_default()));
            0
        }
        CliCommand::Snapshot { json: _ } => {
            let cfg = Config::load();
            let snap = collect_snapshot(&cfg.custom_junction_roots);
            match serde_json::to_string_pretty(&snap) {
                Ok(s) => {
                    write_cli_stdout(&format!("{}\n", s));
                    0
                }
                Err(e) => {
                    write_cli_stdout(&format!("{{\"error\":\"{}\"}}\n", e));
                    1
                }
            }
        }
        CliCommand::Help => {
            let help = concat!(
                "DevCapsule v0.1.0 — 开发者专属 Windows 极速悬浮胶囊与环境仪表盘\n",
                "架构：纯 Rust + Win32 Layered Window（零注入 · 零服务 · 零驱动 · 零自启）\n\n",
                "用法：\n",
                "  dev-capsule.exe                启动悬浮胶囊（若已运行则唤起显示）\n",
                "  dev-capsule.exe --toggle       运行中则零残留退出，未运行则无窗拉起\n",
                "  dev-capsule.exe --stop         发送绝对切断信号并验证零进程残留\n",
                "  dev-capsule.exe --status       查看实例运行状态、内存与自启注册表审计\n",
                "  dev-capsule.exe --snapshot --json  无界面单次采集完整环境遥测 JSON\n",
                "  dev-capsule.exe --version      显示版本号\n",
                "  dev-capsule.exe --help         显示本帮助信息\n\n",
                "默认全局热键：Alt+Shift+D（展开/收起或唤起胶囊）\n"
            );
            write_cli_stdout(help);
            0
        }
        CliCommand::Version => {
            write_cli_stdout("dev-capsule 0.1.0\n");
            0
        }
        CliCommand::Unknown(arg) => {
            write_cli_stdout(&format!(
                "未知参数：{}\n使用 --help 查看支持的命令。\n",
                arg
            ));
            2
        }
        CliCommand::Run => 0,
    }
}

pub fn to_wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_args_parsing() {
        assert_eq!(parse_cli_args(&[]), CliCommand::Run);
        assert_eq!(parse_cli_args(&["run".into()]), CliCommand::Run);
        assert_eq!(parse_cli_args(&["--toggle".into()]), CliCommand::Toggle);
        assert_eq!(parse_cli_args(&["--stop".into()]), CliCommand::Stop);
        assert_eq!(parse_cli_args(&["--status".into()]), CliCommand::Status);
        assert_eq!(
            parse_cli_args(&["--snapshot".into(), "--json".into()]),
            CliCommand::Snapshot { json: true }
        );
        assert_eq!(
            parse_cli_args(&["--snapshot".into()]),
            CliCommand::Snapshot { json: true }
        );
        assert_eq!(parse_cli_args(&["--help".into()]), CliCommand::Help);
        assert_eq!(parse_cli_args(&["-v".into()]), CliCommand::Version);
        assert_eq!(
            parse_cli_args(&["--bad".into()]),
            CliCommand::Unknown("--bad".into())
        );
    }

    #[test]
    fn autostart_registry_has_zero_entries() {
        assert_eq!(check_autostart_registry_entries(), 0);
    }
}
