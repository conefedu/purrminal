#!/usr/bin/env python3
"""Verify an isolated Find capture trace and count captures per publication.

CSV columns are seq,kind,gen,cap,arg. Each file contains one pane/trial's
completed prefix. P opens a Match generation (cap=0, arg=captured UTF-8 byte
length); C records the owned clone (cap=its seq, arg=0); E closes the current
generation (arg=reason; cap=0 except optional matching prepaint capture ID
for GEOMETRY); D records a paint attempt (cap=its originating C, arg=0).
Old captures may be drawn after generation closure and need not draw by EOF.
The driver must check its separate completion/overflow marker before running
this verifier: a header-only complete trace is a valid zero-publication case.
"""
from __future__ import annotations

import argparse
import csv
import io
import json
import re
import sys
from collections import Counter
from dataclasses import dataclass
from typing import TextIO

HEADER = ["seq", "kind", "gen", "cap", "arg"]
END_REASONS = {"REPLACED", "NON_MATCH", "WAKEUP", "GEOMETRY", "DISMISS", "TEARDOWN"}
MAX_ROWS = 256
UINT32 = (1 << 32) - 1


class Invalid(ValueError):
    """Malformed trace or a broken origin/lifecycle invariant."""


def u32(raw: str) -> int:
    if not re.fullmatch(r"0|[1-9][0-9]{0,9}", raw):
        raise Invalid(f"expected canonical unsigned integer, got {raw!r}")
    value = int(raw)
    if value > UINT32:
        raise Invalid(f"integer exceeds u32: {raw}")
    return value


@dataclass
class Publication:
    captures: int = 0


@dataclass
class Capture:
    generation: int
    drawn: bool = False


def verify(stream: TextIO) -> dict:
    reader = csv.reader(stream, strict=True)
    if next(reader, None) != HEADER:
        raise Invalid("missing exact CSV header: " + ",".join(HEADER))
    active: int | None = None
    previous_generation = 0
    pubs: dict[int, Publication] = {}
    caps: dict[int, Capture] = {}
    drawn_after_close = 0
    geometry_before_draw = 0
    geometry_end_of: set[int] = set()
    for seq, row in enumerate(reader, 1):
        try:
            if seq > MAX_ROWS:
                raise Invalid(f"more than {MAX_ROWS} records")
            if len(row) != len(HEADER):
                raise Invalid("expected five columns")
            raw_seq, kind, raw_gen, raw_cap, arg = row
            if u32(raw_seq) != seq:
                raise Invalid("noncontiguous event sequence")
            gen, cap = u32(raw_gen), u32(raw_cap)
            if gen == 0:
                raise Invalid("generation zero is reserved")
            if kind == "P":
                if active is not None or gen <= previous_generation or cap != 0:
                    raise Invalid("publication must open a fresh, increasing generation")
                u32(arg)  # serialized payload can differ from query length
                pubs[gen] = Publication()
                active = previous_generation = gen
            elif kind == "C":
                if gen != active or cap != seq or arg != "0":
                    raise Invalid("clone origin is not the active generation or its own event ID")
                caps[cap] = Capture(gen)
                pubs[gen].captures += 1
            elif kind == "E":
                if gen != active or arg not in END_REASONS:
                    raise Invalid("end must close the active generation with a known reason")
                if cap:
                    origin = caps.get(cap)
                    if arg != "GEOMETRY" or origin is None or origin.generation != gen or origin.drawn:
                        raise Invalid("geometry origin must be an undrawn capture of this generation")
                    geometry_end_of.add(cap)
                active = None
            elif kind == "D":
                origin = caps.get(cap)
                if origin is None or origin.generation != gen or origin.drawn or arg != "0":
                    raise Invalid("draw must point once to the exact original capture/generation")
                origin.drawn = True
                drawn_after_close += int(gen != active)
                geometry_before_draw += int(cap in geometry_end_of)
            else:
                raise Invalid(f"unknown event kind {kind!r}")
        except Invalid as error:
            raise Invalid(f"event {seq}: {error}") from None
    if active is not None:
        raise Invalid(f"trial cutoff did not close generation {active}")
    hist = Counter(p.captures for p in pubs.values())
    return {
        "publications": len(pubs),
        "captures": len(caps),
        "histogram": {n: hist[n] for n in sorted(hist)},
        "draw_attempts": sum(c.drawn for c in caps.values()),
        "undrawn_by_cutoff": sum(not c.drawn for c in caps.values()),
        "draws_after_close": drawn_after_close,
        "geometry_before_draw": geometry_before_draw,
    }


