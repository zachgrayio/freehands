$ErrorActionPreference = 'Stop'

function Find-Python {
    foreach ($name in @('python3', 'python')) {
        foreach ($cmd in @(Get-Command $name -All -ErrorAction SilentlyContinue)) {
            if ($cmd.Source -and ($cmd.Source -notlike '*\WindowsApps\*')) {
                return @($cmd.Source)
            }
        }
    }
    if (Get-Command py -ErrorAction SilentlyContinue) {
        return @('py', '-3')
    }
    if (Get-Command uv -ErrorAction SilentlyContinue) {
        return @('uv', 'run', '--no-project', 'python')
    }
    throw 'Python 3 is required to package the OCaml SDK'
}

$py = Find-Python
$exe = $py[0]
$prefix = if ($py.Length -gt 1) { $py[1..($py.Length - 1)] } else { @() }
& $exe @prefix code_modes/ocaml/toolchain/package_sdk.py @args
exit $LASTEXITCODE
