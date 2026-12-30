# Third-party notices

Third-party code, headers, libraries and other materials retain their own
copyrights and license terms. The Freehands project license does not replace
those terms. Keep the applicable notices with redistributed copies.

See the [Blood notebook notices](code_modes/blood/NOTICES.md) for Blood and Unicode data.

See the [C++ notebook notices](code_modes/cpp/NOTICES.md) for LLVM, Clang and the bundled platform SDK.

See [JavaScript provider notices](code_modes/javascript/NOTICES.md) for V8, rusty_v8 and Oxc.

See [SQL provider notices](code_modes/sql/NOTICES.md) for DuckDB, Unicode data and bundled components.

For the native GUI see [desktop GUI notices](gui/NOTICES.md) for ZGUI themes and bundled fonts.

See [embedded OCaml component notices](code_modes/ocaml/NOTICES.md) for the notebook runtime and libraries.

The SELF prompt (`src/agent/request/prompt.txt`) and Bash description guidance
(`code_modes/bash/prompt.txt`) are from [Microsoft Freehand v0.1.5](https://github.com/microsoft/freehand/tree/v0.1.5/src/freehand)
(`prompt.md` and `runtime/agent.py`), under the Microsoft MIT license below.

The SELF context compaction policy, estimation, planning, and summary prompts
in `src/session/compaction*` are adapted from [Microsoft Freehand](https://github.com/microsoft/freehand)
(`src/freehand/runtime/compaction.py`, revision `e1ba24d`), itself adapted from
[pi-mono](https://github.com/badlogic/pi-mono) (coding-agent compaction and AI overflow utilities).
Both works are distributed under the following license:

```text
MIT License

Copyright (c) Microsoft Corporation.
Copyright (c) 2026 Earendil Inc.

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## Python native extension

The optional Python provider includes [PyO3](https://github.com/PyO3/pyo3) under the MIT license. CPython, NumPy and Polars are downloaded separately at install time.

```text
Copyright (c) 2023-present PyO3 Project and Contributors.  https://github.com/PyO3

Permission is hereby granted, free of charge, to any
person obtaining a copy of this software and associated
documentation files (the "Software"), to deal in the
Software without restriction, including without
limitation the rights to use, copy, modify, merge,
publish, distribute, sublicense, and/or sell copies of
the Software, and to permit persons to whom the Software
is furnished to do so, subject to the following
conditions:

The above copyright notice and this permission notice
shall be included in all copies or substantial portions
of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF
ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED
TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A
PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT
SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY
CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION
OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR
IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
DEALINGS IN THE SOFTWARE.
```

## rust-latex-parser

Freehands uses [rust-latex-parser](https://github.com/William-Selna/Rust-LaTeX-Parser) for Unicode math.

```text
MIT License

Copyright (c) 2026 William-Selna

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```