def parse_expected(value: str) -> dict[int, int]:
    result: dict[int, int] = {}
    if not value:
        return result
    for item in value.split(","):
        pair = item.split(":")
        if len(pair) != 2:
            raise Invalid("expected histogram syntax N:count,N:count (empty for no publications)")
        n, count = map(u32, pair)
        if n in result or count == 0:
            raise Invalid("expected histogram must not have repeated or empty buckets")
        result[n] = count
    return result


def trace(*rows: str) -> TextIO:
    return io.StringIO("seq,kind,gen,cap,arg\n" + "\n".join(rows) + ("\n" if rows else ""))


def self_test() -> None:
    clean = verify(trace(
        "1,P,1,0,4", "2,C,1,2,0", "3,D,1,2,0",
        "4,C,1,4,0", "5,E,1,0,REPLACED", "6,P,2,0,256", "7,E,2,0,DISMISS",
    ))
    if clean != {"publications": 2, "captures": 2, "histogram": {0: 1, 2: 1},
                 "draw_attempts": 1, "undrawn_by_cutoff": 1,
                 "draws_after_close": 0, "geometry_before_draw": 0}:
        raise AssertionError(clean)
    geometry = verify(trace(
        "1,P,1,0,4", "2,C,1,2,0", "3,E,1,2,GEOMETRY",
        "4,P,2,0,9", "5,D,1,2,0", "6,C,2,6,0", "7,D,2,6,0", "8,E,2,0,DISMISS",
    ))
    if (geometry["histogram"], geometry["draws_after_close"], geometry["geometry_before_draw"]) != ({1: 2}, 1, 1):
        raise AssertionError(geometry)
    if verify(trace())["histogram"] != {} or parse_expected("0:1,2:1") != clean["histogram"]:
        raise AssertionError("zero-publication and expected histogram control")
    negatives = [
        trace("1,C,1,1,0"),
        trace("1,P,1,0,4", "2,C,2,2,0"),
        trace("1,P,1,0,4", "2,C,1,2,0", "3,E,1,2,GEOMETRY", "4,P,2,0,9", "5,D,2,2,0"),
        trace("1,P,1,0,4", "2,C,1,2,0", "3,D,1,2,0", "4,D,1,2,0"),
        trace("1,P,1,0,4", "2,E,1,1,GEOMETRY"),
        trace("1,P,1,0,4", "2,C,1,2,0", "3,D,1,2,0", "4,E,1,2,GEOMETRY"),
        trace("1,P,1,0,4", "3,E,1,0,DISMISS"),
        trace("1,P,1,0,4"),
    ]
    for bad in negatives:
        try:
            verify(bad)
        except Invalid:
            pass
        else:
            raise AssertionError(f"accepted invalid trace: {bad.getvalue()!r}")
    print(f"PASS: 3 controls plus {len(negatives)} negative traces")


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("path", nargs="?", help="CSV path or - for stdin")
    ap.add_argument("--expect", metavar="N:COUNT,...", help="reject a histogram differing from this")
    ap.add_argument("--self-test", action="store_true")
    args = ap.parse_args()
    if args.self_test:
        if args.path or args.expect is not None:
            ap.error("--self-test does not take a CSV path or expectation")
        self_test()
        return 0
    if args.path is None:
        ap.error("a CSV path or --self-test is required")
    try:
        if args.path == "-":
            report = verify(sys.stdin)
        else:
            with open(args.path, encoding="utf-8", newline="") as file:
                report = verify(file)
        if args.expect is not None:
            expected = parse_expected(args.expect)
            if report["histogram"] != expected:
                raise Invalid(f"histogram mismatch: expected {expected}, got {report['histogram']}")
    except (Invalid, OSError, ValueError, csv.Error) as error:
        print(f"INVALID: {error}", file=sys.stderr)
        return 1
    print(json.dumps(report, separators=(",", ":")))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
