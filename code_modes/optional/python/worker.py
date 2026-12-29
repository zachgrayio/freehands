"""One CPython interpreter per notebook. Only the native channel owns host pipes."""

import ast
import io
import os
import sys
import traceback
from contextlib import closing, nullcontext, suppress
from types import BuiltinFunctionType, FunctionType, ModuleType

# A Windows service or Bazel action can omit PROCESSOR_ARCHITECTURE and
# deny WMI. CPython then reports an empty platform.machine(), so Polars
# mistakes every CPU flag for an unknown one. Supply the interpreter's ABI
# as the missing fallback, not a list of features: Polars still runs CPUID.
if sys.platform == "win32" and not os.environ.get("PROCESSOR_ARCHITECTURE"):
    import sysconfig

    if sysconfig.get_platform() == "win-amd64":
        os.environ["PROCESSOR_ARCHITECTURE"] = "AMD64"

# -I excludes the workspace, the user site and even this trusted plugin directory.
sys.path.insert(0, os.path.dirname(__file__))
import _freehands
import prelude
import tables

FLAGS = ast.PyCF_ALLOW_TOP_LEVEL_AWAIT
MISSING = object()


def check(code: str) -> tuple[int, int, str] | None:
    try:
        compile(code, "<draft>", "exec", FLAGS, dont_inherit=True)
    except SyntaxError as error:
        # CPython reports 1-based character offsets; v1 uses UTF-8 byte offsets.
        lines = code.split("\n")

        def position(line: int, offset: int) -> int:
            row = min(max(0, line - 1), len(lines) - 1)
            start = sum(len(text.encode()) + 1 for text in lines[:row])
            return start + len(lines[row][: max(0, offset - 1)].encode())

        line, col = error.lineno or 1, max(1, error.offset or 1)
        start = position(line, col)
        end = position(error.end_lineno or line, error.end_offset or col)
        if end <= start:
            end = position(line, col + 1)
        return start, end, error.msg[:1024]
    except (OverflowError, ValueError, RecursionError) as error:
        return 0, 0, str(error)[:1024]
    return None


class Notebook:
    def __init__(self, channel: _freehands.Channel):
        self.env: _freehands.Env = []
        self.initial = prelude.namespace(channel, self.env)
        self.module = ModuleType("__main__")
        self.scope = vars(self.module)
        self.scope.update(self.initial)
        self.history: list[tuple[str, dict]] = []
        self.runner = None

    def close(self) -> None:
        if self.runner is not None:
            self.runner.close()

    def bindings(self) -> list[tuple[str, str, str]]:
        result = []
        for name, obj in self.scope.items():
            if (
                type(name) is not str
                or name.startswith("_")
                or self.initial.get(name, MISSING) is obj
            ):
                continue
            kind = ModuleType if type(obj) is prelude.LazyModule else type(obj)
            group = "Values"
            if kind is ModuleType:
                group = "Modules"
            elif kind is FunctionType or kind is BuiltinFunctionType:
                group = "Functions"
            elif issubclass(kind, type):
                group = "Types"
            # Neither repr nor a custom metaclass should run during a snapshot.
            detail = type.__dict__["__name__"].__get__(kind)
            result.append((group, name[:160], detail[:160]))
            if len(result) == 512:
                break
        return result

    def evaluate(
        self, code: str, title: str, table_path: str | None, live: bool
    ) -> str | None:
        if len(self.history) >= 2048:
            raise RuntimeError("History full; pop cells or reset the notebook")
        filename = f"<cell {len(self.history) + 1}>"
        tree = ast.parse(code, filename)
        if tree.body and isinstance(last := tree.body[-1], ast.Expr):
            # Compile the entire cell together (including future imports and await).
            # This temporary name cannot collide with a Python identifier.
            tree.body[-1] = ast.copy_location(
                ast.Assign([ast.Name("$result", ast.Store())], last.value), last
            )
            ast.fix_missing_locations(tree)
        compiled = compile(tree, filename, "exec", FLAGS, dont_inherit=True)
        before = self.scope.copy()
        try:
            coroutine = eval(compiled, self.scope)
            if coroutine is not None:
                import asyncio

                if self.runner is None:
                    self.runner = asyncio.Runner()
                self.runner.run(coroutine)
            value = self.scope.pop("$result", None)
            # Save only changed references. In-place restore keeps __globals__
            # pointing to the right dictionary even for older functions.
            undo = {
                k: before.get(k, MISSING)
                for k in before.keys() | self.scope.keys()
                if before.get(k, MISSING) is not self.scope.get(k, MISSING)
            }
            self.history.append(((title or code.split("\n", 1)[0])[:256], undo))
        except BaseException:
            self.scope.clear()
            self.scope.update(before)
            raise

        # Rendering is best effort, not part of the binding transaction. In
        # particular a user's __repr__ or __str__ can raise arbitrary errors.
        if value is not None:
            try:
                print(repr(value))
            except Exception:  # noqa: BLE001 - arbitrary user __repr__
                report_error()
            if live:
                try:
                    return tables.preview(value, table_path)
                except Exception:  # noqa: BLE001 - preview is optional
                    report_error()
        return None

    def pop(self) -> None:
        if not self.history:
            raise RuntimeError("Notebook is empty")
        title, undo = self.history.pop()
        for key, old in undo.items():
            if old is MISSING:
                self.scope.pop(key, None)
            else:
                self.scope[key] = old
        print(f"Popped: {title}. Mutations and external effects are unchanged.")


