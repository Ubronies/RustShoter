# Сцены для картинок README: снимает scene.html через Edge в %TEMP%\rustshoter-shots.
$out = Join-Path $env:TEMP 'rustshoter-shots'
New-Item -ItemType Directory -Force $out | Out-Null
$edge = "${env:ProgramFiles(x86)}\Microsoft\Edge\Application\msedge.exe", "$env:ProgramFiles\Microsoft\Edge\Application\msedge.exe" | Where-Object { Test-Path $_ } | Select-Object -First 1
$url = ([Uri](Join-Path $PSScriptRoot 'scene.html')).AbsoluteUri
foreach ($n in 'order', 'map') {
    $png = Join-Path $out "scene-$n.png"
    Remove-Item $png -ErrorAction Ignore
    & $edge --headless=new --disable-gpu --hide-scrollbars --force-device-scale-factor=2 "--user-data-dir=$out\edge-$n" --window-size=980,640 "--screenshot=$png" "$url#$n" 2>$null
    # Edge отвечает раньше, чем дописывает файл
    foreach ($i in 1..50) { if (Test-Path $png) { break }; Start-Sleep -Milliseconds 200 }
}
