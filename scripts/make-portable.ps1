# Build the green package: unpack and run, models and Python runtime included.
#
# Outputs (under dist\, already gitignored):
#   dist\ouuutput-<ver>-win64\          folder form
#   dist\ouuutput-<ver>-win64.zip       the same folder zipped
#
# Prerequisites (run once):
#   powershell -ExecutionPolicy Bypass -File scripts\fetch-models.ps1     # models
#   powershell -ExecutionPolicy Bypass -File scripts\fetch-runtime.ps1   # python runtime
#
# Usage:
#   powershell -ExecutionPolicy Bypass -File scripts\make-portable.ps1
#   powershell -ExecutionPolicy Bypass -File scripts\make-portable.ps1 -Overwrite
#
# Gate on core + delivery tests, build the requested workspace, and use
# that build's own artifact. A stale target from another toolchain is not a release.
#
# Version always derives from Cargo.toml; never hardcode it here to avoid drift.
# Keep this file pure ASCII (see build.bat header for the reason).

param(
    [string]$Version = "",      # empty = derive from Cargo.toml
    [switch]$Overwrite,
    [switch]$PublishR2,
    # See THIRD_PARTY_NOTICES.md for model attributions and licenses.
    [string[]]$AsrModels = @("sherpa-onnx-x-asr-160ms-streaming-zipformer-transducer-zh-en-int8-2026-06-05"),
    [string]$PunctModel = "sherpa-onnx-punct-ct-transformer-zh-en-vocab272727-2024-04-12-int8"
)

$ErrorActionPreference = "Stop"
$Root   = Split-Path -Parent $PSScriptRoot
Set-Location $Root

# ---------------------------------------------------------------- version ----
$Cargo = Get-Content (Join-Path $Root "Cargo.toml") -Raw
$m = [regex]::Match($Cargo, '(?m)^version\s*=\s*"([^"]+)"')
if (-not $m.Success) { throw "Cannot find workspace version in Cargo.toml" }
$CargoVersion = $m.Groups[1].Value
if ([string]::IsNullOrWhiteSpace($Version)) { $Version = $CargoVersion }
elseif ($CargoVersion -ne $Version) { throw "Version mismatch: Cargo.toml=$CargoVersion, -Version=$Version" }
Write-Host "[pack] version = $Version (from Cargo.toml)"

$CargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
if ((Test-Path $CargoBin) -and ($env:PATH -notlike "*$CargoBin*")) { $env:PATH = "$CargoBin;$env:PATH" }

# ---------------------------------------------------------------- tests -------
# Gate the package on the unit tests. Run it HERE, before the layout block below
# deletes or rewrites anything under dist\, so a failing gate leaves the previous
# package (folder and zip) untouched.
Write-Host "[pack] testing core and delivery"
& cargo test --locked --release -p ouuutput-core -p ouuutput-cli
if ($LASTEXITCODE -ne 0) { throw "cargo test failed - refusing to package" }

Write-Host "[pack] building workspace"
$build = & cargo build --locked --release --workspace --message-format=json-render-diagnostics
if ($LASTEXITCODE -ne 0) { throw "cargo build failed - refusing to package" }
$bins = @($build | ForEach-Object { ConvertFrom-Json -InputObject $_ } |
    Where-Object { $_.reason -eq "compiler-artifact" -and $_.target.name -eq "ouuutput" -and $_.executable } |
    ForEach-Object { $_.executable })
if ($bins.Count -ne 1 -or -not (Test-Path -LiteralPath $bins[0] -PathType Leaf)) {
    throw "Expected exactly one ouuutput executable from cargo"
}
$Exe = $bins[0]

# ---------------------------------------------------------------- layout -----
$Dist = Join-Path $Root "dist\ouuutput-$Version-win64"
$Zip  = Join-Path $Root "dist\ouuutput-$Version-win64.zip"
if ($Version -notmatch '^[0-9]+\.[0-9]+\.[0-9]+(?:[-+][A-Za-z0-9.-]+)?$') { throw "Unsafe version" }
if (-not $Overwrite -and ((Test-Path $Dist) -or (Test-Path $Zip))) {
    throw "Dist or zip exists (pass -Overwrite)"
}
if (Test-Path -LiteralPath $Dist) {
    if ((Get-Item -LiteralPath $Dist).Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "Unexpected link" }
    Remove-Item -LiteralPath $Dist -Recurse -Force
}
New-Item -ItemType Directory -Force $Dist | Out-Null

# ---------------------------------------------------------------- exe --------
Write-Host "[pack] binary = $Exe"
Copy-Item $Exe (Join-Path $Dist "ouuutput.exe")

