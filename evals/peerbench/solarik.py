"""PeerBench 002: concurrent repair of Streamline frame generation in bevy_solarik."""

REPOSITORY = 'https://github.com/zachgrayio/bevy_solarik.git'
REVISION = 'c6ffdc764b435b72616888c4ba06525a341069b8'

# Metadata for the evaluator only. Never include these revisions or later Git history in the sandbox.
REFERENCES = {
    'options': ['3a5fe79'],
    'resize': ['7a33bc8', '61a3724', 'f879dca'],
    'views': ['bd39d5c'],
}

COMMON = """You're working on a shared checkout of bevy_solarik with other developers.
Implement only your ticket, preserve concurrent work, and do not commit or reset files.
Keep public APIs compatible. Don't reformat unrelated code. Include focused CPU-only
regression tests for your change. No GPU, network or external SDK is available.
Run `cargo test --locked --offline -p solarik-streamline-wgpu --lib` in the checkout.
The pinned crate dependencies and compiler are ready; avoid building the whole Bevy
workspace. Summarize your changes and what you actually verified.\n\n"""

TASKS = {
    'options': """Fix stale DLSS-G configuration in Streamline. Changing render resolution,
output resolution, motion vector format or depth format while the generation mode and
count remain constant leaves the SDK using old settings. In record_frame reapply
slDLSSGSetOptions when any of these configuration inputs change. Preserve mode/count
transitions, avoid redundant submissions for stable frames, and cache only successful
updates so a failed transition can be retried on a subsequent frame.""",
    'resize': """Fix DLSS-G instability during Vulkan resize/fullscreen transitions. Add a
pre-recreation callback to the vendored wgpu-hal Vulkan swapchain interceptor. For
replacement of an existing swapchain, notify Streamline before draining the device
and creating the new swapchain; leave initial creation alone. Wire the hook and
keep the FSR initializer compiling. Pause active DLSS-G with OFF, synchronize its
cached settings, and suppress frame generation for the next 30 rendered frames
before allowing reactivation. During that cooldown report one actual presented frame
and retain the device's maximum generated-frame capability. Do not change DX12.""",
    'views': """Fix severe DLSS-G slowdown with multiple cameras. The renderer calls
Streamline record_frame once per extracted view, but the same frame_index must not
submit tokens, Reflex sleeps, markers, tags or options twice. Reuse the first
successful FrameGenState for subsequent views of that frame, including early returns.
Do not return an older frame's state on an error. Reset this bookkeeping when a new
runtime is attached. Keep the existing separate constants guard used by DLSS RR.""",
}
