$ErrorActionPreference = "Stop"

# 动态解析当前用户“开始菜单 -> 程序”目录，绝不硬编码用户名
$programsDir = [Environment]::GetFolderPath('Programs')
if ([string]::IsNullOrWhiteSpace($programsDir)) {
    throw "无法解析当前用户开始菜单程序目录。"
}

$menuDir = Join-Path $programsDir "DevCapsule"
if (Test-Path $menuDir) {
    Remove-Item -LiteralPath $menuDir -Recurse -Force
    Write-Host "已移除开始菜单目录：$menuDir"
} else {
    Write-Host "未发现 DevCapsule 开始菜单目录，无需清理。"
}

Write-Host "提示：如需同时清除用户配置，可手动删除 %LOCALAPPDATA%\DevCapsule。"