def set_changed(values: dict[str, str]) -> None:
    # Native libraries can have long-lived threads reading the process
    # environment. Never clear/repopulate it between cells.
    for key, value in values.items():
        if os.environ.get(key) != value:
            os.environ[key] = value


def stream(fd: int) -> io.TextIOWrapper:
    # Closing a cell's stream must not close the worker's descriptor. Keep
    # Python writes unbuffered and use the same LF convention as Rust.
    return io.TextIOWrapper(
        io.FileIO(fd, "w", closefd=False),
        encoding="utf-8",
        errors="backslashreplace",
        newline="\n",
        write_through=True,
    )


def report_error(message: str | None = None) -> None:
    # Use the same LF/UTF-8 settings as cell stderr, even if user code closed
    # or reconfigured it. Closing this wrapper flushes but leaves fd 2 open.
    with stream(2) as errors:
        traceback.print_exc(file=errors)
        if message:
            print(message, file=errors)


def main() -> None:
    channel = _freehands.Channel()
    live = Notebook(channel)

    def execute(
        action: str,
        code: str,
        title: str,
        output: str,
        env: list[tuple[str, str]],
        table_path: str | None,
    ):
        book = Notebook(channel) if action == "inspect" else live
        cwd, baseline = os.getcwd(), os.environ.copy()
        # Class annotations and pickle look names up through the defining module.
        previous = sys.modules["__main__"]
        sys.modules["__main__"] = book.module
        stdout, stderr = sys.stdout, sys.stderr
        # Include native extensions, os.write and inherited child output.
        with open(output, "wb") as out:
            os.dup2(out.fileno(), 1)
            os.dup2(out.fileno(), 2)
        # Retain both wrappers if the cell rewraps their underlying buffers.
        cell_streams = stream(1), stream(2)
        sys.stdout, sys.stderr = cell_streams
        depth = len(book.history)
        table = None
        status = 0
        try:
            book.env[:] = env
            set_changed(dict(env))
            with closing(book) if action == "inspect" else nullcontext():
                if action == "stack":
                    for i, (label, _) in enumerate(book.history, 1):
                        print(f"#{i} {label}")
                    print(f"{len(book.history)} cells")
                elif action == "pop":
                    book.pop()
                else:
                    table = book.evaluate(code, title, table_path, action == "eval")
        except BaseException:  # noqa: BLE001 - SystemExit is a cell failure too.
            status = 1
            message = None
            if action == "eval":
                if len(book.history) > depth:
                    message = "Display interrupted. Cell bindings were saved."
                else:
                    message = "Cell failed. Bindings restored; mutations and side effects may persist."
            report_error(message)
        finally:
            for current in (sys.stdout, sys.stderr, *cell_streams):
                # Cells may have closed, replaced, or wrapped these streams.
                with suppress(BaseException):
                    current.flush()
            sys.stdout, sys.stderr = stdout, stderr
            os.dup2(null.fileno(), 1)
            os.dup2(original_stderr.fileno(), 2)
            sys.modules["__main__"] = previous
            book.env.clear()
            os.chdir(cwd)
            for key in os.environ.keys() - baseline.keys():
                del os.environ[key]
            set_changed(baseline)
        return (
            status,
            len(book.history),
            [] if action == "inspect" else book.bindings(),
            table,
        )

    with (
        open(os.devnull, "r+b") as null,
        os.fdopen(os.dup(2), "wb") as original_stderr,
        closing(live),
    ):
        os.dup2(null.fileno(), 0)
        os.dup2(null.fileno(), 1)
        channel.serve(check, execute)


if __name__ == "__main__":
    main()
