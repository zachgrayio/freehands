"""PeerBench scenario 001. Give each participant only its own prompt."""

REPOSITORY = 'https://github.com/urllib3/urllib3.git'
REVISION = 'aaab4eccc10c965897540b21e15f11859d0b62e7'  # 2.5.0
TARGET = 'src/urllib3/util/retry.py'

COMMON = """You're working in an urllib3 checkout shared with other developers.
Preserve their changes and existing behavior by default. Add your option to
urllib3.util.Retry without breaking positional callers. Preserve it through
new() and increment(), and allow new() to override or clear it. Do not commit.
Use PYTHONPATH=src to run local checks. No live network or real waits are needed.
"""

TASKS = {
    'cap': """Add retry_after_max (positive seconds, default None for unlimited).
Reject nonpositive limits with ValueError. Cap the result of parse_retry_after
for both integer and HTTP-date headers, so callers and actual waits agree.
Keep existing invalid-header handling. Do not cap exponential backoff.""",
    'sleeper': """Allow callers to supply sleep_func, a callable accepting the
wait duration in seconds. Use it instead of time.sleep for both Retry-After
and exponential backoff, including direct sleep_for_retry calls. None (default)
uses time.sleep at call time. Don't invoke a sleeper for a zero delay.""",
    'observer': """Add on_sleep, an optional callback (default None) invoked
exactly once immediately before each positive wait. Pass the actual duration
in seconds and the source string 'retry-after' or 'backoff' as positional
arguments. Cover direct sleep_for_retry calls as well. Don't notify for zero
or skipped waits. Propagate callback exceptions without sleeping.""",
}