# ---------------------------------------------------------------- docs -------
foreach ($f in @("LICENSE", "THIRD_PARTY_NOTICES.md", "ouuutput.conf.example")) {
    $src = Join-Path $Root $f
    if (Test-Path $src) { Copy-Item $src $Dist }
    else { Write-Warning "missing $f" }
}

# ---------------------------------------------------------------- tools ------
# All runtime modules and data files imported by the sidecar plus the caret-context probe.
$Tools = Join-Path $Dist "tools"
New-Item -ItemType Directory -Force $Tools | Out-Null
foreach ($f in @("asr_sidecar.py", "auto_learn.py", "ctx_probe.py", "itn.py", "pinyin_8105.txt", "pinyin_fuzzy.py", "polish.py", "repair.py", "semantic_rewrite.py", "textfix.py", "xasr_vocab.py")) {
    $src = Join-Path $Root "tools\$f"
    if (Test-Path $src) { Copy-Item $src $Tools }
    else { throw "missing required tools\$f" }
}

# ---------------------------------------------------------------- models -----
# Copy only the files a model needs: *.onnx / tokens.* / config / bpe (hotwords need bpe).
# Test files (test_onnx.py, test.py, test_wavs) are never shipped.
$Models = Join-Path $Dist "models"
New-Item -ItemType Directory -Force $Models | Out-Null

function Copy-Model([string]$Name) {
    $src = Join-Path $Root "models\$Name"
    $dst = Join-Path $Dist "models\$Name"
    if (-not (Test-Path $src)) { throw "Missing model dir: $src (run scripts\fetch-models.ps1)" }
    New-Item -ItemType Directory -Force $dst | Out-Null
    Get-ChildItem $src -File | ForEach-Object {
        $keep = ($_.Extension -eq ".onnx") -or
                ($_.Name -in @("tokens.txt", "tokens.json", "config.yaml", "bpe.model", "bpe.vocab"))
        if ($keep) { Copy-Item $_.FullName $dst -Force }
    }
    foreach ($tokenFile in @("tokens.txt", "tokens.json")) {
        if ((Test-Path (Join-Path $src $tokenFile)) -and -not (Test-Path (Join-Path $dst $tokenFile))) {
            throw "Incomplete model: missing $tokenFile in $Name"
        }
    }
    Get-ChildItem $dst -File | ForEach-Object {
        Write-Host ("[pack]   {0,-14} {1,8:N1} MB" -f $Name, "")
    } | Out-Null
    $sz = (Get-ChildItem $dst -Recurse -File | Measure-Object -Property Length -Sum).Sum
    Write-Host ("[pack] model {0} = {1:N1} MB" -f $Name, ($sz / 1MB))
}

foreach ($a in $AsrModels)  { Copy-Model $a }
if ($PunctModel)           { Copy-Model $PunctModel }

# ---------------------------------------------------------------- runtime ----
# Embeddable Python plus an unpacked site-packages. Without it the green package is unusable.
$PyHome = Get-ChildItem (Join-Path $Root ".runtime-src") -Directory -Filter "python-*-embed-amd64" |
          Select-Object -First 1
if (-not $PyHome) { throw "embedded python not found. Run: scripts\fetch-runtime.ps1" }
$Wh = Join-Path $Root ".runtime-src\wheels"
if (-not (Test-Path $Wh) -or -not (Get-ChildItem $Wh -Filter "*.whl")) {
    throw "wheels not found. Run: scripts\fetch-runtime.ps1"
}

$Rt = Join-Path $Dist "runtime"
Copy-Item $PyHome.FullName $Rt -Recurse -Force

# The embeddable python312._pth disables site by default; enable it so site-packages imports work.
$PyDll = Get-ChildItem $Rt -Filter "python3*.dll" |
         Where-Object { $_.Name -match "^python3\d+\.dll$" } |
         Select-Object -First 1
if (-not $PyDll) { throw "python3xx.dll not found in runtime - packaging is broken" }
$LibTag = [regex]::Match($PyDll.Name, "^(python3\d+)").Groups[1].Value
$Site   = Join-Path $Rt "Lib\site-packages"
New-Item -ItemType Directory -Force $Site | Out-Null
$Pth = Join-Path $Rt "$LibTag._pth"
Set-Content -Path $Pth -Value "$LibTag.zip", ".", "Lib\site-packages", "import site" -Encoding ASCII
Write-Host "[pack] wrote $LibTag._pth -> $Site"

