# DevCapsule

开发者专属的 **Windows 极速悬浮胶囊与环境仪表盘** —— 纯 Rust + Win32 Layered Window + SDF 软件抗锯齿矢量渲染。

> **Zero Injection · Zero Service · Zero Driver · Zero Autostart · Zero Residue**  
> Lightweight native Windows floating pill & developer dashboard built with pure Rust, Win32 `UpdateLayeredWindow`, and a custom 32-bit premultiplied ARGB SDF vector renderer.

---

## 为什么选择 DevCapsule？（架构对比）

| 维度 | 传统任务栏改造 / DLL 注入工具 | Electron / WebView2 悬浮窗 | **DevCapsule（本项目）** |
| :--- | :--- | :--- | :--- |
| **系统侵入性** | Hook `explorer.exe` / 注入 DLL | 无注入 | **零注入、零 Hook、独立标准进程** |
| **崩溃风险** | 更新或异常易拖垮桌面/任务栏 | 渲染进程崩溃仅影响自身 | **崩溃完全隔离，绝不影响系统外壳** |
| **常驻服务/驱动** | 常伴随计划任务、服务或内核驱动 | 偶见后台更新进程 | **零服务、零驱动、零自启注册表项** |
| **内存与体积** | 中等 | 80–250 MB RAM / 数十 MB 包体 | **极低常驻内存 / 单文件轻量原生二进制** |
| **绝对切断退出** | 卸载常需重启 `explorer.exe` | 易留多子进程 | **命名事件 `Stop_Event` 毫秒级零残留退出** |
| **渲染方案** | 劫持原生控件 | Chromium / WebView2 COM | **纯 Rust 32-bit ARGB SDF 矢量光栅化 + GDI 字体掩码** |

---

## 核心特性

- **收起态 Mini Pill（`196×46` 逻辑像素）**：
  - 深空曜石黑毛玻璃质感底板、微光边框、柔和阴影与 Per-Monitor DPI 自适应。
  - 左侧动态 CPU 能量环（负载渐变着色），右侧双行实时显示 `RAM xx% · N 端口` 与非回环网卡 `↓ / ↑` 速率，内嵌迷你 CPU 面积折线 Sparkline。
  - 支持左键拖拽与边缘磁吸（`< 18px`）、可选贴边自动半隐藏耳标、全屏前景应用自动隐身避让。
- **展开态仪表盘 HUD（`430×510` 逻辑像素，4 大 Tab）**：
  - **端口雷达**：基于 `GetExtendedTcpTable`（IPv4 + IPv6）实时列出监听端口、进程名、PID 与工作集内存；常见开发端口（`3000, 3001, 4000, 5173, 5432, 6379, 8000, 8080, 11434, 27017` 等）高亮置顶；支持一键安全释放并内置系统关键进程白名单拦截。
  - **算力进程**：CPU 历史折线图、物理内存进度条、主显卡名称、本地 AI/开发端点非阻塞探活（`11434` Ollama、`4000` AIOS Gateway、`3000`、`5173`、`8080`）以及 Top 开发进程（`node.exe`, `python.exe`, `cargo.exe`, `rustc.exe`, `dotnet.exe`, `ollama.exe`, `pwsh.exe`, `code.exe`, `dsh.exe`, `codex.exe`, `git.exe`）聚合统计。
  - **磁盘软链**：固定磁盘容量进度条 + NTFS Junction / 目录符号链接健康检测（通过 `FSCTL_GET_REPARSE_POINT` 解析真实目标，点击直接调用资源管理器定位）。
  - **纯净控制**：零注入/零服务/零自启状态徽章、全局热键 `Alt+Shift+D` 说明、贴边自动隐藏开关、位置重置与醒目红色 **`[⚡ 绝对切断（零残留退出）]`** 按钮。
- **双模 CLI（无黑框 GUI + 管道友好 UTF-8 输出）**：
  - 采用 `#![windows_subsystem = "windows"]`；双击或后台拉起零控制台黑框闪烁。
  - 调用 CLI 子命令时优先写入重定向管道句柄，否则尝试附加父控制台，完美兼容 PowerShell 管道捕获。

---

## CLI 用法

```powershell
# 启动悬浮胶囊（若已运行则通过 Summon_Event 唤起显示）
.\dev-capsule.exe

# 切换运行态（运行中发送 Stop_Event 零残留退出；未运行则无窗拉起）
.\dev-capsule.exe --toggle

# 绝对切断并验证进程快照中零残留
.\dev-capsule.exe --stop

# 查询运行状态、PID、工作集内存与 Run 注册表自启审计
.\dev-capsule.exe --status

# 无界面单次采集完整环境遥测 JSON（CPU 采样间隔 120ms）
.\dev-capsule.exe --snapshot --json

# 帮助与版本
.\dev-capsule.exe --help
.\dev-capsule.exe --version
```

---

## 单实例与绝对切断机制

DevCapsule 使用纯 Windows 内核对象实现零磁盘残留的跨进程协调：

- 互斥体：`Local\DevCapsule_SingleInstance_v1`
- 绝对切断事件：`Local\DevCapsule_Stop_Event_v1`
- 唤起事件：`Local\DevCapsule_Summon_Event_v1`
- 共享内存 PID 状态：`Local\DevCapsule_State_v1`（进程退出即由内核自动销毁，无需 `.pid` 文件）

主线程通过 `MsgWaitForMultipleObjects` 同时监听 Windows 消息队列与上述事件，收到 `Stop_Event` 后立即注销热键、移除托盘图标、销毁窗口与 GDI 句柄并以 `0` 退出。

---

## 可选：开始菜单快捷方式

绝不在桌面创建文件或快捷方式，也不写入注册表自启项。如需在开始菜单“程序”下创建切换与切断入口：

```powershell
# 安装（动态读取当前用户 Programs 目录）
.\scripts\Install-StartMenu.ps1

# 卸载
.\scripts\Uninstall-StartMenu.ps1
```

---

## 构建与测试

使用 GNU 工具链即可编译（无需 MSVC 或 WebView2）：

```powershell
cargo test
cargo build --release
```

发布产物采用 `opt-level = "z"`, `lto = true`, `codegen-units = 1`, `panic = "abort"`, `strip = true` 优化。

---

## 隐私与安全声明

- **不采集、不上传任何遥测数据**：所有系统信息仅在本地内存展示或按用户显式命令输出至 stdout。
- **零注册表自启**：仅在用户主动移动窗口或切换偏好时，原子写入 `%LOCALAPPDATA%\DevCapsule\config.json`。
- **安全端口释放白名单**：严格拒绝终止 `PID <= 4`、自身进程以及 `csrss.exe`、`lsass.exe`、`services.exe`、`svchost.exe`、`wininit.exe`、`winlogon.exe`、`explorer.exe`、`smss.exe`、`system` 等关键系统进程。

---

## 开源协议

基于 [MIT License](./LICENSE) 发布，Copyright (c) 2026 `kiive357q`。
