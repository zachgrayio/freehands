"""One CPython interpreter per notebook. Only the native channel owns host pipes."""

import ast
import os
import sys
import traceback
from types import BuiltinFunctionType, FunctionType, ModuleType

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
        row = min(max(0, (error.lineno or 1) - 1), len(lines) - 1)
        col = max(0, (error.offset or 1) - 1)
        start = sum(len(line.encode()) + 1 for line in lines[:row])
        start += len(lines[row][:col].encode())
        return start, start + len(lines[row][col : col + 1].encode()), error.msg[:1024]
    except (OverflowError, ValueError, RecursionError) as error:
        return 0, 0, str(error)[:1024]
    return None


class Notebook:
    def __init__(self, channel: _freehands.Channel):
        self.initial = prelude.namespace(channel)
        self.module = ModuleType("__main__")
        self.scope = vars(self.module)
        self.scope.update(self.initial)
        self.history: list[tuple[str, dict]] = []
        self.runner = None

    def bindings(self) -> list[tuple[str, str, str]]:
        result = []
        for name, obj in self.scope.items():
            if (
                type(name) is not str
                or name.startswith("_")
                or self.initial.get(name, MISSING) is obj
            ):
                continue
            kind = type(obj)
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
            table = None
            if value is not None:
                print(repr(value))
                if live:
                    table = tables.preview(value, table_path)
            # Save only changed references. In-place restore keeps __globals__
            # pointing to the right dictionary even for older functions.
            undo = {
                k: before.get(k, MISSING)
                for k in before.keys() | self.scope.keys()
                if before.get(k, MISSING) is not self.scope.get(k, MISSING)
            }
            self.history.append(((title or code.split("\n", 1)[0])[:256], undo))
            return table
        except BaseException:
            self.scope.clear()
            self.scope.update(before)
            raise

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


def main() -> None:
    channel = _freehands.Channel()
    null = os.open(os.devnull, os.O_RDWR)
    os.dup2(null, 0)
    os.dup2(null, 1)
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
        table = None
        status = 0
        try:
            os.environ.update(env)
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
            traceback.print_exc(file=stderr)
            if action == "eval":
                print(
                    "Cell failed. Bindings restored; mutations and side effects may persist.",
                    file=stderr,
                )
        finally:
            sys.modules["__main__"] = previous
            sys.stdout, sys.stderr = stdout, stderr
            stdout.flush()
            stderr.flush()
            os.dup2(null, 1)
            os.dup2(null, 2)
            os.chdir(cwd)
            os.environ.clear()
            os.environ.update(baseline)
        return (
            status,
            len(book.history),
            [] if action == "inspect" else book.bindings(),
            table,
        )

    channel.serve(check, execute)


if __name__ == "__main__":
    main()
