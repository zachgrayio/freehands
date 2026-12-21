"""Scripted, composable edits for the offline collision test. Never sent to paid agents."""

from .retry import TARGET

READ = f'module Snapshot = struct let text = read "{TARGET}" end;;'

# Each ticket extends the same constructor and copy operation, plus its own behavior.
CHANGES = {
    'cap': (
        'retry_after_max',
        'float',
        [
            (
                '        self.total = total',
                (
                    '        if retry_after_max is not None and retry_after_max <= 0:\n'
                    '            raise ValueError("retry_after_max must be positive")\n'
                    '        self.total = total'
                ),
            ),
            (
                '        return seconds',
                (
                    '        if self.retry_after_max is not None:\n'
                    '            return min(seconds, self.retry_after_max)\n'
                    '        return seconds'
                ),
            ),
        ],
    ),
    'sleeper': (
        'sleep_func',
        'typing.Callable[[float], None]',
        [
            ('time.sleep(', '(self.sleep_func if self.sleep_func is not None else time.sleep)('),
        ],
    ),
    'observer': (
        'on_sleep',
        'typing.Callable[[float, str], None]',
        [
            (
                '        if retry_after:',
                (
                    '        if retry_after:\n'
                    '            if self.on_sleep is not None:\n'
                    '                self.on_sleep(retry_after, "retry-after")'
                ),
            ),
            (
                '        if backoff <= 0:\n            return',
                (
                    '        if backoff <= 0:\n            return\n'
                    '        if self.on_sleep is not None:\n'
                    '            self.on_sleep(backoff, "backoff")'
                ),
            ),
        ],
    ),
}


def edit(task):
    """Intentionally use the earlier read, not the live file at write time."""
    field, annotation, changes = CHANGES[task]
    additions = [
        ('        backoff_jitter: float = 0.0,', f'        {field}: {annotation} | None = None,'),
        ('        self.backoff_jitter = backoff_jitter', f'        self.{field} = {field}'),
        ('            backoff_jitter=self.backoff_jitter,', f'            {field}=self.{field},'),
    ]
    operations = [(anchor, anchor + '\n' + line) for anchor, line in additions] + changes
    source = 'Snapshot.text'
    for before, after in operations:
        source += (
            f'\n|> Base.String.substr_replace_all ~pattern:{{|{before}|}} ~with_:{{|{after}|}}'
        )
    return f'write "{TARGET}" ({source});;'
