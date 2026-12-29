param(
    [string]$ExePath = ""
)

$ErrorActionPreference = "Stop"

# 动态解析当前用户“开始菜单 -> 程序”目录，绝不硬编码用户名，绝不触碰桌面
$programsDir = [Environment]::GetFolderPath('Programs')
if ([string]::IsNullOrWhiteSpace($programsDir)) {
    throw "无法解析当前用户开始菜单程序目录。"
}

if ([string]::IsNullOrWhiteSpace($ExePath)) {
    $scriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
    $projectRoot = Split-Path -Parent $scriptDir
    $candidates = @(
        (Join-Path $projectRoot "dist\dev-capsule.exe"),
        (Join-Path $projectRoot ".cache\antigravity\target\release\dev-capsule.exe"),
        (Join-Path $projectRoot "target\release\dev-capsule.exe"),
        (Join-Path $projectRoot "dev-capsule.exe")
    )
    foreach ($c in $candidates) {
        if (Test-Path $c) {
            $ExePath = (Resolve-Path $c).Path
            break
        }
    }
}

if ([string]::IsNullOrWhiteSpace($ExePath) -or -not (Test-Path $ExePath)) {
    throw "未找到 dev-capsule.exe，请先执行 cargo build --release 或通过 -ExePath 指定路径。"
}

$menuDir = Join-Path $programsDir "DevCapsule"
New-Item -ItemType Directory -Force -Path $menuDir | Out-Null

$workDir = Split-Path -Parent $ExePath
$wsh = New-Object -ComObject WScript.Shell

$toggleLnk = Join-Path $menuDir "DevCapsule 开启与关闭切换.lnk"
$sc1 = $wsh.CreateShortcut($toggleLnk)
$sc1.TargetPath = $ExePath
$sc1.Arguments = "--toggle"
$sc1.WorkingDirectory = $workDir
$sc1.Description = "切换 DevCapsule 悬浮胶囊（运行中零残留退出，未运行则无窗拉起）"
$sc1.Save()

$stopLnk = Join-Path $menuDir "DevCapsule 绝对切断.lnk"
$sc2 = $wsh.CreateShortcut($stopLnk)
$sc2.TargetPath = $ExePath
$sc2.Arguments = "--stop"
$sc2.WorkingDirectory = $workDir
$sc2.Description = "发送绝对切断信号并验证 DevCapsule 零进程残留退出"
$sc2.Save()

Write-Host "已创建开始菜单快捷方式（未触碰桌面，未写入自启注册表）："
Write-Host "  - $toggleLnk"
Write-Host "  - $stopLnk"
