use std::collections::VecDeque;
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::process::Command;
use std::ptr::{null, null_mut};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    GetLastError, HWND, LPARAM, LRESULT, POINT, RECT, WAIT_OBJECT_0, WPARAM,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::SetEvent;
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows_sys::Win32::UI::HiDpi::{GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, ReleaseCapture, SetCapture, TrackMouseEvent, UnregisterHotKey, MOD_ALT,
    MOD_NOREPEAT, MOD_SHIFT, TME_LEAVE, TRACKMOUSEEVENT, VK_D,
};
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
    DestroyWindow, DispatchMessageW, GetClassNameW, GetCursorPos, GetForegroundWindow,
    GetWindowLongPtrW, GetWindowRect, KillTimer, LoadCursorW, MsgWaitForMultipleObjects,
    PeekMessageW, PostMessageW, PostQuitMessage, RegisterClassExW, SetForegroundWindow,
    SetTimer, SetWindowLongPtrW, ShowWindow, TrackPopupMenu, TranslateMessage, GWL_USERDATA,
    HICON, IDC_ARROW, MF_CHECKED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG,
    MWMO_INPUTAVAILABLE, PM_REMOVE, QS_ALLINPUT, SW_HIDE, SW_SHOWNA, TPM_BOTTOMALIGN,
    TPM_LEFTALIGN, TPM_NONOTIFY, TPM_RETURNCMD, WM_APP, WM_CLOSE, WM_DESTROY, WM_HOTKEY,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONUP, WM_TIMER,
    WNDCLASSEXW, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const WM_MOUSELEAVE: u32 = 0x02A3;

use crate::config::Config;
use crate::instance::{to_wide_z, InstanceGuard};
use crate::renderer::{
    create_tray_icon, theme, Canvas, Color, FontFamily, LayeredSurface, TextAlign, TextRenderer,
};
use crate::telemetry::{
    format_rate, get_gpu_summary, get_memory_info, get_process_memory_mb, kill_port_process,
    probe_local_endpoints, scan_dev_processes, scan_disks, scan_junctions, scan_listening_ports,
    snapshot_processes, CpuSampler, DevProcessSummary, DiskInfo, GpuSummary, JunctionInfo,
    ListeningPort, LocalEndpoint, MemoryInfo, NetworkRates, NetworkSampler,
};

const WM_APP_TRAY: u32 = WM_APP + 1;
const WM_APP_DATA_READY: u32 = WM_APP + 2;

const HOTKEY_ID: i32 = 0xDC01;
const TIMER_TICK_ID: usize = 1;
const TIMER_TICK_MS: u32 = 1000;

const TRAY_MENU_TOGGLE_PANEL: u32 = 1001;
const TRAY_MENU_RESET_POS: u32 = 1002;
const TRAY_MENU_AUTO_HIDE: u32 = 1003;
const TRAY_MENU_QUIT: u32 = 1004;

// 逻辑尺寸（像素）
const PILL_W: i32 = 196;
const PILL_H: i32 = 46;
const PILL_PAD: i32 = 10;

const EDGE_TAB_W: i32 = 12;
const EDGE_TAB_H: i32 = 66;
const EDGE_TAB_PAD: i32 = 4;

const PANEL_W: i32 = 430;
const PANEL_H: i32 = 510;
const PANEL_PAD: i32 = 12;

const SNAP_THRESHOLD: i32 = 18;
const AUTO_HIDE_DELAY: Duration = Duration::from_secs(2);
const SPARKLINE_LEN: usize = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Ports,
    Compute,
    Disks,
    Clean,
}

#[derive(Debug, Clone)]
enum HitAction {
    CollapsePanel,
    SelectTab(Tab),
    RefreshPorts,
    KillPort(u32, u16),
    OpenJunction(String),
    ToggleAutoHide,
    ResetPosition,
    AbsoluteStop,
}

#[derive(Debug, Clone)]
struct HitBox {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    action: HitAction,
}

impl HitBox {
    fn contains(&self, px: i32, py: i32) -> bool {
        px >= self.x && px < self.x + self.w && py >= self.y && py < self.y + self.h
    }
}

struct HeavyData {
    endpoints: Vec<LocalEndpoint>,
    listening_ports: Vec<ListeningPort>,
    dev_port_count: usize,
    dev_processes: Vec<DevProcessSummary>,
    disks: Vec<DiskInfo>,
    junctions: Vec<JunctionInfo>,
    gpu: GpuSummary,
}

impl Default for HeavyData {
    fn default() -> Self {
        Self {
            endpoints: Vec::new(),
            listening_ports: Vec::new(),
            dev_port_count: 0,
            dev_processes: Vec::new(),
            disks: Vec::new(),
            junctions: Vec::new(),
            gpu: get_gpu_summary(),
        }
    }
}

struct AppState {
    hwnd: HWND,
    tray_icon: HICON,
    config: Config,
    dpi_scale: f32,

    // 位置（逻辑屏幕左上角基准：内容区原点）
    win_x: i32,
    win_y: i32,
    expanded: bool,
    active_tab: Tab,
    visible: bool,
    hidden_by_fullscreen: bool,
    user_hidden: bool,
    edge_tucked: bool,
    last_active_at: Instant,

    // 拖拽与悬停
    dragging: bool,
    drag_moved: bool,
    drag_start_cursor: POINT,
    drag_start_win: POINT,
    mouse_in_window: bool,
    hover_idx: Option<usize>,
    scroll_offset: i32,

    // 实时遥测
    cpu_sampler: CpuSampler,
    net_sampler: NetworkSampler,
    cpu_percent: f32,
    cpu_history: VecDeque<f32>,
    memory: MemoryInfo,
    network: NetworkRates,
    heavy: HeavyData,
    status_toast: Option<(String, Instant, bool)>, // (text, expires_at, is_error)
    refresh_in_flight: bool,
    refresh_tx: mpsc::Sender<HeavyData>,
    refresh_rx: Receiver<HeavyData>,
    last_heavy_refresh: Instant,

    // 渲染资源与命中表
    canvas: Canvas,
    text: Option<TextRenderer>,
    surface: Option<LayeredSurface>,
    hitboxes: Vec<HitBox>,

    // 绝对切断事件
    stop_event: *mut c_void,
    should_exit: bool,
}

impl AppState {
    fn new(hwnd: HWND, config: Config, stop_event: *mut c_void) -> Self {
        let (tx, rx) = mpsc::channel();
        let mut cpu_history = VecDeque::with_capacity(SPARKLINE_LEN);
        for _ in 0..SPARKLINE_LEN {
            cpu_history.push_back(0.0);
        }
        let dpi_scale = unsafe {
            let dpi = GetDpiForWindow(hwnd);
            if dpi > 0 {
                (dpi as f32 / 96.0).clamp(1.0, 2.5)
            } else {
                1.0
            }
        };

        let mut st = Self {
            hwnd,
            tray_icon: create_tray_icon(),
            config,
            dpi_scale,
            win_x: 100,
            win_y: 80,
            expanded: false,
            active_tab: Tab::Ports,
            visible: true,
            hidden_by_fullscreen: false,
            user_hidden: false,
            edge_tucked: false,
            last_active_at: Instant::now(),
            dragging: false,
            drag_moved: false,
            drag_start_cursor: POINT { x: 0, y: 0 },
            drag_start_win: POINT { x: 0, y: 0 },
            mouse_in_window: false,
            hover_idx: None,
            scroll_offset: 0,
            cpu_sampler: CpuSampler::new(),
            net_sampler: NetworkSampler::new(),
            cpu_percent: 0.0,
            cpu_history,
            memory: get_memory_info(),
            network: NetworkRates::default(),
            heavy: HeavyData::default(),
            status_toast: None,
            refresh_in_flight: false,
            refresh_tx: tx,
            refresh_rx: rx,
            last_heavy_refresh: Instant::now() - Duration::from_secs(30),
            canvas: Canvas::new(1, 1),
            text: TextRenderer::new(),
            surface: LayeredSurface::new(),
            hitboxes: Vec::new(),
            stop_event,
            should_exit: false,
        };

        if st.config.has_saved_pos {
            st.win_x = st.config.x;
            st.win_y = st.config.y;
            st.clamp_to_work_area(PILL_W, PILL_H);
        } else {
            st.reset_to_top_right();
        }
        st
    }

    fn px(&self, logical: i32) -> i32 {
        (logical as f32 * self.dpi_scale).round() as i32
    }

    fn pf(&self, logical: f32) -> f32 {
        logical * self.dpi_scale
    }

