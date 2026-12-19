param([switch]$Check)

# Use Git for Windows, never the WSL bash.exe alias on PATH.
$ErrorActionPreference = 'Stop'
$bash = Get-Command git.exe -CommandType Application | ForEach-Object {
    Join-Path (Split-Path (Split-Path $_.Source)) 'bin\bash.exe'
} | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
if (!$bash) { throw 'Git for Windows Bash not found' }
# Buildkite can pass uppercase environment keys. Windows ignores case, but
# msvs-detect under Cygwin calls printenv 'ProgramFiles(x86)' to find vswhere.
foreach ($name in 'ProgramFiles(x86)', 'COMSPEC') {
    if ($name -cnotin [Environment]::GetEnvironmentVariables().Keys) {
        Write-Host "Normalizing $name for Cygwin"
    }
    $value = [Environment]::GetEnvironmentVariable($name)
    if (!$value) { throw "Missing $name" }
    [Environment]::SetEnvironmentVariable($name, $null)
    [Environment]::SetEnvironmentVariable($name, $value)
}
# Let opam discover MSVC itself. In a preloaded developer environment it
# skips recording the MSVC paths, leaving Cygwin's link ahead of link.exe.
if ($Check) {
    & $bash tools/ci/native-check.sh
} else {
    & $bash tools/ci/native-toolchain.sh
}
exit $LASTEXITCODE
