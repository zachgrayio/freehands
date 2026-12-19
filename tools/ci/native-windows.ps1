# Use Git for Windows, never the WSL bash.exe alias on PATH.
$ErrorActionPreference = 'Stop'
$git = (Get-Command git.exe -CommandType Application).Source
$bash = Join-Path (Split-Path (Split-Path $git)) 'bin\bash.exe'
if (!(Test-Path $bash)) { throw "Git for Windows Bash not found at $bash" }
& $bash tools/ci/native-toolchain.sh
exit $LASTEXITCODE
