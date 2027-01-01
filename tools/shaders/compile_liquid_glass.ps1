# 编译 Mini Card 液态玻璃 HLSL → 嵌入用字节码（.cso）。
# 只在开发/更新 shader 时运行一次；产物随源码提交，运行时用 include_bytes! 读入，
# 不依赖本机 SDK fxc 路径（生产方案 §4.5：Shader 离线/构建期编译嵌入）。
#
# 用法（仓库根）：
#   pwsh -File tools/shaders/compile_liquid_glass.ps1
# 可用 FXC 环境变量指定 fxc.exe 路径。

param(
    [string]$Fxc = $env:FXC
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$src = Join-Path $root 'native\minicard-shell\src\liquid'
$out = Join-Path $src 'compiled'
if (-not $Fxc) {
    $candidates = Get-ChildItem 'C:\Program Files (x86)\Windows Kits\10\bin\*\x64\fxc.exe' -ErrorAction SilentlyContinue |
        Sort-Object FullName -Descending
    if (-not $candidates) { throw '找不到 fxc.exe，请安装 Windows SDK 或设置 FXC 环境变量' }
    $Fxc = $candidates[0].FullName
}
if (-not (Test-Path $Fxc)) { throw "fxc 不存在：$Fxc" }
New-Item -ItemType Directory -Force -Path $out | Out-Null

function Invoke-Fxc([string[]]$Arguments) {
    Write-Host "[fxc] $Fxc $($Arguments -join ' ')"
    & $Fxc /nologo @Arguments
    if ($LASTEXITCODE -ne 0) { throw "fxc 失败（退出码 $LASTEXITCODE）" }
}

Invoke-Fxc @('/T', 'vs_5_0', '/E', 'main', '/O3', '/Fo', (Join-Path $out 'fullscreen_vs.cso'), (Join-Path $src 'fullscreen_vs.hlsl'))
Invoke-Fxc @('/T', 'ps_5_0', '/E', 'main', '/O3', '/D', 'LIQUID_BLUR_DECODE=1', '/Fo', (Join-Path $out 'blur_ps_decode.cso'), (Join-Path $src 'blur_ps.hlsl'))
Invoke-Fxc @('/T', 'ps_5_0', '/E', 'main', '/O3', '/Fo', (Join-Path $out 'blur_ps_linear.cso'), (Join-Path $src 'blur_ps.hlsl'))
Invoke-Fxc @('/T', 'ps_5_0', '/E', 'main', '/O3', '/Fo', (Join-Path $out 'probe_ps.cso'), (Join-Path $src 'probe_ps.hlsl'))
Invoke-Fxc @('/T', 'ps_5_0', '/E', 'main', '/O3', '/Fo', (Join-Path $out 'surface_ps_rgba.cso'), (Join-Path $src 'surface_ps.hlsl'))
Invoke-Fxc @('/T', 'ps_5_0', '/E', 'main', '/O3', '/D', 'LIQUID_OUTPUT_BGRA=1', '/Fo', (Join-Path $out 'surface_ps_bgra.cso'), (Join-Path $src 'surface_ps.hlsl'))

Get-ChildItem $out | Select-Object Name, Length | Format-Table -AutoSize
