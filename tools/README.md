# 内置工具目录

将 Windows x64 版 `ffmpeg.exe` 放置于此目录（`tools/ffmpeg.exe`），程序在 Windows 11 上运行与打包时会自动优先使用。

由于最新版 `ffmpeg.exe` 约 105 MB（超过 GitHub 单文件 100 MB 限制），默认已在 `.gitignore` 中忽略；GitHub Actions 打包流程会自动下载并内置到便携包中。

在 Windows PowerShell 中如需手动拉取最新版：

```powershell
Invoke-WebRequest -Uri "https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip" -OutFile "ffmpeg.zip"
Expand-Archive -Path "ffmpeg.zip" -DestinationPath "ffmpeg_tmp" -Force
Copy-Item (Get-ChildItem -Path "ffmpeg_tmp" -Recurse -Filter "ffmpeg.exe" | Select-Object -First 1).FullName -Destination "tools\ffmpeg.exe"
Remove-Item -Recurse -Force "ffmpeg.zip", "ffmpeg_tmp"
```
