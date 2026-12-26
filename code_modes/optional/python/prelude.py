"""Lightweight notebook globals. Never import scientific packages during startup."""

from __future__ import annotations

import collections
import csv
import importlib
import itertools
import json
import math
import os
import re
import statistics
import sys
from collections.abc import Sequence
from functools import cached_property
from pathlib import Path
from types import ModuleType, SimpleNamespace
from typing import NamedTuple

import _freehands as native


class Command(NamedTuple):
    code: int
    stdout: str
    stderr: str


class Captured(NamedTuple):
    code: int
    output: str


class LazyModule:
    def __init__(self, name: str):
        self.name = name

    @cached_property
    def _module(self) -> ModuleType:
        return importlib.import_module(self.name)

    def __getattr__(self, attr: str):
        return getattr(self._module, attr)

    def __dir__(self) -> list[str]:
        return dir(self._module)

    def __repr__(self) -> str:
        if "_module" in vars(self):
            return repr(self._module)
        return f"<lazy module {self.name}>"


def read(path: str | Path) -> str:
    return native.read(os.fspath(path))


def write(path: str | Path, text: str) -> None:
    native.write(os.fspath(path), text)


def read_lines(path: str | Path, start: int = 1, count: int = 30) -> str:
    return native.read_lines(os.fspath(path), start, count)


def read_many(paths: list[str | Path]) -> None:
    if isinstance(paths, str):
        raise TypeError(
            "read_many expects a sequence of paths; use read(path) for one file"
        )
    native.read_many([os.fspath(p) for p in paths])


Args = Sequence[str | Path]


def argv(args: Args) -> list[str]:
    if isinstance(args, str):
        raise TypeError("Pass arguments as a sequence, not a string")
    return [os.fspath(arg) for arg in args]


def namespace(channel: native.Channel, env: native.Env) -> dict:
    def run(program: str | Path, args: Args = ()) -> Command:
        return Command(*native.run(os.fspath(program), argv(args), env))

    def parallel(commands: Sequence[Args]) -> None:
        native.parallel([argv(cmd) for cmd in commands], env)

    def parallel_capture(commands: Sequence[Args]) -> list[Captured]:
        results = native.parallel_capture([argv(cmd) for cmd in commands], env)
        return [Captured(*item) for item in results]

    def spawn(program: str | Path, args: Args = (), timeout_s: int = 120) -> int:
        return channel.spawn(os.fspath(program), argv(args), timeout_s)

    def wait(id: int) -> Captured:
        return Captured(*channel.wait(id))

    fh = SimpleNamespace(
        read=read,
        write=write,
        read_lines=read_lines,
        read_many=read_many,
        count_matches=native.count_matches,
        replace_once=native.replace_once,
        run=run,
        parallel=parallel,
        parallel_capture=parallel_capture,
        spawn=spawn,
        poll=channel.poll,
        wait=wait,
        cancel=channel.cancel,
    )
    return dict(
        __name__="__main__",
        fh=fh,
        **vars(fh),
        np=LazyModule("numpy"),
        pl=LazyModule("polars"),
        Path=Path,
        json=json,
        csv=csv,
        math=math,
        statistics=statistics,
        re=re,
        itertools=itertools,
        collections=collections,
        Counter=collections.Counter,
        defaultdict=collections.defaultdict,
        os=os,
        sys=sys,
    )
