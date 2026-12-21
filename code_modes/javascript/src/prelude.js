(native => {
  'use strict'
  // The worker drives only microtasks; it has no platform event loop.
  delete globalThis.WebAssembly
  delete globalThis.SharedArrayBuffer
  delete Atomics.waitAsync
  // Direct eval builds the next lexical environment. Don't let an incidental
  // assignment to globalThis.eval break all future cells.
  Object.defineProperty(globalThis, 'eval', { value: eval, writable: false, configurable: false })

  // Consume the source before entering user code. The arrow passed to layer
  // retains only its defining cell's lexical environment, not the call frame.
  let source
  Object.defineProperties(eval, {
    layer: { value: evaluate => code => { source = code; return evaluate() } },
    takeSource: { value: () => { const code = source; source = undefined; return code } },
  })

  // Inspect own data properties, not toJSON or getters. Keep automatic output
  // small even for cycles and deeply nested containers.
  // Capture intrinsics before the first cell can replace globals or methods.
  const quote = JSON.stringify
  const { getOwnPropertyDescriptor: descriptor, getPrototypeOf, keys, is } = Object
  const { isArray } = Array
  const { isNaN } = Number
  const { Set: Seen, Map: Maps, Date: Dates, RegExp: Regex, Error: Errors,
          Promise: Promises, String: str } = globalThis
  const bind = method => Function.prototype.call.bind(method)
  const has = bind(Set.prototype.has), add = bind(Set.prototype.add), remove = bind(Set.prototype.delete)
  const entries = bind(Map.prototype.entries), values = bind(Set.prototype.values)
  const time = bind(Date.prototype.getTime), iso = bind(Date.prototype.toISOString)
  const regex = bind(RegExp.prototype.toString), slice = bind(String.prototype.slice)
  const push = bind(Array.prototype.push), join = bind(Array.prototype.join)

  function errorText(error) {
    let name, message
    for (let p = error, i = 0; p && i < 16; p = getPrototypeOf(p), i++) {
      name ??= descriptor(p, 'name')?.value
      message ??= descriptor(p, 'message')?.value
    }
    if (typeof name !== 'string') name = 'Error'
    return typeof message === 'string' && message ? `${name}: ${message}` : name
  }

  function display(value) {
    if (typeof value === 'string') return value
    const seen = new Seen()
    let left = 256
    function visit(v, depth) {
      if (--left < 0) return '…'
      if (typeof v === 'string') return quote(v.length > 2048 ? slice(v, 0, 2048) + '…' : v)
      if (is(v, -0)) return '-0'
      if (typeof v === 'bigint') return `${v}n`
      if (typeof v === 'function') return '[Function]'
      if (v === null || typeof v !== 'object') return str(v)
      if (depth === 6) return '…'
      if (has(seen, v)) return '[Circular]'
      add(seen, v)
      try {
        const parts = []
        const show = item => visit(item, depth + 1)
        if (v instanceof Maps || v instanceof Seen) {
          const map = v instanceof Maps
          for (const item of map ? entries(v) : values(v)) {
            if (left <= 0) { push(parts, '…'); break }
            push(parts, map ? `${show(item[0])} => ${show(item[1])}` : show(item))
          }
          return (map ? 'Map' : 'Set') + ' {' + join(parts, ', ') + '}'
        }
        if (v instanceof Dates) return isNaN(time(v)) ? 'Invalid Date' : iso(v)
        if (v instanceof Regex) return regex(v)
        if (v instanceof Errors) return errorText(v)
        if (v instanceof Promises) return '[Promise]'
        const array = isArray(v)
        const names = array ? null : keys(v)
        const count = array ? v.length : names.length
        for (let i = 0; i < count; i++) {
          if (i >= 256 || left <= 0) { push(parts, '…'); break }
          const key = array ? i : names[i]
          const property = descriptor(v, key)
          const text = !property ? '<empty>' : 'value' in property ? show(property.value) : '[Accessor]'
          push(parts, array ? text : quote(slice(key, 0, 256)) + ':' + text)
        }
        return array ? '[' + join(parts, ',') + ']' : '{' + join(parts, ',') + '}'
      } catch {
        // A spoofed prototype or revoked proxy only spoils its own entry.
        return '[Unprintable]'
      } finally {
        remove(seen, v)
      }
    }
    return visit(value, 0)
  }
  const print = (...args) => {
    for (let i = 0; i < args.length; i++) args[i] = display(args[i])
    native('print', join(args, ' '))
  }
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
