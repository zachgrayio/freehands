$ErrorActionPreference = 'Stop'

function Find-Python {
    foreach ($name in @('python3', 'python')) {
        foreach ($cmd in @(Get-Command $name -All -ErrorAction SilentlyContinue)) {
            if ($cmd.Source -and ($cmd.Source -notlike '*\WindowsApps\*')) {
                return @{ Exe = $cmd.Source; Prefix = @() }
            }
        }
    }
    if (Get-Command py -ErrorAction SilentlyContinue) {
        return @{ Exe = 'py'; Prefix = @('-3') }
    }
    if (Get-Command uv -ErrorAction SilentlyContinue) {
        return @{ Exe = 'uv'; Prefix = @('run', '--no-project', 'python') }
    }
    throw 'Python 3 is required to package the OCaml SDK'
}

$py = Find-Python
& $py.Exe @($py.Prefix) code_modes/ocaml/toolchain/sdk.py @args
exit $LASTEXITCODE
