(native => {
  'use strict'
  // The worker drives only microtasks; it has no platform event loop.
  delete globalThis.WebAssembly
  delete globalThis.SharedArrayBuffer
  delete Atomics.waitAsync
  // Direct eval builds the next lexical environment. Don't let an incidental
  // assignment to globalThis.eval break all future cells.
  Object.defineProperty(globalThis, 'eval', { value: eval, writable: false, configurable: false })

  // Inspect own data properties, not toJSON or getters. Keep automatic output
  // small even for cycles and deeply nested containers.
  const quote = JSON.stringify
  const descriptor = Object.getOwnPropertyDescriptor
  function display(value) {
    if (typeof value === 'string') return value
    const seen = new Set()
    let left = 256
    function visit(v, depth) {
      if (--left < 0) return '…'
      if (typeof v === 'string') return quote(v.length > 2048 ? v.slice(0, 2048) + '…' : v)
      if (Object.is(v, -0)) return '-0'
      if (typeof v === 'bigint') return `${v}n`
      if (typeof v === 'function') return '[Function]'
      if (v === null || typeof v !== 'object') return String(v)
      if (depth === 6) return '…'
      if (seen.has(v)) return '[Circular]'
      seen.add(v)
      try {
        const parts = []
        const show = item => visit(item, depth + 1)
        if (v instanceof Map || v instanceof Set) {
          const map = v instanceof Map
          for (const item of map ? Map.prototype.entries.call(v) : Set.prototype.values.call(v)) {
            if (left <= 0) { parts.push('…'); break }
            parts.push(map ? `${show(item[0])} => ${show(item[1])}` : show(item))
          }
          return (map ? 'Map' : 'Set') + ' {' + parts.join(', ') + '}'
        }
        if (v instanceof Date) return Date.prototype.toISOString.call(v)
        if (v instanceof RegExp) return RegExp.prototype.toString.call(v)
        if (v instanceof Error) return 'Error: ' + show(descriptor(v, 'message')?.value)
        if (v instanceof Promise) return '[Promise]'
        const array = Array.isArray(v)
        for (const key in v) {
          if (parts.length >= 256 || left <= 0) { parts.push('…'); break }
          const property = descriptor(v, key)
          if (!property) continue
          const text = 'value' in property ? show(property.value) : '[Accessor]'
          parts.push(array ? text : quote(key.slice(0, 256)) + ':' + text)
        }
        return array ? '[' + parts.join(',') + ']' : '{' + parts.join(',') + '}'
      } finally {
        seen.delete(v)
      }
    }
    try { return visit(value, 0) } catch { return '[Unprintable]' }
  }
  const print = (...values) => native('print', values.map(display).join(' '))
  // Keep the native prelude available after a cell shadows a helper name.
  const prelude = Object.freeze({
    print, console: { log: print, error: print, warn: print, info: print, debug: print },
    read: path => native('read', path),
    read_lines: (path, start, count) => native('read_lines', path, start, count),
    read_many: paths => native('read_many', paths),
    parallel: commands => native('parallel', commands),
    parallel_capture: commands => native('parallel_capture', commands),
    write: (path, text) => native('write', path, text),
    count_matches: (text, pattern) => native('count_matches', text, pattern),
    replace_once: (text, pattern, replacement) => native('replace_once', text, pattern, replacement),
    run: (program, args = []) => native('run', program, args),
    spawn: (program, args = [], timeout = 120) => native('spawn', program, args, timeout),
    poll: id => native('poll', id),
    wait: id => native('wait', id),
    cancel: id => native('cancel', id),
  })
  Object.assign(globalThis, prelude, { prelude })
  return print
})