    fn get_work_area(&self) -> RECT {
        unsafe {
            let pt = POINT {
                x: self.win_x + 20,
                y: self.win_y + 20,
            };
            let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
            let mut info: MONITORINFO = zeroed();
            info.cbSize = size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(mon, &mut info) != 0 {
                return info.rcWork;
            }
        }
        RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        }
    }

    fn clamp_to_work_area(&mut self, logical_w: i32, logical_h: i32) {
        let wa = self.get_work_area();
        let w = self.px(logical_w);
        let h = self.px(logical_h);
        if self.win_x + w > wa.right {
            self.win_x = wa.right - w;
        }
        if self.win_x < wa.left {
            self.win_x = wa.left;
        }
        if self.win_y + h > wa.bottom {
            self.win_y = wa.bottom - h;
        }
        if self.win_y < wa.top {
            self.win_y = wa.top;
        }
    }

    fn reset_to_top_right(&mut self) {
        let wa = self.get_work_area();
        let w = self.px(PILL_W);
        let margin = self.px(16);
        self.win_x = wa.right - w - margin;
        self.win_y = wa.top + margin;
        self.expanded = false;
        self.edge_tucked = false;
        self.config.edge_side = "right".to_string();
        self.config.x = self.win_x;
        self.config.y = self.win_y;
        self.config.has_saved_pos = true;
        let _ = self.config.save();
    }

    fn set_toast(&mut self, msg: String, is_error: bool) {
        self.status_toast = Some((msg, Instant::now() + Duration::from_secs(3), is_error));
    }

    fn current_toast(&mut self) -> Option<(String, bool)> {
        if let Some((ref msg, exp, err)) = self.status_toast {
            if Instant::now() < exp {
                return Some((msg.clone(), err));
            }
        }
        self.status_toast = None;
        None
    }

    fn trigger_heavy_refresh(&mut self) {
        if self.refresh_in_flight {
            return;
        }
        self.refresh_in_flight = true;
        self.last_heavy_refresh = Instant::now();
        let tx = self.refresh_tx.clone();
        let roots = self.config.custom_junction_roots.clone();
        let hwnd_val = self.hwnd as isize;
        std::thread::spawn(move || {
            let endpoints = probe_local_endpoints();
            let proc_map = snapshot_processes();
            let listening_ports = scan_listening_ports(Some(&proc_map));
            let dev_port_count = listening_ports.iter().filter(|p| p.is_dev_port).count();
            let dev_processes = scan_dev_processes(Some(&proc_map));
            let disks = scan_disks();
            let junctions = scan_junctions(&roots);
            let gpu = get_gpu_summary();
            let _ = tx.send(HeavyData {
                endpoints,
                listening_ports,
                dev_port_count,
                dev_processes,
                disks,
                junctions,
                gpu,
            });
            unsafe {
                PostMessageW(hwnd_val as HWND, WM_APP_DATA_READY, 0, 0);
            }
        });
    }

    fn on_data_ready(&mut self) {
        self.refresh_in_flight = false;
        while let Ok(data) = self.refresh_rx.try_recv() {
            self.heavy = data;
        }
        self.render();
    }

    fn on_timer_tick(&mut self) {
        // 更新轻量化实时指标（纯内存内核查询，零阻塞）
        self.cpu_percent = self.cpu_sampler.sample();
        self.cpu_history.pop_front();
        self.cpu_history.push_back(self.cpu_percent);
        self.memory = get_memory_info();
        self.network = self.net_sampler.sample();

        // 定期异步更新端口/磁盘/端点（收起态 8s 一次，展开态 4s 一次）
        let interval = if self.expanded {
            Duration::from_secs(4)
        } else {
            Duration::from_secs(8)
        };
        if self.last_heavy_refresh.elapsed() >= interval {
            self.trigger_heavy_refresh();
        }

        // 全屏应用避让检测
        let is_fs = self.is_foreground_fullscreen();
        if is_fs && !self.hidden_by_fullscreen && !self.user_hidden {
            self.hidden_by_fullscreen = true;
            unsafe { ShowWindow(self.hwnd, SW_HIDE) };
            return;
        } else if !is_fs && self.hidden_by_fullscreen {
            self.hidden_by_fullscreen = false;
            if !self.user_hidden {
                self.visible = true;
                unsafe { ShowWindow(self.hwnd, SW_SHOWNA) };
            }
        }

        // 贴边自动半隐藏
        if self.config.auto_hide_edge
            && !self.expanded
            && !self.dragging
            && !self.mouse_in_window
            && !self.edge_tucked
            && (self.config.edge_side == "left" || self.config.edge_side == "right")
            && self.last_active_at.elapsed() >= AUTO_HIDE_DELAY
        {
            self.edge_tucked = true;
        }

        if self.visible && !self.hidden_by_fullscreen && !self.user_hidden {
            self.render();
        }
    }

    fn is_foreground_fullscreen(&self) -> bool {
        unsafe {
            let fg = GetForegroundWindow();
            if fg.is_null() || fg == self.hwnd {
                return false;
            }
            let mut cls = [0u16; 64];
            let len = GetClassNameW(fg, cls.as_mut_ptr(), cls.len() as i32);
            if len > 0 {
                let name = String::from_utf16_lossy(&cls[..len as usize]);
                if matches!(
                    name.as_str(),
                    "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
                ) {
                    return false;
                }
            }
            let mut wr: RECT = zeroed();
            if GetWindowRect(fg, &mut wr) == 0 {
                return false;
            }
            let mon = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
            let mut info: MONITORINFO = zeroed();
            info.cbSize = size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(mon, &mut info) == 0 {
                return false;
            }
            let mr = info.rcMonitor;
            wr.left <= mr.left && wr.top <= mr.top && wr.right >= mr.right && wr.bottom >= mr.bottom
        }
    }

    fn toggle_expanded(&mut self) {
        self.expanded = !self.expanded;
        self.edge_tucked = false;
        self.last_active_at = Instant::now();
        self.scroll_offset = 0;
        self.hover_idx = None;
        if self.expanded {
            // 智能展开对齐：靠近屏幕右侧时向左展开，防止越界
            let wa = self.get_work_area();
            let panel_w_px = self.px(PANEL_W);
            let pill_w_px = self.px(PILL_W);
            if self.win_x + panel_w_px > wa.right {
                self.win_x = (self.win_x + pill_w_px - panel_w_px).max(wa.left);
            }
            let panel_h_px = self.px(PANEL_H);
            if self.win_y + panel_h_px > wa.bottom {
                self.win_y = (wa.bottom - panel_h_px).max(wa.top);
            }
            self.trigger_heavy_refresh();
        } else {
            self.clamp_to_work_area(PILL_W, PILL_H);
        }
        self.render();
    }

    fn summon(&mut self) {
        self.user_hidden = false;
        self.hidden_by_fullscreen = false;
        self.visible = true;
        self.edge_tucked = false;
        self.last_active_at = Instant::now();
        self.toggle_expanded();
        unsafe {
            ShowWindow(self.hwnd, SW_SHOWNA);
        }
    }

    fn add_tray_icon(&self) {
        unsafe {
            let mut nid: NOTIFYICONDATAW = zeroed();
            nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = self.hwnd;
            nid.uID = 1;
            nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
            nid.uCallbackMessage = WM_APP_TRAY;
            nid.hIcon = self.tray_icon;
            let tip = "DevCapsule — 极速悬浮胶囊 (Alt+Shift+D)";
            for (i, ch) in tip.encode_utf16().take(127).enumerate() {
                nid.szTip[i] = ch;
            }
            Shell_NotifyIconW(NIM_ADD, &nid);
        }
    }

    fn remove_tray_icon(&self) {
        unsafe {
            let mut nid: NOTIFYICONDATAW = zeroed();
            nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = self.hwnd;
            nid.uID = 1;
            Shell_NotifyIconW(NIM_DELETE, &nid);
        }
    }

    fn show_tray_menu(&mut self) {
        unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return;
            }
            let t1 = to_wide_z(if self.expanded && self.visible {
                "收起仪表盘"
            } else {
                "展开仪表盘"
            });
            let t2 = to_wide_z("重置位置到右上角");
            let t3 = to_wide_z("贴边自动隐藏");
            let t4 = to_wide_z("绝对切断（零残留退出）");

            AppendMenuW(menu, MF_STRING, TRAY_MENU_TOGGLE_PANEL as usize, t1.as_ptr());
            AppendMenuW(menu, MF_STRING, TRAY_MENU_RESET_POS as usize, t2.as_ptr());
            AppendMenuW(
                menu,
                MF_STRING | if self.config.auto_hide_edge { MF_CHECKED } else { MF_UNCHECKED },
                TRAY_MENU_AUTO_HIDE as usize,
                t3.as_ptr(),
            );
            AppendMenuW(menu, MF_SEPARATOR, 0, null());
            AppendMenuW(menu, MF_STRING, TRAY_MENU_QUIT as usize, t4.as_ptr());

            let mut pt = POINT { x: 0, y: 0 };
            GetCursorPos(&mut pt);
            SetForegroundWindow(self.hwnd);
            let cmd = TrackPopupMenu(
                menu,
                TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RETURNCMD | TPM_NONOTIFY,
                pt.x,
                pt.y,
                0,
                self.hwnd,
                null(),
            );
            DestroyMenu(menu);

            match cmd as u32 {
                TRAY_MENU_TOGGLE_PANEL => {
                    self.user_hidden = false;
                    self.visible = true;
                    ShowWindow(self.hwnd, SW_SHOWNA);
                    self.toggle_expanded();
                }
                TRAY_MENU_RESET_POS => {
                    self.user_hidden = false;
                    self.visible = true;
                    ShowWindow(self.hwnd, SW_SHOWNA);
                    self.reset_to_top_right();
                    self.render();
                }
                TRAY_MENU_AUTO_HIDE => {
                    self.config.auto_hide_edge = !self.config.auto_hide_edge;
                    self.edge_tucked = false;
                    self.last_active_at = Instant::now();
                    let _ = self.config.save();
                    self.render();
                }
                TRAY_MENU_QUIT => {
                    self.request_absolute_stop();
                }
                _ => {}
            }
        }
    }

    fn request_absolute_stop(&mut self) {
        self.should_exit = true;
        unsafe {
            if !self.stop_event.is_null() {
                SetEvent(self.stop_event);
            }
            PostQuitMessage(0);
        }
    }

    fn snap_to_edges(&mut self) {
        let wa = self.get_work_area();
        let w = self.px(PILL_W);
        let h = self.px(PILL_H);
        let thr = self.px(SNAP_THRESHOLD);

        let mut side = "none";
        if (self.win_x - wa.left).abs() < thr {
            self.win_x = wa.left;
            side = "left";
        } else if (wa.right - (self.win_x + w)).abs() < thr {
            self.win_x = wa.right - w;
            side = "right";
        }
        if (self.win_y - wa.top).abs() < thr {
            self.win_y = wa.top;
        } else if (wa.bottom - (self.win_y + h)).abs() < thr {
            self.win_y = wa.bottom - h;
        }
        self.clamp_to_work_area(PILL_W, PILL_H);
        self.config.x = self.win_x;
        self.config.y = self.win_y;
        self.config.has_saved_pos = true;
        self.config.edge_side = side.to_string();
        let _ = self.config.save();
    }

    fn cpu_color(pct: f32) -> Color {
        if pct < 50.0 {
            theme::ACCENT
        } else if pct < 80.0 {
            theme::WARNING
        } else {
            theme::DANGER
        }
    }

    fn render(&mut self) {
        self.hitboxes.clear();
        if self.expanded {
            self.render_panel();
        } else if self.edge_tucked {
            self.render_edge_tab();
        } else {
            self.render_pill();
        }
    }

    fn ensure_canvas(&mut self, w: i32, h: i32) {
        let uw = w.max(1) as usize;
        let uh = h.max(1) as usize;
        if self.canvas.width != uw || self.canvas.height != uh {
            self.canvas = Canvas::new(uw, uh);
        } else {
            self.canvas.clear();
        }
    }

    fn render_edge_tab(&mut self) {
        let pad = self.px(EDGE_TAB_PAD);
        let tw = self.px(EDGE_TAB_W);
        let th = self.px(EDGE_TAB_H);
        let cw = tw + pad * 2;
        let ch = th + pad * 2;
        self.ensure_canvas(cw, ch);

        let accent = Self::cpu_color(self.cpu_percent);
        self.canvas.shadow_rounded_rect(
            pad as f32,
            pad as f32,
            tw as f32,
            th as f32,
            self.pf(6.0),
            self.pf(4.0),
            Color::rgba(0, 0, 0, 110),
        );
        self.canvas.fill_rounded_rect_gradient_v(
            pad as f32,
            pad as f32,
            tw as f32,
            th as f32,
            self.pf(6.0),
            theme::BG_TOP,
            theme::BG_BOTTOM,
        );
        self.canvas.stroke_rounded_rect(
            pad as f32,
            pad as f32,
            tw as f32,
            th as f32,
            self.pf(6.0),
            self.pf(1.0),
            accent.with_alpha(180),
        );
        // 内部指示条
        self.canvas.fill_rounded_rect(
            (pad + self.px(4)) as f32,
            (pad + self.px(16)) as f32,
            self.pf(4.0),
            self.pf(34.0),
            self.pf(2.0),
            accent,
        );

        let wa = self.get_work_area();
        let draw_x = if self.config.edge_side == "left" {
            wa.left - pad
        } else {
            wa.right - tw - pad
        };
        let draw_y = self.win_y - pad;
        if let Some(ref mut surf) = self.surface {
            surf.present(self.hwnd, draw_x, draw_y, &self.canvas);
        }
    }

    fn render_pill(&mut self) {
        let pad = self.px(PILL_PAD);
        let w = self.px(PILL_W);
        let h = self.px(PILL_H);
        let cw = w + pad * 2;
        let ch = h + pad * 2;
        self.ensure_canvas(cw, ch);

        let x = pad as f32;
        let y = pad as f32;
        let fw = w as f32;
        let fh = h as f32;
        let r = fh * 0.5;

        // 柔和外阴影 + 深空曜石黑毛玻璃底板 + 微光边框
        self.canvas
            .shadow_rounded_rect(x, y + self.pf(2.0), fw, fh, r, self.pf(9.0), theme::SHADOW);
        self.canvas
            .fill_rounded_rect_gradient_v(x, y, fw, fh, r, theme::BG_TOP, theme::BG_BOTTOM);
        self.canvas.stroke_rounded_rect(
            x + 0.5,
            y + 0.5,
            fw - 1.0,
            fh - 1.0,
            r,
            self.pf(1.0),
            if self.mouse_in_window {
                theme::BORDER_STRONG
            } else {
                theme::BORDER
            },
        );

        // 左侧动态 CPU 能量环
        let ring_cx = x + self.pf(24.0);
        let ring_cy = y + fh * 0.5;
        let ring_r = self.pf(14.5);
        let accent = Self::cpu_color(self.cpu_percent);
        let end_c = if self.cpu_percent < 50.0 {
            theme::SUCCESS
        } else {
            accent
        };
        self.canvas.fill_ring_progress(
            ring_cx,
            ring_cy,
            ring_r,
            self.pf(3.2),
            self.cpu_percent / 100.0,
            theme::TRACK,
            accent,
            end_c,
        );

        // 右下迷你 CPU 折线
        let spark_vals: Vec<f32> = self.cpu_history.iter().copied().collect();
        self.canvas.draw_sparkline(
            x + self.pf(134.0),
            y + self.pf(24.0),
            self.pf(48.0),
            self.pf(14.0),
            &spark_vals,
            100.0,
            accent.with_alpha(210),
            65,
            self.pf(1.2),
        );

        // 文本渲染
        let scale = self.dpi_scale;
        let px = |v: i32| (v as f32 * scale).round() as i32;
        let pf = |v: f32| v * scale;
        if let Some(ref mut tr) = self.text {
            let cpu_txt = format!("{:.0}", self.cpu_percent);
            tr.draw_text(
                &mut self.canvas,
                &cpu_txt,
                (ring_cx - pf(13.0)) as i32,
                (ring_cy - pf(8.0)) as i32,
                px(26),
                px(16),
                px(11),
                700,
                theme::TEXT_PRIMARY,
                FontFamily::Mono,
                TextAlign::Center,
            );

            let line1 = format!(
                "RAM {:.0}% · {} 端口",
                self.memory.used_percent, self.heavy.dev_port_count
            );
            tr.draw_text(
                &mut self.canvas,
                &line1,
                pad + px(46),
                pad + px(6),
                px(140),
                px(17),
                px(11),
                600,
                theme::TEXT_PRIMARY,
                FontFamily::Ui,
                TextAlign::Left,
            );

            let line2 = format!(
                "↓{}  ↑{}",
                format_rate(self.network.rx_kbps),
                format_rate(self.network.tx_kbps)
            );
            tr.draw_text(
                &mut self.canvas,
                &line2,
                pad + px(46),
                pad + px(24),
                px(88),
                px(15),
                px(9),
                400,
                theme::TEXT_SECONDARY,
                FontFamily::Mono,
                TextAlign::Left,
            );
        }

        if let Some(ref mut surf) = self.surface {
            surf.present(self.hwnd, self.win_x - pad, self.win_y - pad, &self.canvas);
        }
    }

    fn render_panel(&mut self) {
        let pad = self.px(PANEL_PAD);
        let w = self.px(PANEL_W);
        let h = self.px(PANEL_H);
        let cw = w + pad * 2;
        let ch = h + pad * 2;
        self.ensure_canvas(cw, ch);

        let x = pad as f32;
        let y = pad as f32;
        let fw = w as f32;
        let fh = h as f32;
        let r = self.pf(16.0);

        self.canvas
            .shadow_rounded_rect(x, y + self.pf(3.0), fw, fh, r, self.pf(11.0), theme::SHADOW);
        self.canvas
            .fill_rounded_rect_gradient_v(x, y, fw, fh, r, theme::BG_TOP, theme::BG_BOTTOM);
        self.canvas.stroke_rounded_rect(
            x + 0.5,
            y + 0.5,
            fw - 1.0,
            fh - 1.0,
            r,
            self.pf(1.0),
            theme::BORDER_STRONG,
        );

        // 标题栏发光状态点
        self.canvas.fill_circle(
            x + self.pf(22.0),
            y + self.pf(24.0),
            self.pf(4.5),
            theme::SUCCESS,
        );

        // 关闭/收起按钮 HitBox
        let close_box = HitBox {
            x: pad + self.px(PANEL_W - 40),
            y: pad + self.px(10),
            w: self.px(28),
            h: self.px(28),
            action: HitAction::CollapsePanel,
        };
        let close_hover = self.hover_idx == Some(self.hitboxes.len());
        self.canvas.fill_rounded_rect(
            close_box.x as f32,
            close_box.y as f32,
            close_box.w as f32,
            close_box.h as f32,
            self.pf(8.0),
            if close_hover {
                theme::CARD_HOVER
            } else {
                theme::CARD_BG
            },
        );
        self.hitboxes.push(close_box);

        // 4 个 Tab
        let tabs = [
            (Tab::Ports, "端口雷达"),
            (Tab::Compute, "算力进程"),
            (Tab::Disks, "磁盘软链"),
            (Tab::Clean, "纯净控制"),
        ];
        let tab_bar_x = pad + self.px(14);
        let tab_bar_y = pad + self.px(46);
        let tab_bar_w = self.px(PANEL_W - 28);
        let tab_bar_h = self.px(32);
        self.canvas.fill_rounded_rect(
            tab_bar_x as f32,
            tab_bar_y as f32,
            tab_bar_w as f32,
            tab_bar_h as f32,
            self.pf(9.0),
            theme::CARD_BG,
        );
        let each_w = tab_bar_w / 4;
        let mut tab_rects = Vec::with_capacity(4);
        for (i, (tab, label)) in tabs.iter().enumerate() {
            let tx = tab_bar_x + i as i32 * each_w + self.px(3);
            let ty = tab_bar_y + self.px(3);
            let tw = each_w - self.px(6);
            let th = tab_bar_h - self.px(6);
            let hb_idx = self.hitboxes.len();
            let active = self.active_tab == *tab;
            let hovered = self.hover_idx == Some(hb_idx);
            if active {
                self.canvas.fill_rounded_rect_gradient_v(
                    tx as f32,
                    ty as f32,
                    tw as f32,
                    th as f32,
                    self.pf(7.0),
                    theme::ACCENT.with_alpha(52),
                    theme::ACCENT_ALT.with_alpha(44),
                );
                self.canvas.stroke_rounded_rect(
                    tx as f32,
                    ty as f32,
                    tw as f32,
                    th as f32,
                    self.pf(7.0),
                    self.pf(1.0),
                    theme::ACCENT.with_alpha(130),
                );
            } else if hovered {
                self.canvas.fill_rounded_rect(
                    tx as f32,
                    ty as f32,
                    tw as f32,
                    th as f32,
                    self.pf(7.0),
                    theme::CARD_HOVER,
                );
            }
            self.hitboxes.push(HitBox {
                x: tx,
                y: ty,
                w: tw,
                h: th,
                action: HitAction::SelectTab(*tab),
            });
            tab_rects.push((tx, ty, tw, th, *label, active));
        }

        // 标题文字与 Tab 文字
        let scale = self.dpi_scale;
        let px = |v: i32| (v as f32 * scale).round() as i32;
        if let Some(ref mut tr) = self.text {
            tr.draw_text(
                &mut self.canvas,
                "DevCapsule",
                pad + px(34),
                pad + px(11),
                px(120),
                px(26),
                px(15),
                700,
                theme::TEXT_PRIMARY,
                FontFamily::Ui,
                TextAlign::Left,
            );
            let pill_stat = format!(
                "CPU {:.0}%  ·  RAM {:.0}%",
                self.cpu_percent, self.memory.used_percent
            );
            tr.draw_text(
                &mut self.canvas,
                &pill_stat,
                pad + px(156),
                pad + px(13),
                px(220),
                px(22),
                px(11),
                500,
                theme::TEXT_SECONDARY,
                FontFamily::Mono,
                TextAlign::Right,
            );
            tr.draw_text(
                &mut self.canvas,
                "×",
                pad + px(PANEL_W - 40),
                pad + px(10),
                px(28),
                px(28),
                px(16),
                600,
                theme::TEXT_PRIMARY,
                FontFamily::Ui,
                TextAlign::Center,
            );

            for (tx, ty, tw, th, label, active) in tab_rects {
                tr.draw_text(
                    &mut self.canvas,
                    label,
                    tx,
                    ty,
                    tw,
                    th,
                    px(11),
                    if active { 700 } else { 500 },
                    if active {
                        theme::TEXT_PRIMARY
                    } else {
                        theme::TEXT_SECONDARY
                    },
                    FontFamily::Ui,
                    TextAlign::Center,
                );
            }
        }

        // 各 Tab 内容区域
        let content_x = pad + self.px(14);
        let content_y = pad + self.px(88);
        let content_w = self.px(PANEL_W - 28);
        let content_h = self.px(PANEL_H - 104);

        match self.active_tab {
            Tab::Ports => self.render_tab_ports(content_x, content_y, content_w, content_h),
            Tab::Compute => self.render_tab_compute(content_x, content_y, content_w, content_h),
            Tab::Disks => self.render_tab_disks(content_x, content_y, content_w, content_h),
            Tab::Clean => self.render_tab_clean(content_x, content_y, content_w, content_h),
        }

        if let Some(ref mut surf) = self.surface {
            surf.present(self.hwnd, self.win_x - pad, self.win_y - pad, &self.canvas);
        }
    }

    fn render_tab_ports(&mut self, x: i32, y: i32, w: i32, _h: i32) {
        // 头部栏：统计 + 刷新按钮
        let refresh_w = self.px(60);
        let refresh_h = self.px(24);
        let rx = x + w - refresh_w;
        let ry = y + self.px(2);
        let ref_idx = self.hitboxes.len();
        let ref_hover = self.hover_idx == Some(ref_idx);
        self.canvas.fill_rounded_rect(
            rx as f32,
            ry as f32,
            refresh_w as f32,
            refresh_h as f32,
            self.pf(6.0),
            if ref_hover {
                theme::ACCENT.with_alpha(65)
            } else {
                theme::CARD_BG
            },
        );
        self.canvas.stroke_rounded_rect(
            rx as f32,
            ry as f32,
            refresh_w as f32,
            refresh_h as f32,
            self.pf(6.0),
            self.pf(1.0),
            theme::BORDER,
        );
        self.hitboxes.push(HitBox {
            x: rx,
            y: ry,
            w: refresh_w,
            h: refresh_h,
            action: HitAction::RefreshPorts,
        });

        let toast = self.current_toast();
        let scale = self.dpi_scale;
        let px = |v: i32| (v as f32 * scale).round() as i32;
        if let Some(ref mut tr) = self.text {
            let summary = if let Some((ref msg, _)) = toast {
                msg.clone()
            } else {
                format!(
                    "开发端口 {}  ·  总监听 {}  {}",
                    self.heavy.dev_port_count,
                    self.heavy.listening_ports.len(),
                    if self.refresh_in_flight { "· 扫描中..." } else { "" }
                )
            };
            let color = match toast {
                Some((_, true)) => theme::DANGER,
                Some((_, false)) => theme::SUCCESS,
                None => theme::TEXT_SECONDARY,
            };
            tr.draw_text(
                &mut self.canvas,
                &summary,
                x + px(4),
                y + px(2),
                w - refresh_w - px(12),
                px(24),
                px(11),
                500,
                color,
                FontFamily::Ui,
                TextAlign::Left,
            );
            tr.draw_text(
                &mut self.canvas,
                "刷新",
                rx,
                ry,
                refresh_w,
                refresh_h,
                px(11),
                600,
                theme::TEXT_PRIMARY,
                FontFamily::Ui,
                TextAlign::Center,
            );
        }

        // 端口行列表（最多显示 11 行，支持滚轮）
        let list_y = y + self.px(34);
        let row_h = self.px(33);
        let row_gap = self.px(3);
        let max_rows = 10usize;
        let total = self.heavy.listening_ports.len();
        let max_scroll = total.saturating_sub(max_rows) as i32;
        if self.scroll_offset > max_scroll {
            self.scroll_offset = max_scroll;
        }
        if self.scroll_offset < 0 {
            self.scroll_offset = 0;
        }

        let start = self.scroll_offset as usize;
        let slice: Vec<ListeningPort> = self
            .heavy
            .listening_ports
            .iter()
            .skip(start)
            .take(max_rows)
            .cloned()
            .collect();

        if slice.is_empty() {
            if let Some(ref mut tr) = self.text {
                tr.draw_text(
                    &mut self.canvas,
                    "当前无监听端口，点击右上角刷新",
                    x,
                    list_y + px(40),
                    w,
                    px(28),
                    px(12),
                    400,
                    theme::TEXT_MUTED,
                    FontFamily::Ui,
                    TextAlign::Center,
                );
            }
            return;
        }

        for (i, p) in slice.iter().enumerate() {
            let ry = list_y + i as i32 * (row_h + row_gap);
            self.canvas.fill_rounded_rect(
                x as f32,
                ry as f32,
                w as f32,
                row_h as f32,
                self.pf(8.0),
                if p.is_dev_port {
                    theme::ACCENT.with_alpha(20)
                } else {
                    theme::CARD_BG
                },
            );
            // 开发端口左侧发光圆点
            self.canvas.fill_circle(
                (x + self.px(12)) as f32,
                (ry + row_h / 2) as f32,
                self.pf(3.2),
                if p.is_dev_port {
                    theme::SUCCESS
                } else {
                    theme::TEXT_MUTED
                },
            );

            // 右侧释放按钮
            let btn_w = self.px(54);
            let btn_h = self.px(22);
            let bx = x + w - btn_w - self.px(8);
            let by = ry + (row_h - btn_h) / 2;

            if !p.is_protected {
                let hb_idx = self.hitboxes.len();
                let hov = self.hover_idx == Some(hb_idx);
                self.canvas.fill_rounded_rect(
                    bx as f32,
                    by as f32,
                    btn_w as f32,
                    btn_h as f32,
                    self.pf(6.0),
                    if hov {
                        theme::DANGER_BG_HOVER
                    } else {
                        theme::DANGER_BG
                    },
                );
                self.hitboxes.push(HitBox {
                    x: bx,
                    y: by,
                    w: btn_w,
                    h: btn_h,
                    action: HitAction::KillPort(p.pid, p.port),
                });
            } else {
                self.canvas.fill_rounded_rect(
                    bx as f32,
                    by as f32,
                    btn_w as f32,
                    btn_h as f32,
                    self.pf(6.0),
                    theme::TRACK,
                );
            }

            if let Some(ref mut tr) = self.text {
                tr.draw_text(
                    &mut self.canvas,
                    &format!(":{}", p.port),
                    x + px(22),
                    ry,
                    px(58),
                    row_h,
                    px(12),
                    700,
                    if p.is_dev_port {
                        theme::ACCENT
                    } else {
                        theme::TEXT_PRIMARY
                    },
                    FontFamily::Mono,
                    TextAlign::Left,
                );
                let pname = truncate_str(&p.process_name, 16);
                tr.draw_text(
                    &mut self.canvas,
                    &pname,
                    x + px(82),
                    ry,
                    px(138),
                    row_h,
                    px(11),
                    500,
                    theme::TEXT_PRIMARY,
                    FontFamily::Ui,
                    TextAlign::Left,
                );
                let meta = format!("{} · {:.0}M", p.pid, p.memory_mb);
                tr.draw_text(
                    &mut self.canvas,
                    &meta,
                    x + px(222),
                    ry,
                    px(108),
                    row_h,
                    px(10),
                    400,
                    theme::TEXT_SECONDARY,
                    FontFamily::Mono,
                    TextAlign::Right,
                );
                tr.draw_text(
                    &mut self.canvas,
                    if p.is_protected { "受保护" } else { "释放" },
                    bx,
                    by,
                    btn_w,
                    btn_h,
                    px(10),
                    600,
                    if p.is_protected {
                        theme::TEXT_MUTED
                    } else {
                        theme::DANGER
                    },
                    FontFamily::Ui,
                    TextAlign::Center,
                );
            }
        }

        if total > max_rows {
            if let Some(ref mut tr) = self.text {
                tr.draw_text(
                    &mut self.canvas,
                    &format!("滚轮查看更多（{}-{} / {}）", start + 1, (start + slice.len()), total),
                    x,
                    list_y + max_rows as i32 * (row_h + row_gap) + px(2),
                    w,
                    px(18),
                    px(10),
                    400,
                    theme::TEXT_MUTED,
                    FontFamily::Ui,
                    TextAlign::Center,
                );
            }
        }
    }

    fn render_tab_compute(&mut self, x: i32, y: i32, w: i32, _h: i32) {
        let gap = self.px(8);
        let card_w = (w - gap) / 2;
        let card_h = self.px(86);

        // 左上 CPU 卡片
        self.canvas.fill_rounded_rect(
            x as f32,
            y as f32,
            card_w as f32,
            card_h as f32,
            self.pf(10.0),
            theme::CARD_BG,
        );
        let vals: Vec<f32> = self.cpu_history.iter().copied().collect();
        let cpu_c = Self::cpu_color(self.cpu_percent);
        self.canvas.draw_sparkline(
            (x + self.px(10)) as f32,
            (y + self.px(38)) as f32,
            (card_w - self.px(20)) as f32,
            self.pf(38.0),
            &vals,
            100.0,
            cpu_c,
            95,
            self.pf(1.6),
        );

        // 右上 RAM 卡片
        let rx = x + card_w + gap;
        self.canvas.fill_rounded_rect(
            rx as f32,
            y as f32,
            card_w as f32,
            card_h as f32,
            self.pf(10.0),
            theme::CARD_BG,
        );
        let bar_x = rx + self.px(12);
        let bar_y = y + self.px(56);
        let bar_w = card_w - self.px(24);
        let bar_h = self.px(8);
        self.canvas.fill_rounded_rect(
            bar_x as f32,
            bar_y as f32,
            bar_w as f32,
            bar_h as f32,
            self.pf(4.0),
            theme::TRACK,
        );
        let fill_w = (bar_w as f32 * (self.memory.used_percent / 100.0).clamp(0.0, 1.0)).max(2.0);
        self.canvas.fill_rounded_rect(
            bar_x as f32,
            bar_y as f32,
            fill_w,
            bar_h as f32,
            self.pf(4.0),
            theme::ACCENT_ALT,
        );

        // GPU 卡片
        let gy = y + card_h + gap;
        let gh = self.px(42);
        self.canvas.fill_rounded_rect(
            x as f32,
            gy as f32,
            w as f32,
            gh as f32,
            self.pf(10.0),
            theme::CARD_BG,
        );

        // 本地 AI 端点探测条
        let ey = gy + gh + gap;
        let eh = self.px(60);
        self.canvas.fill_rounded_rect(
            x as f32,
            ey as f32,
            w as f32,
            eh as f32,
            self.pf(10.0),
            theme::CARD_BG,
        );
        let ep_count = self.heavy.endpoints.len().max(1);
        let ep_w = (w - self.px(16)) / ep_count as i32;
        for (i, ep) in self.heavy.endpoints.iter().enumerate() {
            let ex = x + self.px(8) + i as i32 * ep_w;
            self.canvas.fill_circle(
                (ex + ep_w / 2) as f32,
                (ey + self.px(20)) as f32,
                self.pf(4.0),
                if ep.reachable {
                    theme::SUCCESS
                } else {
                    theme::TEXT_MUTED
                },
            );
        }

        // 文本渲染
        let scale = self.dpi_scale;
        let px = |v: i32| (v as f32 * scale).round() as i32;
        if let Some(ref mut tr) = self.text {
            tr.draw_text(
                &mut self.canvas,
                "CPU 负载",
                x + px(12),
                y + px(8),
                px(90),
                px(20),
                px(11),
                500,
                theme::TEXT_SECONDARY,
                FontFamily::Ui,
                TextAlign::Left,
            );
            tr.draw_text(
                &mut self.canvas,
                &format!("{:.1}%", self.cpu_percent),
                x + card_w - px(84),
                y + px(6),
                px(72),
                px(24),
                px(14),
                700,
                cpu_c,
                FontFamily::Mono,
                TextAlign::Right,
            );

            tr.draw_text(
                &mut self.canvas,
                "内存占用",
                rx + px(12),
                y + px(8),
                px(90),
                px(20),
                px(11),
                500,
                theme::TEXT_SECONDARY,
                FontFamily::Ui,
                TextAlign::Left,
            );
            tr.draw_text(
                &mut self.canvas,
                &format!("{:.0}%", self.memory.used_percent),
                rx + card_w - px(80),
                y + px(6),
                px(68),
                px(24),
                px(14),
                700,
                theme::TEXT_PRIMARY,
                FontFamily::Mono,
                TextAlign::Right,
            );
            tr.draw_text(
                &mut self.canvas,
                &format!(
                    "{:.1} / {:.1} GB",
                    self.memory.used_mb as f32 / 1024.0,
                    self.memory.total_mb as f32 / 1024.0
                ),
                rx + px(12),
                y + px(32),
                card_w - px(24),
                px(18),
                px(11),
                500,
                theme::TEXT_SECONDARY,
                FontFamily::Mono,
                TextAlign::Left,
            );

            tr.draw_text(
                &mut self.canvas,
                "主显卡",
                x + px(12),
                gy,
                px(56),
                gh,
                px(11),
                500,
                theme::TEXT_SECONDARY,
                FontFamily::Ui,
                TextAlign::Left,
            );
            tr.draw_text(
                &mut self.canvas,
                &truncate_str(&self.heavy.gpu.name, 40),
                x + px(68),
                gy,
                w - px(80),
                gh,
                px(11),
                600,
                theme::TEXT_PRIMARY,
                FontFamily::Ui,
                TextAlign::Right,
            );

            for (i, ep) in self.heavy.endpoints.iter().enumerate() {
                let ex = x + px(8) + i as i32 * ep_w;
                let short = match ep.port {
                    11434 => "Ollama",
                    4000 => "AIOS",
                    3000 => "3000",
                    5173 => "Vite",
                    8080 => "8080",
                    _ => &ep.label,
                };
                tr.draw_text(
                    &mut self.canvas,
                    short,
                    ex,
                    ey + px(28),
                    ep_w,
                    px(16),
                    px(10),
                    600,
                    if ep.reachable {
                        theme::TEXT_PRIMARY
                    } else {
                        theme::TEXT_MUTED
                    },
                    FontFamily::Ui,
                    TextAlign::Center,
                );
                let sub = if let Some(ms) = ep.latency_ms {
                    format!("{}ms", ms)
                } else {
                    "离线".to_string()
                };
                tr.draw_text(
                    &mut self.canvas,
                    &sub,
                    ex,
                    ey + px(42),
                    ep_w,
                    px(14),
                    px(9),
                    400,
                    if ep.reachable {
                        theme::SUCCESS
                    } else {
                        theme::TEXT_MUTED
                    },
                    FontFamily::Mono,
                    TextAlign::Center,
                );
            }
        }

        // Top 开发进程列表
        let py = ey + eh + px(10);
        if let Some(ref mut tr) = self.text {
            tr.draw_text(
                &mut self.canvas,
                "Top 开发进程",
                x + px(4),
                py,
                px(180),
                px(20),
                px(11),
                600,
                theme::TEXT_SECONDARY,
                FontFamily::Ui,
                TextAlign::Left,
            );
        }
        let row_y0 = py + px(24);
        let row_h = px(26);
        for (i, proc_info) in self.heavy.dev_processes.iter().take(6).enumerate() {
            let ry = row_y0 + i as i32 * (row_h + px(3));
            self.canvas.fill_rounded_rect(
                x as f32,
                ry as f32,
                w as f32,
                row_h as f32,
                self.pf(7.0),
                theme::CARD_BG,
            );
            if let Some(ref mut tr) = self.text {
                tr.draw_text(
                    &mut self.canvas,
                    &proc_info.name,
                    x + px(12),
                    ry,
                    px(160),
                    row_h,
                    px(11),
                    600,
                    theme::TEXT_PRIMARY,
                    FontFamily::Mono,
                    TextAlign::Left,
                );
                tr.draw_text(
                    &mut self.canvas,
                    &format!("×{} 实例", proc_info.count),
                    x + px(176),
                    ry,
                    px(90),
                    row_h,
                    px(10),
                    400,
                    theme::TEXT_SECONDARY,
                    FontFamily::Ui,
                    TextAlign::Center,
                );
                tr.draw_text(
                    &mut self.canvas,
                    &format!("{:.1} MB", proc_info.total_memory_mb),
                    x + w - px(124),
                    ry,
                    px(112),
                    row_h,
                    px(11),
                    600,
                    theme::ACCENT,
                    FontFamily::Mono,
                    TextAlign::Right,
                );
            }
        }
    }

    fn render_tab_disks(&mut self, x: i32, y: i32, w: i32, _h: i32) {
        let scale = self.dpi_scale;
        let px = |v: i32| (v as f32 * scale).round() as i32;
        let pf = |v: f32| v * scale;
        let mut cy = y;
        if let Some(ref mut tr) = self.text {
            tr.draw_text(
                &mut self.canvas,
                "固定磁盘空间",
                x + px(4),
                cy,
                px(160),
                px(20),
                px(11),
                600,
                theme::TEXT_SECONDARY,
                FontFamily::Ui,
                TextAlign::Left,
            );
        }
        cy += px(24);

        let disk_h = px(40);
        for d in self.heavy.disks.iter().take(4) {
            self.canvas.fill_rounded_rect(
                x as f32,
                cy as f32,
                w as f32,
                disk_h as f32,
                pf(8.0),
                theme::CARD_BG,
            );
            let bar_x = x + px(12);
            let bar_y = cy + px(26);
            let bar_w = w - px(24);
            let bar_h = px(6);
            self.canvas.fill_rounded_rect(
                bar_x as f32,
                bar_y as f32,
                bar_w as f32,
                bar_h as f32,
                pf(3.0),
                theme::TRACK,
            );
            let bar_color = if d.used_percent > 88.0 {
                theme::DANGER
            } else if d.used_percent > 72.0 {
                theme::WARNING
            } else {
                theme::SUCCESS
            };
            let fw = (bar_w as f32 * (d.used_percent / 100.0).clamp(0.0, 1.0)).max(2.0);
            self.canvas.fill_rounded_rect(
                bar_x as f32,
                bar_y as f32,
                fw,
                bar_h as f32,
                pf(3.0),
                bar_color,
            );
            if let Some(ref mut tr) = self.text {
                let title = if d.label.is_empty() {
                    d.mount.clone()
                } else {
                    format!("{} ({})", d.mount, d.label)
                };
                tr.draw_text(
                    &mut self.canvas,
                    &truncate_str(&title, 22),
                    x + px(12),
                    cy + px(4),
                    px(190),
                    px(20),
                    px(11),
                    600,
                    theme::TEXT_PRIMARY,
                    FontFamily::Ui,
                    TextAlign::Left,
                );
                let stat = format!("可用 {:.0}G / {:.0}G ({:.0}%)", d.free_gb, d.total_gb, d.used_percent);
                tr.draw_text(
                    &mut self.canvas,
                    &stat,
                    x + px(200),
                    cy + px(4),
                    w - px(212),
                    px(20),
                    px(10),
                    500,
                    theme::TEXT_SECONDARY,
                    FontFamily::Mono,
                    TextAlign::Right,
                );
            }
            cy += disk_h + px(6);
        }

        // NTFS Junction 列表
        cy += px(6);
        if let Some(ref mut tr) = self.text {
            tr.draw_text(
                &mut self.canvas,
                &format!("NTFS 软链 / Junction（{}）— 点击定位", self.heavy.junctions.len()),
                x + px(4),
                cy,
                w - px(8),
                px(20),
                px(11),
                600,
                theme::TEXT_SECONDARY,
                FontFamily::Ui,
                TextAlign::Left,
            );
        }
        cy += px(24);

        let j_list: Vec<JunctionInfo> = self.heavy.junctions.iter().take(6).cloned().collect();
        if j_list.is_empty() {
            if let Some(ref mut tr) = self.text {
                tr.draw_text(
                    &mut self.canvas,
                    "未检测到自定义目录软链或 Junction",
                    x,
                    cy + px(14),
                    w,
                    px(24),
                    px(11),
                    400,
                    theme::TEXT_MUTED,
                    FontFamily::Ui,
                    TextAlign::Center,
                );
            }
            return;
        }

        let jh = px(36);
        for j in j_list {
            let hb_idx = self.hitboxes.len();
            let hov = self.hover_idx == Some(hb_idx);
            self.canvas.fill_rounded_rect(
                x as f32,
                cy as f32,
                w as f32,
                jh as f32,
                pf(8.0),
                if hov { theme::CARD_HOVER } else { theme::CARD_BG },
            );
            self.hitboxes.push(HitBox {
                x,
                y: cy,
                w,
                h: jh,
                action: HitAction::OpenJunction(j.path.clone()),
            });
            let badge_x = x + w - px(52);
            let badge_y = cy + px(9);
            let badge_c = if j.healthy {
                theme::SUCCESS
            } else {
                theme::DANGER
            };
            self.canvas.fill_rounded_rect(
                badge_x as f32,
                badge_y as f32,
                pf(42.0),
                pf(18.0),
                pf(5.0),
                badge_c.with_alpha(38),
            );
            if let Some(ref mut tr) = self.text {
                tr.draw_text(
                    &mut self.canvas,
                    &truncate_str(&j.path, 42),
                    x + px(10),
                    cy + px(3),
                    w - px(68),
                    px(16),
                    px(10),
                    600,
                    theme::TEXT_PRIMARY,
                    FontFamily::Mono,
                    TextAlign::Left,
                );
                tr.draw_text(
                    &mut self.canvas,
                    &format!("→ {}", truncate_str(&j.target, 42)),
                    x + px(10),
                    cy + px(18),
                    w - px(68),
                    px(15),
                    px(9),
                    400,
                    theme::TEXT_SECONDARY,
                    FontFamily::Mono,
                    TextAlign::Left,
                );
                tr.draw_text(
                    &mut self.canvas,
                    if j.healthy { "健康" } else { "失效" },
                    badge_x,
                    badge_y,
                    px(42),
                    px(18),
                    px(9),
                    700,
                    badge_c,
                    FontFamily::Ui,
                    TextAlign::Center,
                );
            }
            cy += jh + px(5);
        }
    }

    fn render_tab_clean(&mut self, x: i32, y: i32, w: i32, h: i32) {
        let scale = self.dpi_scale;
        let px = |v: i32| (v as f32 * scale).round() as i32;
        let pf = |v: f32| v * scale;

        // 顶部安全徽章卡
        let card_h = px(88);
        self.canvas.fill_rounded_rect(
            x as f32,
            y as f32,
            w as f32,
            card_h as f32,
            pf(12.0),
            theme::SUCCESS.with_alpha(20),
        );
        self.canvas.stroke_rounded_rect(
            x as f32,
            y as f32,
            w as f32,
            card_h as f32,
            pf(12.0),
            pf(1.0),
            theme::SUCCESS.with_alpha(90),
        );

        let self_pid = std::process::id();
        let mem_mb = get_process_memory_mb(self_pid);

        if let Some(ref mut tr) = self.text {
            tr.draw_text(
                &mut self.canvas,
                "零注入 · 零服务 · 零驱动 · 单进程运行中",
                x + px(14),
                y + px(12),
                w - px(28),
                px(24),
                px(13),
                700,
                theme::SUCCESS,
                FontFamily::Ui,
                TextAlign::Left,
            );
            tr.draw_text(
                &mut self.canvas,
                &format!("PID: {}   ·   工作集内存: {:.1} MB   ·   无注册表自启", self_pid, mem_mb),
                x + px(14),
                y + px(40),
                w - px(28),
                px(20),
                px(11),
                500,
                theme::TEXT_PRIMARY,
                FontFamily::Mono,
                TextAlign::Left,
            );
            tr.draw_text(
                &mut self.canvas,
                "渲染引擎：纯 Rust Win32 Layered SDF 矢量光栅化（零 COM / 零 WebView2）",
                x + px(14),
                y + px(62),
                w - px(28),
                px(18),
                px(10),
                400,
                theme::TEXT_SECONDARY,
                FontFamily::Ui,
                TextAlign::Left,
            );
        }

        // 热键与说明卡
        let hk_y = y + card_h + px(12);
        let hk_h = px(56);
        self.canvas.fill_rounded_rect(
            x as f32,
            hk_y as f32,
            w as f32,
            hk_h as f32,
            pf(10.0),
            theme::CARD_BG,
        );
        if let Some(ref mut tr) = self.text {
            tr.draw_text(
                &mut self.canvas,
                "全局唤起 / 折叠热键",
                x + px(14),
                hk_y + px(9),
                px(200),
                px(18),
                px(12),
                600,
                theme::TEXT_PRIMARY,
                FontFamily::Ui,
                TextAlign::Left,
            );
            tr.draw_text(
                &mut self.canvas,
                "全屏窗口时自动避让隐藏，退出全屏自动恢复",
                x + px(14),
                hk_y + px(29),
                px(260),
                px(18),
                px(10),
                400,
                theme::TEXT_SECONDARY,
                FontFamily::Ui,
                TextAlign::Left,
            );
            let kbx = x + w - px(110);
            let kby = hk_y + px(14);
            self.canvas.fill_rounded_rect(
                kbx as f32,
                kby as f32,
                pf(96.0),
                pf(28.0),
                pf(7.0),
                theme::ACCENT.with_alpha(38),
            );
            tr.draw_text(
                &mut self.canvas,
                "Alt+Shift+D",
                kbx,
                kby,
                px(96),
                px(28),
                px(11),
                700,
                theme::ACCENT,
                FontFamily::Mono,
                TextAlign::Center,
            );
        }

        // 贴边自动隐藏开关
        let opt1_y = hk_y + hk_h + px(12);
        let opt_h = px(46);
        let hb1 = self.hitboxes.len();
        let hov1 = self.hover_idx == Some(hb1);
        self.canvas.fill_rounded_rect(
            x as f32,
            opt1_y as f32,
            w as f32,
            opt_h as f32,
            pf(10.0),
            if hov1 { theme::CARD_HOVER } else { theme::CARD_BG },
        );
        self.hitboxes.push(HitBox {
            x,
            y: opt1_y,
            w,
            h: opt_h,
            action: HitAction::ToggleAutoHide,
        });
        let sw_x = x + w - px(56);
        let sw_y = opt1_y + px(12);
        let sw_on = self.config.auto_hide_edge;
        self.canvas.fill_rounded_rect(
            sw_x as f32,
            sw_y as f32,
            pf(42.0),
            pf(22.0),
            pf(11.0),
            if sw_on { theme::ACCENT } else { theme::TRACK },
        );
        self.canvas.fill_circle(
            (sw_x + if sw_on { px(31) } else { px(11) }) as f32,
            (sw_y + px(11)) as f32,
            pf(8.0),
            theme::TEXT_PRIMARY,
        );

        // 重置位置按钮
        let opt2_y = opt1_y + opt_h + px(10);
        let hb2 = self.hitboxes.len();
        let hov2 = self.hover_idx == Some(hb2);
        self.canvas.fill_rounded_rect(
            x as f32,
            opt2_y as f32,
            w as f32,
            opt_h as f32,
            pf(10.0),
            if hov2 { theme::CARD_HOVER } else { theme::CARD_BG },
        );
        self.hitboxes.push(HitBox {
            x,
            y: opt2_y,
            w,
            h: opt_h,
            action: HitAction::ResetPosition,
        });

        // 底部红色绝对切断按钮
        let stop_h = px(46);
        let stop_y = y + h - stop_h - px(8);
        let hb3 = self.hitboxes.len();
        let hov3 = self.hover_idx == Some(hb3);
        self.canvas.fill_rounded_rect(
            x as f32,
            stop_y as f32,
            w as f32,
            stop_h as f32,
            pf(11.0),
            if hov3 {
                Color::rgba(220, 38, 38, 225)
            } else {
                Color::rgba(185, 28, 28, 195)
            },
        );
        self.canvas.stroke_rounded_rect(
            x as f32,
            stop_y as f32,
            w as f32,
            stop_h as f32,
            pf(11.0),
            pf(1.0),
            theme::DANGER,
        );
        self.hitboxes.push(HitBox {
            x,
            y: stop_y,
            w,
            h: stop_h,
            action: HitAction::AbsoluteStop,
        });

        if let Some(ref mut tr) = self.text {
            tr.draw_text(
                &mut self.canvas,
                "贴边自动隐藏（悬停边缘耳标展开）",
                x + px(14),
                opt1_y,
                w - px(80),
                opt_h,
                px(12),
                600,
                theme::TEXT_PRIMARY,
                FontFamily::Ui,
                TextAlign::Left,
            );
            tr.draw_text(
                &mut self.canvas,
                "重置胶囊位置到屏幕右上角",
                x + px(14),
                opt2_y,
                w - px(28),
                opt_h,
                px(12),
                600,
                theme::TEXT_PRIMARY,
                FontFamily::Ui,
                TextAlign::Center,
            );
            tr.draw_text(
                &mut self.canvas,
                "⚡ 绝对切断（零残留退出）",
                x,
                stop_y,
                w,
                stop_h,
                px(13),
                700,
                theme::TEXT_PRIMARY,
                FontFamily::Ui,
                TextAlign::Center,
            );
        }
    }

    fn handle_click(&mut self, lx: i32, ly: i32) {
        if !self.expanded {
            self.toggle_expanded();
            return;
        }
        let found = self
            .hitboxes
            .iter()
            .find(|hb| hb.contains(lx, ly))
            .map(|hb| hb.action.clone());
        let Some(action) = found else {
            return;
        };
        match action {
            HitAction::CollapsePanel => {
                self.toggle_expanded();
            }
            HitAction::SelectTab(tab) => {
                self.active_tab = tab;
                self.scroll_offset = 0;
                self.hover_idx = None;
                self.render();
            }
            HitAction::RefreshPorts => {
                self.trigger_heavy_refresh();
                self.set_toast("正在异步重新扫描...".to_string(), false);
                self.render();
            }
            HitAction::KillPort(pid, port) => {
                match kill_port_process(pid) {
                    Ok(()) => {
                        self.set_toast(format!("已释放端口 :{} (PID {})", port, pid), false);
                        self.trigger_heavy_refresh();
                    }
                    Err(e) => {
                        self.set_toast(e, true);
                    }
                }
                self.render();
            }
            HitAction::OpenJunction(path) => {
                let _ = Command::new("explorer.exe")
                    .arg(format!("/select,\"{}\"", path))
                    .spawn();
            }
            HitAction::ToggleAutoHide => {
                self.config.auto_hide_edge = !self.config.auto_hide_edge;
                let _ = self.config.save();
                self.render();
            }
            HitAction::ResetPosition => {
                self.reset_to_top_right();
                self.render();
            }
            HitAction::AbsoluteStop => {
                self.request_absolute_stop();
            }
        }
    }
}

