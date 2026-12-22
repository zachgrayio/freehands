# The Windows agent runs the generated commands in cmd.exe from the checkout.
$ErrorActionPreference = 'Stop'
$asset = 'https://github.com/bazelbuild/bazelisk/releases/download/v1.31.0/bazelisk-windows-amd64.exe'
Invoke-WebRequest -UseBasicParsing -Uri $asset -OutFile bazel.exe
if ((Get-FileHash bazel.exe).Hash -ne '19ec714cfaae7bffbf9379c4f19cf7f7b22fce7f2573950f6815cb0da977e398') {
    throw 'Bazelisk checksum mismatch'
}

# Agents that only recognize .bat hooks need the same secret setup as Unix.
if (!(Test-Path .bazelrc.buildbuddy)) {
    $git = (Get-Command git.exe).Source
    $bash = Join-Path (Split-Path (Split-Path $git)) 'bin\bash.exe'
    & $bash .buildkite/hooks/pre-command
    exit $LASTEXITCODE
}
