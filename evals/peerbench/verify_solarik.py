"""Instrument and test a disposable copy inside a network-isolated Linux container."""

import hashlib
import re
import subprocess
from pathlib import Path


def instrument(root):
    runtime = root / 'crates/streamline-wgpu/src/runtime.rs'
    source = runtime.read_text()
    # Use the candidate's own defaults, including any newly introduced cache fields.
    match = re.search(r'let (?:mut )?sl = Streamline \{.*?\n    \};', source, re.DOTALL)
    if not match:
        raise RuntimeError('Unsupported device initializer; inspect before grading')
    fixture = Path(__file__).with_name('streamline_fixture.rs').read_text()
    fixture = fixture.replace('// INSERT_DEVICE_INITIALIZER', match.group())
    hal = root / 'vendor/wgpu-hal/src/vulkan/mod.rs'
    text = hal.read_text()
    # Invoke the actual registered hooks. Expose only the getter in the grading copy.
    getter = 'pub(crate) fn swapchain_interceptor()'
    if getter not in text:
        raise RuntimeError('Unsupported Vulkan getter; inspect before grading')
    hal.write_text(text.replace(getter, 'pub fn swapchain_interceptor()'))
    surface = Path(__file__).with_name('surface_checks.rs')
    if surface.exists():
        cases = surface.read_text()
        fixture = fixture.replace('None, // OPTIONAL_QUERY', 'Some(cases::query),')
        # 08a4e1a also added a barrier encoder and requires raw Vulkan texture
        # formats. Only this exact historical control needs mock format metadata;
        # never rewrite an agent's record_frame implementation.
        reference = '517eeaf229f6695c52aa57993898b6cbaceb92dc60f3641ad4a9b67655e8e64f'
        if hashlib.sha256(source.encode()).hexdigest() == reference:
            source = source.replace(
                '.map(|h| h.raw_format().as_raw() as u32)',
                '.map(|h| h.raw_format().as_raw() as u32).or(Some(1))',
            )
            fixture = fixture.replace(
                '// OPTIONAL_BARRIER_ENCODER', '&mut d.create_command_encoder(&Default::default()),'
            )
    else:
        cases = Path(__file__).with_name('solarik_checks.rs').read_text()
        fields = re.findall(r'pub (\w+): Option<fn\(\)>', text)
        extra = set(fields) - {'on_present_start', 'on_present_end'}
        if not extra:
            callback = 'panic!("No pre-recreation callback registered");'
        elif len(extra) == 1:
            (field,) = extra
            callback = f'(wgpu::hal::vulkan::swapchain_interceptor().{field}.unwrap())();'
        else:
            raise RuntimeError(f'Ambiguous Vulkan interceptor fields: {extra}')
        cases = cases.replace('// INSERT_REGISTERED_CALLBACK', callback)
    checks = fixture.replace('// INSERT_CHECKS_MODULE', 'mod cases {\n' + cases + '\n}')
    runtime.write_text(source + '\n' + checks)


if __name__ == '__main__':
    if Path.cwd() != Path('/tmp/peerbench-work'):
        raise SystemExit('Use solarik_pilot grade in a disposable container')
    instrument(Path.cwd())
    result = subprocess.run(
        [
            'cargo',
            'test',
            '--locked',
            '--offline',
            '-p',
            'solarik-streamline-wgpu',
            '--lib',
            '--features',
            'wgpu/noop',
            'peerbench::',
            '--',
            '--test-threads=1',
        ],
        check=False,
        stdout=subprocess.PIPE,
        text=True,
        timeout=600,
    )
    print(result.stdout)
    if result.returncode:
        raise SystemExit(result.returncode)
    if 'test result: ok. 4 passed;' not in result.stdout:
        raise SystemExit('Expected all four behavioral checks to run')