# A wheel is a zip: unpack it into site-packages; no pip install needed.
Add-Type -AssemblyName System.IO.Compression.FileSystem
$unpackRoot = Join-Path $Root (".runtime-src\_unzip-" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $unpackRoot | Out-Null
try {
foreach ($w in (Get-ChildItem $Wh -Filter "*.whl" | Sort-Object Name)) {
    $tmp = Join-Path $unpackRoot $w.BaseName
    [System.IO.Compression.ZipFile]::ExtractToDirectory($w.FullName, $tmp)
    # Flatten wheel contents; .data dirs only carry packaging metadata we skip.
    Get-ChildItem $tmp | ForEach-Object {
        if ($_.PSIsContainer) {
            if ($_.Name -like "*.data") { continue }
            Copy-Item $_.FullName $Site -Recurse -Force
        } else { Copy-Item $_.FullName $Site -Force }
    }
    Write-Host ("[pack] wheel -> site-packages: {0}" -f $w.Name)
}
} finally {
    Remove-Item -LiteralPath $unpackRoot -Recurse -Force -ErrorAction SilentlyContinue
}

foreach ($a in $AsrModels) {
    & (Join-Path $Rt "python.exe") -B (Join-Path $Tools "xasr_vocab.py") (Join-Path $Models $a)
    if ($LASTEXITCODE -ne 0) { throw "BPE vocabulary export failed - refusing to package" }
}

Write-Host "[pack] checking the text contract with the bundled runtime"
& (Join-Path $Rt "python.exe") -B (Join-Path $Root "tools\test_text_contract.py")
if ($LASTEXITCODE -ne 0) { throw "text contract failed - refusing to package" }

$fixture = Join-Path $Root "models\sherpa-onnx-x-asr-160ms-streaming-zipformer-transducer-zh-en-int8-2026-06-05\test_wavs\2.wav"
if ((Test-Path $fixture) -and ($AsrModels -like "*x-asr-160ms*2026-06-05")) {
    & (Join-Path $Rt "python.exe") -X utf8 -B (Join-Path $Root "tools\test_xasr_hints.py") --package $Dist
    if ($LASTEXITCODE -ne 0) { throw "native hotword scores failed - refusing to package" }
}

# Nothing that only exists after a run belongs in the package.
Get-ChildItem $Dist -Recurse -Directory -Filter "__pycache__" -ErrorAction SilentlyContinue |
    Remove-Item -Recurse -Force

# ---------------------------------------------------------------- launchers --
# The green package differs from the source tree: the exe sits at the package root,
# so these launchers set OUUUTPUT_PYTHON to the bundled interpreter and never touch the system Python.
# Always normalize to Windows CRLF + pure ASCII: make-portable.ps1 itself uses LF per .gitattributes,
# and cmd.exe breaks on LF-only .bat files (especially around goto/labels and multi-line blocks).
function Write-AsciiCrLf([string]$Path, [string]$Text) {
    $crlf = ($Text -replace "`r?`n", "`r`n").TrimEnd("`r", "`n") + "`r`n"
    [System.IO.File]::WriteAllText($Path, $crlf, [System.Text.Encoding]::ASCII)
}

$L1 = Join-Path $Dist "start.bat"
$L2 = Join-Path $Dist "run.bat"

Write-AsciiCrLf $L1 @"
@echo off
setlocal EnableExtensions
REM  ouuutput - local voice input method. Double-click to start.
REM  console-hiding trick: see start.bat in the source repo for the long
REM  version. Do not "simplify" this - start /b + ouuutput FreeConsole is what
REM  removes the window.
cd /d "%~dp0"
set "PYTHONIOENCODING=utf-8"
set "PY=%~dp0runtime\python.exe"
if defined OUUUTPUT_PYTHON set "PY=%OUUUTPUT_PYTHON%"
set "PY=%PY:"=%"
if not exist "%PY%" goto :nopython
set "OUUUTPUT_PYTHON=%PY%"
echo.
echo   ouuutput - starting. Tray icon = running.
echo   Quit: right-click the tray icon, then Exit.
echo.
start "" /b "%~dp0ouuutput.exe" run --hide-console
endlocal
exit /b 0

:nopython
echo.
echo   [ouuutput] bundled python not found: %PY%
echo   [ouuutput] re-download the package, or set OUUUTPUT_PYTHON to your own python 3.11+.
echo.
pause
endlocal
exit /b 1
"@

Write-AsciiCrLf $L2 @"
@echo off
setlocal EnableExtensions
REM  run.bat - foreground runner with arguments passed through.
REM  Run with no arguments to start in the foreground, or pass --help / devices / config.
cd /d "%~dp0"
set "PYTHONIOENCODING=utf-8"
set "PY=%~dp0runtime\python.exe"
if defined OUUUTPUT_PYTHON set "PY=%OUUUTPUT_PYTHON%"
set "PY=%PY:"=%"
if not exist "%PY%" goto :nopython
set "OUUUTPUT_PYTHON=%PY%"
"%~dp0ouuutput.exe" %*
set "RC=%ERRORLEVEL%"
endlocal & exit /b %RC%

:nopython
echo   [ouuutput] bundled python not found: %PY%
echo   [ouuutput] set OUUUTPUT_PYTHON to your own python 3.11+ and retry.
endlocal
exit /b 1
"@

# ---------------------------------------------------------------- README -----
Write-AsciiCrLf (Join-Path $Dist "README.txt") @"
ouuutput $Version - local-first Windows voice input (offline by default)

  1. Unzip anywhere. No installer needed.
  2. Double-click ouuutput.exe or start.bat (use run.bat to keep a console window).
  3. Put the caret somewhere that accepts text (Notepad, browser, WeChat...).
  4. Hold Right Ctrl, speak, release. Live revisions appear in the floating HUD
     alongside the halo animation, then deliver in one shot on release.
     (Local revisions highlight in amber; optional cloud rewrites highlight in red
     and apply post-paste async replacement on supported apps via post_rewrite = auto.)
  5. Quit: right-click the tray icon -> Exit.

Custom hotwords: right-click the tray icon and select the visible hotword
button in the main panel. Add one correct term per line (e.g. Claude);
remove a line and save to undo. Plain words are soft hints. Explicit local
correction: cloud -> Claude. Exception: !cloud storage. No blanket replacement
unless the user explicitly enters a correction rule.
Keep personal-words.txt and auto-learned.json private. Old sessions are not training data.

Privacy & optional cloud rewrite:
  ASR and punctuation run 100% locally offline by default. Optional cloud
  semantic rewrite (rewrite_mode = cloud) runs only when explicitly configured
  by the user, and never triggers inside password fields or post_rewrite_private
  apps (no history, clipboard fallback, or corpus is retained there).
  Audio retention is off unless OUUUTPUT_CORPUS=on. Session text logs can
  contain raw and recognized text. Pass --no-log to disable both.

Supported languages:
  Chinese and English (zh-en) only. Other languages (such as Japanese) are not
  supported by the bundled model.

The ASR model (~160 MB) and a private Python runtime are bundled, so nothing
is downloaded on first run and nothing leaves the machine by default.

Models: X-ASR-zh-en 160 ms and FunASR CT-Punc. Model weights
are NOT covered by the application's MIT license - see
THIRD_PARTY_NOTICES.md.

If you prefer your own Python (3.11+) with sherpa-onnx installed, set
OUUUTPUT_PYTHON=C:\path\to\python.exe before starting; the bundled
runtime\ folder is then ignored.

Docs / issues: https://github.com/nakamotosai/ouuutput
"@

# ---------------------------------------------------------------- zip --------
$RelTotal = 0
Get-ChildItem $Dist -Recurse -File | ForEach-Object { $RelTotal += $_.Length }
Write-Host ("[pack] payload = {0:N1} MB" -f ($RelTotal / 1MB))

New-Item -ItemType Directory -Force (Split-Path -Parent $Zip) | Out-Null
if (Test-Path $Zip) { Remove-Item -Force $Zip }
# Do NOT use Compress-Archive or ZipFile.CreateFromDirectory: on Windows they write
# backslash entry names (and CreateFromDirectory drops the top-level folder), which
# makes `unzip` on Linux/macOS choke. Build the entries ourselves, '/' separated.
Add-Type -AssemblyName System.IO.Compression.FileSystem
$ZipArc  = [System.IO.Compression.ZipFile]::Open($Zip, [System.IO.Compression.ZipArchiveMode]::Create)
$BaseDir = Split-Path -Parent $Dist
foreach ($f in (Get-ChildItem $Dist -Recurse -File)) {
    $rel = ($f.FullName.Substring($BaseDir.Length + 1)) -replace '\\', '/'
    [void][System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile(
        $ZipArc, $f.FullName, $rel, [System.IO.Compression.CompressionLevel]::Optimal)
}
$ZipArc.Dispose()
$ZipSize = (Get-Item $Zip).Length
Write-Host ("[pack] zip = {0} ({1:N1} MB)" -f $Zip, ($ZipSize / 1MB))
Write-Host ("[pack] sha256 = {0}" -f (Get-FileHash $Zip -Algorithm SHA256).Hash.ToLower())
if ($PublishR2) {
    Write-Host "[pack] publishing to Cloudflare R2 via scripts\publish-r2.py"
    & python (Join-Path $PSScriptRoot "publish-r2.py") --version $Version --file $Zip
    if ($LASTEXITCODE -ne 0) { throw "publish-r2.py failed ($LASTEXITCODE)" }
} else {
    Write-Host "[pack] Next (formal release -> R2 + GitHub + input.ouuut.com): powershell -ExecutionPolicy Bypass -File scripts\release.ps1 -SkipPack"
}
Write-Host ""
Write-Host "[pack] done."
