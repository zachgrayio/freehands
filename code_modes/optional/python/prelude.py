"""Lightweight notebook globals. Never import scientific packages during startup."""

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
from pathlib import Path
from types import SimpleNamespace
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

    def __getattr__(self, attr: str):
        return getattr(importlib.import_module(self.name), attr)

    def __repr__(self) -> str:
        return f"<lazy module {self.name}>"


def read(path: str | Path) -> str:
    return native.read(os.fspath(path))


def write(path: str | Path, text: str) -> None:
    native.write(os.fspath(path), text)


def read_lines(path: str | Path, start: int = 1, count: int = 30) -> str:
    return native.read_lines(os.fspath(path), start, count)


def read_many(paths: list[str | Path]) -> None:
    native.read_many([os.fspath(p) for p in paths])


def run(program: str, args: list[str]) -> Command:
    return Command(*native.run(program, args))


def parallel_capture(commands: list[list[str]]) -> list[Captured]:
    return [Captured(*item) for item in native.parallel_capture(commands)]


def namespace(channel: native.Channel) -> dict:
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
        parallel=native.parallel,
        parallel_capture=parallel_capture,
        spawn=channel.spawn,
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
