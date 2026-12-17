# Builds for Windows and Linux, all from this computer. The result: dist\
# Uses the tools in .toolchain (Rust, Zig); does not touch the system PATH.
$ErrorActionPreference = 'Stop'
$t = Join-Path $PSScriptRoot '.toolchain'
$env:RUSTUP_HOME = "$t\rustup"
$env:CARGO_HOME = "$t\cargo"
$env:PATH = "$t\cargo\bin;$t\zig;$env:PATH"
Set-Location $PSScriptRoot

# Where the program takes its updates from, if the folder is linked to GitHub.
$remote = if (Test-Path .git) { & git config --get remote.origin.url }
if ("$remote" -match 'github\.com[:/](.+?)(\.git)?$') { $env:PLAINSIGHT_REPO = $Matches[1] }

function Invoke-Checked([string[]]$a) {
    & cargo @a
    if ($LASTEXITCODE) { throw "cargo $($a -join ' ') failed" }
}

Invoke-Checked @('test', '--release', '--locked')
Invoke-Checked @('build', '--release', '--locked')

# glibc 2.28: works on Debian 10+, Ubuntu 20.04+, RHEL 8+
$targets = @{ 'linux-x64' = 'x86_64-unknown-linux-gnu'; 'linux-arm64' = 'aarch64-unknown-linux-gnu' }
foreach ($name in $targets.Keys) {
    Invoke-Checked @('zigbuild', '--release', '--locked', '--target', "$($targets[$name]).2.28")
}

$out = @{ 'windows-x64' = 'target\release' }
foreach ($name in $targets.Keys) { $out[$name] = "target\$($targets[$name])\release" }
foreach ($name in $out.Keys) {
    $d = "dist\$name"
    New-Item -ItemType Directory -Force $d | Out-Null
    $ext = if ($name -like 'windows*') { '.exe' } else { '' }
    foreach ($b in 'plainsight', 'pmon') {
        $to = "$d\$b$ext"
        # A running program cannot be overwritten, but it can be renamed.
        Remove-Item "$to.vechi*" -Force -ErrorAction SilentlyContinue
        if (Test-Path $to) {
            try { Remove-Item $to -Force -ErrorAction Stop }
            catch { Rename-Item $to "$b$ext.vechi$(Get-Date -Format HHmmss)" }
        }
        Copy-Item "$($out[$name])\$b$ext" $to -Force
    }
}
Get-ChildItem dist -Recurse -File | Where-Object { $_.FullName -notlike '*\data\*' } |
    Select-Object @{n = 'File'; e = { $_.FullName.Substring($PSScriptRoot.Length + 1) } },
                  @{n = 'MB'; e = { [math]::Round($_.Length / 1MB, 1) } } | Format-Table -AutoSize
