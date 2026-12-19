# Use Git for Windows, never the WSL bash.exe alias on PATH.
$ErrorActionPreference = 'Stop'
$bash = Get-Command git.exe -CommandType Application | ForEach-Object {
    Join-Path (Split-Path (Split-Path $_.Source)) 'bin\bash.exe'
} | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
if (!$bash) { throw 'Git for Windows Bash not found' }
# rustc can find link.exe itself, but opam's conf-msvc64 also needs the
# x64 compiler, assembler, include paths, import libraries and SDK tools.
$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
$vcvars = & $vswhere -all -prerelease -products '*' -find VC\Auxiliary\Build\vcvars64.bat |
    Select-Object -First 1
if (!$vcvars) { throw 'Install the Visual Studio x64 C++ build tools and Windows SDK' }
cmd.exe /d /c "call `"$vcvars`" && where cl && where ml64 && where rc && where mt && `"$bash`" tools/ci/native-toolchain.sh"
exit $LASTEXITCODE
