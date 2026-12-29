# 项目交接

## 当前目标

已完成开源项目 **DevCapsule**（开发者专属 Windows 极速悬浮胶囊与环境仪表盘）的首个可交付版本 `v0.1.0` 开发、单元测试与 Release 编译实测。

## 已完成与验证

- 核心模块：
  - `src/main.rs`：`#![windows_subsystem = "windows"]` 无黑框 GUI + 管道友好 CLI 双模入口。
  - `src/config.rs`：`%LOCALAPPDATA%\DevCapsule\config.json` 原子读写，仅按用户交互保存，零自启注册表写入。
  - `src/instance.rs`：单实例互斥体（`Local\DevCapsule_SingleInstance_v1`）、命名事件（`Local\DevCapsule_Stop_Event_v1` / `Local\DevCapsule_Summon_Event_v1`）、命名文件映射 PID（`Local\DevCapsule_State_v1`，进程退出自动销毁）与 CLI 子命令实现（`--toggle` / `--stop` / `--status` / `--snapshot --json` / `--help` / `--version`）。
  - `src/telemetry.rs`：零子进程 Win32 遥测引擎（CPU/RAM/网卡差分/主显卡/80ms 本地 AI 端点探活/IPv4+IPv6 TCP 监听端口雷达/系统关键进程白名单安全释放/Top 开发进程聚合/磁盘空间与 NTFS Junction ReparsePoint 健康检测）。
  - `src/renderer.rs`：纯 Rust 32-bit Premultiplied ARGB SDF 抗锯齿矢量画布 + GDI 离屏字体掩码着色 + 内存绘制 32×32 托盘图标。
  - `src/ui.rs`：Per-Monitor DPI 感知分层窗口，收起态 Mini Pill（`196×46`）与展开态 4-Tab 仪表盘 HUD（`430×510`），支持拖拽磁吸、贴边耳标自动隐藏、全屏避让、全局热键 `Alt+Shift+D`、滚轮浏览与绝对切断退出。
- 配套文件：`scripts/Install-StartMenu.ps1`、`scripts/Uninstall-StartMenu.ps1`（动态读取开始菜单 Programs 目录，不触碰桌面）、`LICENSE`（MIT / `kiive357q`）、`README.md`、`DECISIONS.md`。
- 测试与实测：
  - `cargo test`：15 passed, 0 failed（零警告）。
  - `cargo build --release`（`opt-level = "z"`, `lto = true`, `codegen-units = 1`, `panic = "abort"`, `strip = true`）：零警告生成 `.cache/antigravity/target/release/dev-capsule.exe`。
  - CLI 实测：`--version` / `--help` / `--status` / `--snapshot --json` 均完整输出合法 UTF-8。
  - 生命周期闭环：`--toggle` 启动 -> `--status`（`running: true`, `autostart_registry_entries: 0`）-> `--toggle` 绝对切断 -> `residue_processes: 0`（无残留进程）。
  - 隐私扫描：无硬编码用户名、无私人路径、无凭据/Token。

## 剩余问题与下一步

- 未执行 `git init` / `git push` / `gh` 与 `Install-StartMenu.ps1`（交由主执行器统一验收后操作）。
- 后续可选增强：如本机安装 NVIDIA 驱动，可按需通过动态加载 `nvml.dll`（零子进程）补充独显显存与利用率读数。
