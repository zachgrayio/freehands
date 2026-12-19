# Use Git for Windows, never the WSL bash.exe alias on PATH.
$ErrorActionPreference = 'Stop'
$bash = Get-Command git.exe -CommandType Application | ForEach-Object {
    Join-Path (Split-Path (Split-Path $_.Source)) 'bin\bash.exe'
} | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
if (!$bash) { throw 'Git for Windows Bash not found' }
& $bash tools/ci/native-toolchain.sh
exit $LASTEXITCODE
