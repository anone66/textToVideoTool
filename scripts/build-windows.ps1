$ErrorActionPreference = "Stop"

$RootDir = Split-Path -Parent $PSScriptRoot
Set-Location $RootDir

Write-Host "==> 运行核心 Rust 测试..."
cargo test -- --nocapture

Write-Host "==> 构建 Web 前端..."
Push-Location web
try {
    npm ci
    npm run build
} finally {
    Pop-Location
}

Write-Host "==> 构建 Tauri v2 Windows 10/11 NSIS 安装包与可执行文件..."
if (Get-Command cargo-tauri -ErrorAction SilentlyContinue) {
    cargo tauri build --bundles nsis
} else {
    npx --yes @tauri-apps/cli@2 build --bundles nsis
}

$conf = Get-Content "src-tauri/tauri.conf.json" -Raw | ConvertFrom-Json
$version = $conf.version

if (Test-Path "dist") { Remove-Item -Recurse -Force "dist" }
$portableDir = "dist/NovelVoice"
New-Item -ItemType Directory -Force -Path "$portableDir/data/bgm" | Out-Null

$exeSrc = "target/release/NovelVoice.exe"
if (-not (Test-Path $exeSrc)) {
    throw "未找到编译产物：$exeSrc"
}
Copy-Item $exeSrc -Destination "$portableDir/NovelVoice.exe" -Force
Copy-Item "resources" -Destination "$portableDir/resources" -Recurse -Force

$zipPath = "dist/NovelVoice-win64-portable.zip"
Compress-Archive -Path $portableDir -DestinationPath $zipPath -CompressionLevel Optimal
$zipHash = (Get-FileHash -Path $zipPath -Algorithm SHA256).Hash.ToLower()
"$zipHash  NovelVoice-win64-portable.zip" | Out-File -FilePath "$zipPath.sha256" -Encoding ascii -NoNewline

$nsisFile = Get-ChildItem -Path "target/release/bundle/nsis" -Filter "*_${version}_*-setup.exe" -ErrorAction SilentlyContinue |
    Sort-Object LastWriteTime -Descending |
    Select-Object -First 1
if (-not $nsisFile) {
    $nsisFile = Get-ChildItem -Path "target/release/bundle/nsis" -Filter "*-setup.exe" -ErrorAction SilentlyContinue |
        Sort-Object LastWriteTime -Descending |
        Select-Object -First 1
}
if (-not $nsisFile) {
    throw "未在 target/release/bundle/nsis 找到 NSIS 安装包"
}
$setupName = "NovelVoice-Studio-$version-win64-setup.exe"
$setupPath = "dist/$setupName"
Copy-Item $nsisFile.FullName -Destination $setupPath -Force
$setupHash = (Get-FileHash -Path $setupPath -Algorithm SHA256).Hash.ToLower()
"$setupHash  $setupName" | Out-File -FilePath "$setupPath.sha256" -Encoding ascii -NoNewline

Write-Host "便携包就绪：$zipPath (SHA-256: $zipHash)"
Write-Host "安装包就绪：$setupPath (SHA-256: $setupHash)"