fn truncate_str(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

unsafe fn get_state<'a>(hwnd: HWND) -> Option<&'a mut AppState> {
    let ptr = GetWindowLongPtrW(hwnd, GWL_USERDATA) as *mut AppState;
    if ptr.is_null() {
        None
    } else {
        Some(&mut *ptr)
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_TIMER => {
            if wparam == TIMER_TICK_ID {
                if let Some(st) = get_state(hwnd) {
                    st.on_timer_tick();
                }
            }
            0
        }
        WM_APP_DATA_READY => {
            if let Some(st) = get_state(hwnd) {
                st.on_data_ready();
            }
            0
        }
        WM_APP_TRAY => {
            let ev = (lparam & 0xFFFF) as u32;
            if ev == WM_LBUTTONUP {
                if let Some(st) = get_state(hwnd) {
                    st.user_hidden = !st.user_hidden && st.visible;
                    st.visible = !st.user_hidden;
                    if st.visible {
                        st.edge_tucked = false;
                        st.last_active_at = Instant::now();
                        ShowWindow(hwnd, SW_SHOWNA);
                        st.render();
                    } else {
                        ShowWindow(hwnd, SW_HIDE);
                    }
                }
            } else if ev == WM_RBUTTONUP {
                if let Some(st) = get_state(hwnd) {
                    st.show_tray_menu();
                }
            }
            0
        }
        WM_HOTKEY => {
            if wparam as i32 == HOTKEY_ID {
                if let Some(st) = get_state(hwnd) {
                    if !st.visible || st.user_hidden {
                        st.user_hidden = false;
                        st.visible = true;
                        st.edge_tucked = false;
                        ShowWindow(hwnd, SW_SHOWNA);
                        st.render();
                    } else {
                        st.toggle_expanded();
                    }
                }
            }
            0
        }
        WM_MOUSEMOVE => {
            if let Some(st) = get_state(hwnd) {
                if !st.mouse_in_window {
                    st.mouse_in_window = true;
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut tme);
                    if st.edge_tucked {
                        st.edge_tucked = false;
                        st.last_active_at = Instant::now();
                        st.render();
                    }
                }
                if st.dragging {
                    let mut cur = POINT { x: 0, y: 0 };
                    GetCursorPos(&mut cur);
                    let dx = cur.x - st.drag_start_cursor.x;
                    let dy = cur.y - st.drag_start_cursor.y;
                    if dx.abs() >= 4 || dy.abs() >= 4 {
                        st.drag_moved = true;
                    }
                    st.win_x = st.drag_start_win.x + dx;
                    st.win_y = st.drag_start_win.y + dy;
                    st.render();
                } else {
                    let lx = (lparam & 0xFFFF) as i16 as i32;
                    let ly = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                    let new_hover = st.hitboxes.iter().position(|hb| hb.contains(lx, ly));
                    if new_hover != st.hover_idx {
                        st.hover_idx = new_hover;
                        st.render();
                    }
                }
            }
            0
        }
        WM_MOUSELEAVE => {
            if let Some(st) = get_state(hwnd) {
                st.mouse_in_window = false;
                st.last_active_at = Instant::now();
                if st.hover_idx.is_some() {
                    st.hover_idx = None;
                }
                st.render();
            }
            0
        }
        WM_LBUTTONDOWN => {
            if let Some(st) = get_state(hwnd) {
                let lx = (lparam & 0xFFFF) as i16 as i32;
                let ly = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                let can_drag = !st.expanded || ly < st.px(PANEL_PAD + 44);
                let hit_button = st.expanded && st.hitboxes.iter().any(|hb| hb.contains(lx, ly));
                if can_drag && !hit_button {
                    let mut cur = POINT { x: 0, y: 0 };
                    GetCursorPos(&mut cur);
                    st.dragging = true;
                    st.drag_moved = false;
                    st.drag_start_cursor = cur;
                    st.drag_start_win = POINT {
                        x: st.win_x,
                        y: st.win_y,
                    };
                    SetCapture(hwnd);
                }
            }
            0
        }
        WM_LBUTTONUP => {
            if let Some(st) = get_state(hwnd) {
                let lx = (lparam & 0xFFFF) as i16 as i32;
                let ly = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                if st.dragging {
                    ReleaseCapture();
                    let moved = st.drag_moved;
                    st.dragging = false;
                    st.drag_moved = false;
                    st.last_active_at = Instant::now();
                    if moved {
                        if !st.expanded {
                            st.snap_to_edges();
                        } else {
                            st.config.x = st.win_x;
                            st.config.y = st.win_y;
                            st.config.has_saved_pos = true;
                            let _ = st.config.save();
                        }
                        st.render();
                    } else {
                        st.handle_click(lx, ly);
                    }
                } else {
                    st.handle_click(lx, ly);
                }
            }
            0
        }
        WM_RBUTTONUP => {
            if let Some(st) = get_state(hwnd) {
                st.show_tray_menu();
            }
            0
        }
        WM_MOUSEWHEEL => {
            if let Some(st) = get_state(hwnd) {
                if st.expanded && st.active_tab == Tab::Ports {
                    let delta = ((wparam >> 16) & 0xFFFF) as i16;
                    if delta < 0 {
                        st.scroll_offset += 2;
                    } else if delta > 0 {
                        st.scroll_offset = (st.scroll_offset - 2).max(0);
                    }
                    st.render();
                }
            }
            0
        }
        WM_CLOSE => {
            if let Some(st) = get_state(hwnd) {
                st.request_absolute_stop();
            }
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub fn run_gui(guard: InstanceGuard) -> i32 {
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

        let hinstance = GetModuleHandleW(null());
        let class_name = to_wide_z("DevCapsuleLayeredWndClass");
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: null_mut(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: class_name.as_ptr(),
            hIconSm: null_mut(),
        };
        RegisterClassExW(&wc);

        let config = Config::load();
        let ex_style = WS_EX_LAYERED | WS_EX_TOOLWINDOW | if config.pinned_topmost { WS_EX_TOPMOST } else { 0 };
        let title = to_wide_z("DevCapsule");
        let hwnd = CreateWindowExW(
            ex_style,
            class_name.as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            100,
            80,
            PILL_W + PILL_PAD * 2,
            PILL_H + PILL_PAD * 2,
            null_mut(),
            null_mut(),
            hinstance,
            null(),
        );
        if hwnd.is_null() {
            return GetLastError() as i32;
        }

        let mut state = Box::new(AppState::new(hwnd, config, guard.stop_event));
        SetWindowLongPtrW(hwnd, GWL_USERDATA, (&mut *state as *mut AppState) as isize);

        state.add_tray_icon();
        RegisterHotKey(hwnd, HOTKEY_ID, MOD_ALT | MOD_SHIFT | MOD_NOREPEAT, VK_D as u32);
        SetTimer(hwnd, TIMER_TICK_ID, TIMER_TICK_MS, None);

        state.trigger_heavy_refresh();
        state.render();
        ShowWindow(hwnd, SW_SHOWNA);

        // 主消息循环：同时监听 Win32 消息 + Stop_Event + Summon_Event
        let events = [guard.stop_event, guard.summon_event];
        let mut msg: MSG = zeroed();
        'main_loop: loop {
            let wait = MsgWaitForMultipleObjects(
                events.len() as u32,
                events.as_ptr(),
                0,
                1000,
                QS_ALLINPUT | MWMO_INPUTAVAILABLE,
            );
            if wait == WAIT_OBJECT_0 {
                // Stop_Event：立即零残留退出
                break 'main_loop;
            }
            if wait == WAIT_OBJECT_0 + 1 {
                // Summon_Event：唤起显示
                state.summon();
            }

            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                if msg.message == 0x0012 /* WM_QUIT */ {
                    break 'main_loop;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
                if state.should_exit {
                    break 'main_loop;
                }
            }
        }

        // 零残留收尾：注销热键、删除托盘、销毁窗口、释放图标与 GDI 表面
        KillTimer(hwnd, TIMER_TICK_ID);
        UnregisterHotKey(hwnd, HOTKEY_ID);
        state.remove_tray_icon();
        let tray_icon = state.tray_icon;
        SetWindowLongPtrW(hwnd, GWL_USERDATA, 0);
        DestroyWindow(hwnd);
        if !tray_icon.is_null() {
            DestroyIcon(tray_icon);
        }
        drop(state);
        drop(guard);
    }
    0
}


