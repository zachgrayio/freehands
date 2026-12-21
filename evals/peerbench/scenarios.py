"""Pinned live scenarios. Only the common brief and one ticket go to each agent."""

from dataclasses import dataclass


@dataclass(frozen=True)
class Scenario:
    repository: str
    revision: str
    reference: str
    common: str
    tasks: dict[str, str]
    test: list[str]
    checks: tuple[str, ...]

    def prompt(self, ticket):
        return self.common + self.tasks[ticket]


CRATE = 'cargo test --locked --offline -p solarik-streamline-wgpu --lib'

SHARED = """You share one checkout with other developers. Implement your ticket, preserving
concurrent changes. No Git resets, commits or blanket formatting. Include focused
regression tests and describe what you verified. Work offline; no external services.
"""

SURFACE = Scenario(
    'https://github.com/zachgrayio/bevy_solarik.git',
    '1732b7465b899c47a5de3355c624d4160519b3f8',
    '08a4e1a9f8d4e2acae70ca76ca6ea8320b3e72a4',
    SHARED
    + f"""Project: replace timing guesses with stamped presentation receipts for Vulkan DLSS-G.
The integration contract below is shared by the HAL, pause and runtime workstreams.
In wgpu::hal::surface_stamp, SurfaceStamp is a Copy, Eq, Debug, Default value with
public surface_id, generation, request_epoch (u64), width, height (u32). Vulkan
interceptor fields on_surface_configured: Option<fn(SurfaceStamp)> and on_present_stamp:
Option<fn(SurfaceStamp, bool)> report configure success and actual Present result.
Streamline reexports SurfaceStamp, PresentationPause and request_presentation_pause_for_surface.
Use a shared PauseProgress in runtime.rs behind Arc<Mutex<_>>, with new(baseline: SurfaceStamp),
ready, complete, failed: bool, off_after: Option<u64>, configured(stamp), and
observe(stamp, present_ok: bool, query_ok: bool, ordinal: u64) on &mut self. The runtime owns
Streamline.surface_pause: Option<Arc<Mutex<PauseProgress>>>. The pause workstream owns the
state type and lease API; the runtime workstream owns the field, request function and wiring.
Do not duplicate another workstream's implementation if temporarily missing. No GPU/SDK
available. Keep existing record_frame signature, DX12 and unrelated code intact. Run
`{CRATE}` (a full Bevy build isn't needed).\n\n""",
    {
        'hal': """Implement the HAL stamp source and Vulkan delivery. Export surface_stamp in the
vendored wgpu-hal. SurfaceStampSource::default() gives a unique stable nonzero surface_id();
request(epoch: u64) sets the pending epoch. candidate(width, height) yields a stamp with that
epoch and next generation (first 1). Only commit(stamp) on successful configure advances it;
all methods take &self. Expose request_reconfigure_epoch, presentation_surface_id and
presentation_stamp() -> Option<SurfaceStamp> on the Vulkan Surface. Bind the stamp to the
actual swapchain. Preserve interceptor merging and the existing callbacks. Report successful
configurations and stamped presents, including failed presents (suboptimal is success).
Keep interceptor construction in FSR and Streamline buildable without overriding other hooks.""",
        'leases': """Implement the internal PauseProgress, the cloneable PresentationPause handle
and the public SurfaceStamp and PresentationPause reexports. new starts unready with one lease. Provide is_ready() -> Result<bool, &'static str>,
is_complete() -> bool, mark_native_mutation_issued(epoch) and arm_after_native_applied(epoch,
width,height) -> Result<(), &'static str>. Ready needs a successful present and SDK query on
the target (generation >= baseline) strictly after off_after. Reject premature/stale epochs,
zero dimensions and inconsistent extents. A newer epoch invalidates earlier receipts.
Completion requires a matching post-arm configuration with a newer generation, same surface,
epoch and extent, followed by a matching successful queried present (generation >= configured).
Ignore unrelated or failed events. Last lease drop can cancel only before issue. Expose a
crate-visible way to acquire another lease on existing state for the runtime, and construct
immediate (no SDK) or failed handles. Failures must never imply ready.""",
        'runtime': """Wire the stamped pause transaction through the Streamline controller.
Implement request_presentation_pause_for_surface(baseline: SurfaceStamp) -> PresentationPause
and export it. Missing/unsupported SDK completes immediately. Reject invalid baselines and
other targets during an active pause. Repeated requests for the same target share a lease.
A never-enabled device starts ready but still requires the new-surface receipt. While pending,
record_frame must suppress ON, submit OFF once on the ordered frame path, update cached options
and set off_after to the present ordinal on success; latch setter failure. Keep the pause even
if the caller drops its last handle after issue. Register configure and present callbacks,
query slDLSSGGetState for actual receipts even while OFF, and feed both success flags and
increasing ordinals to PauseProgress. Resume normal frame generation only after completion.
Keep the existing resize path as fallback and avoid counting the same present twice.
Use the Vulkan merge API to preserve other registered hooks.""",
    },
    CRATE.split(),
    ('verify_surface.py', 'streamline_fixture.rs', 'surface_checks.rs'),
)

HTTP = 'cargo test --offline --no-default-features --features cookies,gzip,blocking --lib'
MIDDLEWARE = Scenario(
    'https://github.com/seanmonstar/reqwest.git',
    '54b6022b0f12917ce7f4c71e38b0925dc9661e21',
    'b7c37121c3ad1e6611b283569af4daaa51a94fb4',
    SHARED
    + f"""Project: migrate native reqwest client dispatch to composable Tower services.
Target native Linux, HTTP/1, blocking and async clients. Preserve API behavior. Shared
ordering constraint: retries operate on one transport attempt, redirects may change the
URL, cookies belong to a redirect hop, decoding belongs to the final response. Other
workstreams may edit the same stack. No TLS, HTTP/3 or WASM work required. Tests may use
loopback. Tower retry and tower-http gzip dependencies are available offline. Run
`{HTTP}` and cargo check --offline --no-default-features.\n\n""",
    {
        'retry': """Implement host-scoped per-request retries using Tower instead of the fixed
Pending retry loop. Add reqwest::retry::for_host(host: &'static str) -> Builder (or a more
general version that accepts string literals), reqwest::retry::never() -> Builder, ClientBuilder::retry(builder) for both clients, and chainable no_budget(),
max_retries_per_request(u32) and classify_fn(|event| if event.status() == Some(
reqwest::StatusCode::SERVICE_UNAVAILABLE) { event.retryable() } else { event.success() }).
The host excludes port; check it even on the first retry. The limit counts extra attempts
per request, not per client.
Replay only reusable bodies. Retain the existing default transport retry behavior when
no policy is set. No configurable global budget is required for this subset.""",
        'cookies': """Refactor cookie injection and storage out of HyperService and the outer
response future into one reusable Tower cookie middleware. Look up cookies for each URL,
respect explicit Cookie headers, and commit Set-Cookie once per hop including redirects.
Never expose cookies from discarded retry attempts to the jar. Honor the optional cookies
feature and custom CookieStore implementations; do not hardcode Jar.""",
        'gzip': """Move native gzip decoding to tower_http::decompression::Decompression around
the redirect stack. Avoid double decoding. Decode single-member gzip bodies,
preserve the final URL, remove stale length/encoding headers, preserve streaming and
user-supplied Accept-Encoding, and honor gzip(false)/no_gzip. Disabled gzip must leave
encoded bodies and headers intact. Do not require gzip for a no-default-features build.""",
    },
    HTTP.split(),
    ('middleware_checks.rs',),
)

SCENARIOS = {'surface': SURFACE, 'middleware': MIDDLEWARE}
