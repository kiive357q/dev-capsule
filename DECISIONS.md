# 架构与技术决策记录 (ADR)

| 日期 | 决策事项 | 原因 (Why) | 放弃方案 |
| :--- | :--- | :--- | :--- |
| 2026-12-29 | 使用纯 Rust + `windows-sys` + `UpdateLayeredWindow` + 软件 SDF 渲染器 | 零注入、零服务、零 COM/WebView2 风险，完全兼容本机 GNU (`x86_64-pc-windows-gnu`) 工具链，单文件体积极小且可毫秒级零残留退出 | Tauri / Electron / WebView2 / `explorer.exe` DLL 注入 |
| 2026-12-29 | 使用命名文件映射 `Local\DevCapsule_State_v1` 存储实例 PID | 进程退出后内核自动回收，真正实现零磁盘 `.pid` 残留 | 写入磁盘 `runtime.pid` 文件 |
| 2026-12-29 | `#![windows_subsystem = "windows"]` + 管道优先 stdout 双模输出 | 无参启动零黑框闪烁，同时 `--snapshot --json` / `--status` 等 CLI 命令可直接被 PowerShell 管道完整捕获 UTF-8 | 默认 Console 子系统（双击闪黑框） |
| 2026-12-29 | `MsgWaitForMultipleObjects` 监听 `Stop_Event` / `Summon_Event` | 实现绝对切断控制器，30ms 内完成热键注销、托盘删除、窗口销毁与句柄释放 | 外部 `taskkill /F` 强杀 |
| 2026-12-29 | 重型遥测（端口、端点探活、磁盘、Junction）在后台线程异步采集 | 保证 UI 线程 100% 流畅无卡顿，绝不因 TCP 超时或磁盘枚举冻结交互 | 在 `WM_TIMER` 同步阻塞采集 |
| 2026-12-29 | 端口释放强制校验受保护系统进程白名单 | 防止误杀系统核心进程或自身导致桌面异常 | 无保护直接 `TerminateProcess` |
