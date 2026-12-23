#!/usr/bin/env python3
"""
Edgewise out-of-process Sigrok Python protocol decoder host (MIT License).

Speaks versioned NDJSON (protocol v1) over stdin/stdout so third-party / GPL
sigrok protocol decoders run in an isolated child process with zero GPL code
linked into Edgewise's MIT Rust core (`crates/logic-core`).

This file implements a clean-room `sigrokdecode` API v3 compatibility shim in
pure Python over edge-change transition streams extracted by Edgewise.
"""

from __future__ import annotations

import base64
import bisect
import collections
import importlib.util
import json
import os
import struct
import sys
import traceback
import types
from typing import Any

PROTOCOL_VERSION = 1

# Edgewise visual annotation classes (matches crates/logic-core/src/decoders/mod.rs).
ANN_DATA = 0
ANN_ADDRESS = 1
ANN_CONTROL = 2
ANN_ACK = 3
ANN_WARN = 4
ANN_ERROR = 5

# Clean-room sigrokdecode API v3 constants.
OUTPUT_ANN = 10000
OUTPUT_PYTHON = 10001
OUTPUT_BINARY = 10002
OUTPUT_META = 10003
OUTPUT_LOGIC = 10004
SRD_CONF_SAMPLERATE = 20000
SRD_OK = 0
SRD_ERR = -1


class _EndOfStream(BaseException):
    """Internal control-flow signal raised by Decoder.wait() at end of capture.

    Inherits from BaseException (like StopIteration/GeneratorExit) so broad
    `except Exception:` blocks inside decoders cannot accidentally swallow EOF.
    """


class _OutputHandle:
    __slots__ = ("kind", "proto_id", "meta")

    def __init__(self, kind: int, proto_id: Any = None, meta: Any = None):
        self.kind = kind
        self.proto_id = proto_id
        self.meta = meta


class _SignalRunner:
    """Fast transition-jumping signal stream implementing sigrokdecode v3 wait()."""

    def __init__(
        self,
        total_samples: int,
        initial_value: int,
        t_pos: list[int],
        t_val: list[int],
        pin_hw: list[int | None],
    ):
        self.total_samples = max(0, int(total_samples))
        self.init_val = int(initial_value)
        self.t_pos = t_pos
        self.t_val = t_val
        self.num_transitions = len(t_pos)
        self.pin_hw = pin_hw
        self.num_pins = len(pin_hw)
        self.pin_bit = tuple((1 << hw) if hw is not None else 0 for hw in pin_hw)
        used = 0
        for b in self.pin_bit:
            used |= b
        self.used_mask = used
        self._pins_cache: dict[int, tuple[int, ...]] = {}
        self.cur_sample = -1
        self.next_idx = 0
        self.cur_val = self.init_val

    def val_at(self, sample: int) -> int:
        if sample <= 0 or self.num_transitions == 0:
            return self.init_val
        k = bisect.bisect_right(self.t_pos, sample) - 1
        return self.t_val[k] if k >= 0 else self.init_val

    def _val_at_fast(self, sample: int) -> int:
        if sample <= 0 or self.num_transitions == 0:
            return self.init_val
        nxt = self.next_idx
        t_pos = self.t_pos
        n_trans = self.num_transitions
        if sample >= self.cur_sample:
            if nxt >= n_trans or sample < t_pos[nxt]:
                return self.cur_val
            if nxt + 1 >= n_trans or sample < t_pos[nxt + 1]:
                return self.t_val[nxt]
            k = bisect.bisect_right(t_pos, sample, lo=nxt) - 1
            return self.t_val[k] if k >= 0 else self.init_val
        k = bisect.bisect_right(t_pos, sample) - 1
        return self.t_val[k] if k >= 0 else self.init_val

    def pins_from_val(self, v: int) -> tuple[int, ...]:
        key = v & self.used_mask
        cached = self._pins_cache.get(key)
        if cached is not None:
            return cached
        res = tuple(((key >> hw) & 1) if hw is not None else 0xFF for hw in self.pin_hw)
        self._pins_cache[key] = res
        return res

    def _compile_cond(
        self, cond: dict[Any, Any], base_sample: int
    ) -> tuple[bool, int | None, bool, int, int, int, int, int, int]:
        """Compile a single condition dict into bitmasks.

        Returns:
            (possible, skip_target, has_edge, req_high, req_low, req_rise, req_fall, req_edge, req_no_edge)
        """
        skip_target: int | None = None
        if "skip" in cond:
            skip_n = int(cond["skip"])
            if skip_n < 0:
                # libsigrokdecode SRD_TERM_ALWAYS_FALSE for negative skip counts.
                return (False, None, False, 0, 0, 0, 0, 0, 0)
            skip_target = base_sample + skip_n

        req_high = 0
        req_low = 0
        req_rise = 0
        req_fall = 0
        req_edge = 0
        req_no_edge = 0
        has_edge = False
        pin_bit = self.pin_bit
        num_pins = self.num_pins

        for k, op in cond.items():
            if k == "skip":
                continue
            ch = k if type(k) is int else int(k)
            if ch < 0 or ch >= num_pins:
                return (False, skip_target, False, 0, 0, 0, 0, 0, 0)
            bit = pin_bit[ch]
            if bit == 0:
                # Unassigned optional channel: never matches any pin condition (including 'l').
                return (False, skip_target, False, 0, 0, 0, 0, 0, 0)
            if op is None:
                continue
            op_s = op if type(op) is str else str(op)
            if not op_s:
                continue
            c0 = op_s[0].lower()
            if c0 == "h" or c0 == "1":
                req_high |= bit
            elif c0 == "l" or c0 == "0":
                req_low |= bit
            elif c0 == "r":
                req_rise |= bit
                has_edge = True
            elif c0 == "f":
                req_fall |= bit
                has_edge = True
            elif c0 == "e":
                req_edge |= bit
                has_edge = True
            elif c0 == "n":
                req_no_edge |= bit
            else:
                return (False, skip_target, False, 0, 0, 0, 0, 0, 0)

        # Contradictory requirements on the same bit can never match.
        if (req_high & req_low) or (req_rise & req_fall) or (req_rise & req_low) or (req_fall & req_high):
            return (False, skip_target, False, 0, 0, 0, 0, 0, 0)
        if req_no_edge & (req_rise | req_fall | req_edge):
            return (False, skip_target, False, 0, 0, 0, 0, 0, 0)

        return (True, skip_target, has_edge, req_high, req_low, req_rise, req_fall, req_edge, req_no_edge)

    @staticmethod
    def _masks_match(
        prev_v: int,
        cur_v: int,
        is_base: bool,
        req_high: int,
        req_low: int,
        req_rise: int,
        req_fall: int,
        req_edge: int,
        req_no_edge: int,
    ) -> bool:
        if (cur_v & req_high) != req_high:
            return False
        if (cur_v & req_low) != 0:
            return False
        if is_base:
            return (req_rise | req_fall | req_edge) == 0
        changed = prev_v ^ cur_v
        if (changed & req_edge) != req_edge:
            return False
        if ((~prev_v & cur_v) & req_rise) != req_rise:
            return False
        if ((prev_v & ~cur_v) & req_fall) != req_fall:
            return False
        if (changed & req_no_edge) != 0:
            return False
        return True

    def _earliest_for_cond(self, compiled: tuple[Any, ...], base_sample: int, upper_bound: int) -> int | None:
        (possible, skip_target, has_edge, req_high, req_low, req_rise, req_fall, req_edge, req_no_edge) = compiled
        if not possible:
            return None

        start_t = skip_target if skip_target is not None else base_sample
        if start_t >= upper_bound:
            return None

        if (req_high | req_low | req_rise | req_fall | req_edge | req_no_edge) == 0:
            return start_t

        t_pos = self.t_pos
        t_val = self.t_val
        n_trans = self.num_transitions
        init_val = self.init_val

        if has_edge:
            # Edges cannot match at base_sample (old_pins == cur_pins) and require t >= max(base_sample + 1, start_t).
            min_edge_t = base_sample + 1
            if start_t > min_edge_t:
                min_edge_t = start_t
            if min_edge_t >= upper_bound:
                return None

            k = self.next_idx
            if k < n_trans and t_pos[k] < min_edge_t:
                if k + 1 < n_trans and t_pos[k + 1] >= min_edge_t:
                    k += 1
                else:
                    k = bisect.bisect_left(t_pos, min_edge_t, lo=k + 1)

            while k < n_trans:
                t = t_pos[k]
                if t >= upper_bound:
                    return None
                prev_v = t_val[k - 1] if k > 0 else init_val
                cur_v = t_val[k]
                if (cur_v & req_high) == req_high and (cur_v & req_low) == 0:
                    changed = prev_v ^ cur_v
                    if (
                        (changed & req_edge) == req_edge
                        and ((~prev_v & cur_v) & req_rise) == req_rise
                        and ((prev_v & ~cur_v) & req_fall) == req_fall
                        and (changed & req_no_edge) == 0
                    ):
                        return t
                k += 1
            return None

        # Level / no-edge-only condition: test start_t first.
        is_base = start_t == base_sample
        cur_v = self._val_at_fast(start_t)
        prev_v = cur_v if is_base else self._val_at_fast(start_t - 1)
        if self._masks_match(prev_v, cur_v, is_base, req_high, req_low, 0, 0, 0, req_no_edge):
            return start_t

        # If start_t was a transition that broke req_no_edge while levels already hold,
        # the very next sample start_t + 1 might have no edge.
        if req_no_edge and start_t + 1 < upper_bound:
            nxt_t = start_t + 1
            nxt_v = self._val_at_fast(nxt_t)
            if self._masks_match(cur_v, nxt_v, False, req_high, req_low, 0, 0, 0, req_no_edge):
                return nxt_t

        # Otherwise level state can only change at subsequent transitions > start_t.
        k = self.next_idx
        if k < n_trans and t_pos[k] <= start_t:
            if k + 1 < n_trans and t_pos[k + 1] > start_t:
                k += 1
            else:
                k = bisect.bisect_right(t_pos, start_t, lo=k + 1)
        while k < n_trans:
            t = t_pos[k]
            if t >= upper_bound:
                return None
            prev_v = t_val[k - 1] if k > 0 else init_val
            cur_v = t_val[k]
            if self._masks_match(prev_v, cur_v, False, req_high, req_low, 0, 0, 0, req_no_edge):
                return t
            if req_no_edge and t + 1 < upper_bound:
                after_v = t_val[k + 1] if (k + 1 < n_trans and t_pos[k + 1] == t + 1) else cur_v
                if self._masks_match(cur_v, after_v, False, req_high, req_low, 0, 0, 0, req_no_edge):
                    return t + 1
            k += 1
        return None

    def _matches_at(
        self, compiled: tuple[Any, ...], sample: int, prev_v: int, cur_v: int, is_base: bool
    ) -> bool:
        (possible, skip_target, _has_edge, req_high, req_low, req_rise, req_fall, req_edge, req_no_edge) = compiled
        if not possible:
            return False
        if skip_target is not None and sample < skip_target:
            return False
        return self._masks_match(prev_v, cur_v, is_base, req_high, req_low, req_rise, req_fall, req_edge, req_no_edge)

    def _advance_to(self, best_t: int, cur_v: int) -> None:
        self.cur_sample = best_t
        self.cur_val = cur_v
        nxt = self.next_idx
        n_trans = self.num_transitions
        if nxt < n_trans and self.t_pos[nxt] <= best_t:
            if nxt + 1 >= n_trans or self.t_pos[nxt + 1] > best_t:
                self.next_idx = nxt + 1
            else:
                self.next_idx = bisect.bisect_right(self.t_pos, best_t, lo=nxt + 1)

    def wait(self, conds: Any = None) -> tuple[int, tuple[bool, ...], tuple[int, ...]]:
        total = self.total_samples
        if total <= 0:
            raise _EndOfStream()

        # Condition-less wait() / wait({}) / wait([]) advances by 1 after sample 0.
        if conds is None or (type(conds) is dict and not conds) or (isinstance(conds, (list, tuple)) and not conds):
            best_t = 0 if self.cur_sample < 0 else self.cur_sample + 1
            if best_t >= total:
                raise _EndOfStream()
            cur_v = self._val_at_fast(best_t)
            self._advance_to(best_t, cur_v)
            return best_t, (True,), self.pins_from_val(cur_v)

        base_sample = 0 if self.cur_sample < 0 else self.cur_sample
        if base_sample >= total:
            raise _EndOfStream()

        cond_list: list[dict[Any, Any]] = [conds] if type(conds) is dict else list(conds)
        compiled_list = [self._compile_cond(c, base_sample) for c in cond_list]

        best_t = total
        found = False
        for comp in compiled_list:
            cand = self._earliest_for_cond(comp, base_sample, best_t)
            if cand is not None and cand < best_t:
                best_t = cand
                found = True

        if not found or best_t >= total:
            raise _EndOfStream()

        is_base = best_t == base_sample
        cur_v = self._val_at_fast(best_t)
        prev_v = cur_v if is_base else self._val_at_fast(best_t - 1)
        matched = tuple(self._matches_at(comp, best_t, prev_v, cur_v, is_base) for comp in compiled_list)

        if best_t != self.cur_sample:
            self._advance_to(best_t, cur_v)
        return best_t, matched, self.pins_from_val(cur_v)


class Decoder:
    """Clean-room base class implementing sigrokdecode.Decoder API v3."""

    api_version = 3
    id = ""
    name = ""
    longname = ""
    desc = ""
    license = ""
    inputs: list[str] = []
    outputs: list[str] = []
    tags: list[str] = []
    channels: tuple[dict[str, Any], ...] = ()
    optional_channels: tuple[dict[str, Any], ...] = ()
    options: tuple[dict[str, Any], ...] = ()
    annotations: tuple[tuple[str, str], ...] = ()
    annotation_rows: tuple[tuple[str, str, tuple[int, ...]], ...] = ()
    binary: tuple[tuple[str, str], ...] = ()

    def __init__(self) -> None:
        self.samplenum: int = 0
        self.matched: tuple[bool, ...] = ()
        self.options: dict[str, Any] = {}

    def reset(self) -> None:
        pass

    def metadata(self, key: int, value: Any) -> None:
        pass

    def start(self) -> None:
        pass

    def register(self, output_type: int, proto_id: Any = None, meta: Any = None) -> _OutputHandle:
        return _OutputHandle(output_type, proto_id, meta)

    def has_channel(self, ch_idx: int) -> bool:
        runner = getattr(self, "_ew_runner", None)
        if runner is None:
            return False
        idx = int(ch_idx)
        return 0 <= idx < runner.num_pins and runner.pin_hw[idx] is not None

    def wait(self, conds: Any = None) -> tuple[int, ...]:
        runner: _SignalRunner = getattr(self, "_ew_runner")
        samplenum, matched, pins = runner.wait(conds)
        self.samplenum = samplenum
        self.matched = matched
        return pins

    def put(self, startsample: int, endsample: int, output_id: Any, data: Any) -> None:
        sink = getattr(self, "_ew_sink", None)
        if sink is not None:
            sink(startsample, endsample, output_id, data)


def _install_sigrokdecode_module() -> None:
    mod = types.ModuleType("sigrokdecode")
    mod.Decoder = Decoder
    mod.OUTPUT_ANN = OUTPUT_ANN
    mod.OUTPUT_PYTHON = OUTPUT_PYTHON
    mod.OUTPUT_BINARY = OUTPUT_BINARY
    mod.OUTPUT_META = OUTPUT_META
    mod.OUTPUT_LOGIC = OUTPUT_LOGIC
    mod.SRD_CONF_SAMPLERATE = SRD_CONF_SAMPLERATE
    mod.SRD_OK = SRD_OK
    mod.SRD_ERR = SRD_ERR
    sys.modules["sigrokdecode"] = mod


def _classify_annotation(ann_id: str, ann_desc: str) -> int:
    s = f"{ann_id} {ann_desc}".lower()
    if any(tok in s for tok in ("error", "err", "invalid", "fail", "break", "collision", "stuff")):
        return ANN_ERROR
    if any(tok in s for tok in ("warn", "nack", "nak", "stall", "timeout", "abort")):
        return ANN_WARN
    if "ack" in s:
        return ANN_ACK
    if any(tok in s for tok in ("addr", "register", "reg-")):
        return ANN_ADDRESS
    if any(
        tok in s
        for tok in (
            "start",
            "stop",
            "reset",
            "cmd",
            "command",
            "ctrl",
            "control",
            "sync",
            "state",
            "status",
            "enable",
            "transfer",
            "header",
            "parity",
            "cs",
        )
    ):
        return ANN_CONTROL
    return ANN_DATA


def _row_definitions(cls: type) -> tuple[list[str], dict[int, int]]:
    ann_rows = getattr(cls, "annotation_rows", ()) or ()
    annotations_def = getattr(cls, "annotations", ()) or ()
    if ann_rows:
        row_names: list[str] = []
        cls_to_row: dict[int, int] = {}
        for r_idx, row in enumerate(ann_rows):
            r_name = str(row[1]) if len(row) > 1 else str(row[0])
            row_names.append(r_name)
            if len(row) > 2:
                for ann_idx in row[2]:
                    cls_to_row[int(ann_idx)] = r_idx
        for ann_idx, ann in enumerate(annotations_def):
            if ann_idx not in cls_to_row:
                r_idx = len(row_names)
                r_name = str(ann[1]) if len(ann) > 1 else str(ann[0])
                row_names.append(r_name)
                cls_to_row[ann_idx] = r_idx
        return row_names, cls_to_row
    if annotations_def:
        row_names = [str(a[1]) if len(a) > 1 else str(a[0]) for a in annotations_def]
        cls_to_row = {i: i for i in range(len(annotations_def))}
        return row_names, cls_to_row
    return ["Annotations"], {}


# Cache loaded decoder classes by (real_dir, folder_name, mtime_ns).
_MODULE_CACHE: dict[tuple[str, str, int], type] = {}
_PKG_COUNTER = 0


def _ensure_sys_path(dirs: list[str]) -> None:
    for d in reversed(dirs):
        if d and os.path.isdir(d) and d not in sys.path:
            sys.path.insert(0, d)


def _load_decoder_class(base_dir: str, entry: str) -> type | None:
    global _PKG_COUNTER
    pd_path = os.path.join(base_dir, entry, "pd.py")
    if not os.path.isfile(pd_path):
        return None
    real_base = os.path.realpath(base_dir)
    mtime_ns = os.stat(pd_path).st_mtime_ns
    cache_key = (real_base, entry, mtime_ns)
    cached = _MODULE_CACHE.get(cache_key)
    if cached is not None:
        return cached

    _PKG_COUNTER += 1
    pkg_name = f"_ew_srd_{_PKG_COUNTER}_{entry.replace('-', '_')}"
    pkg_dir = os.path.join(base_dir, entry)
    pkg = types.ModuleType(pkg_name)
    pkg.__path__ = [pkg_dir]  # type: ignore[attr-defined]
    pkg.__package__ = pkg_name
    sys.modules[pkg_name] = pkg

    mod_name = f"{pkg_name}.pd"
    spec = importlib.util.spec_from_file_location(mod_name, pd_path)
    if spec is None or spec.loader is None:
        return None
    mod = importlib.util.module_from_spec(spec)
    mod.__package__ = pkg_name
    sys.modules[mod_name] = mod
    spec.loader.exec_module(mod)

    cls = getattr(mod, "Decoder", None)
    if cls is None or not isinstance(cls, type) or not issubclass(cls, Decoder):
        return None
    if getattr(cls, "api_version", 3) != 3:
        return None
    _MODULE_CACHE[cache_key] = cls
    return cls


def _extract_metadata(cls: type, source_dir: str) -> dict[str, Any]:
    req_channels = [
        {
            "id": str(ch["id"]),
            "name": str(ch.get("name", ch["id"])),
            "desc": str(ch.get("desc", "")),
            "optional": False,
        }
        for ch in (getattr(cls, "channels", ()) or ())
    ]
    opt_channels = [
        {
            "id": str(ch["id"]),
            "name": str(ch.get("name", ch["id"])),
            "desc": str(ch.get("desc", "")),
            "optional": True,
        }
        for ch in (getattr(cls, "optional_channels", ()) or ())
    ]
    options: list[dict[str, Any]] = []
    for opt in getattr(cls, "options", ()) or ():
        default = opt.get("default", "")
        if not isinstance(default, (str, int, float)):
            default = str(default)
        item: dict[str, Any] = {
            "id": str(opt["id"]),
            "desc": str(opt.get("desc", opt["id"])),
            "default": default,
        }
        vals = opt.get("values")
        if vals:
            item["values"] = [v if isinstance(v, (str, int, float)) else str(v) for v in vals]
        options.append(item)

    row_names, _ = _row_definitions(cls)
    return {
        "id": str(getattr(cls, "id", "")),
        "name": str(getattr(cls, "name", getattr(cls, "id", ""))),
        "longname": str(getattr(cls, "longname", getattr(cls, "name", ""))),
        "desc": str(getattr(cls, "desc", "")),
        "license": str(getattr(cls, "license", "unknown")),
        "inputs": [str(x) for x in (getattr(cls, "inputs", []) or [])],
        "outputs": [str(x) for x in (getattr(cls, "outputs", []) or [])],
        "tags": [str(x) for x in (getattr(cls, "tags", []) or [])],
        "channels": req_channels,
        "optionalChannels": opt_channels,
        "options": options,
        "rows": row_names,
        "sourceDir": source_dir,
    }


def _find_decoder_class(dirs: list[str], decoder_id: str) -> type | None:
    _ensure_sys_path(dirs)
    # Fast path: directory name matches decoder_id.
    for d in dirs:
        if not os.path.isdir(d):
            continue
        direct = os.path.join(d, decoder_id, "pd.py")
        if os.path.isfile(direct):
            try:
                cls = _load_decoder_class(d, decoder_id)
                if cls is not None and str(getattr(cls, "id", "")) == decoder_id:
                    return cls
            except Exception:
                pass
    # Fallback scan in case directory name differs from Decoder.id.
    for d in dirs:
        if not os.path.isdir(d):
            continue
        try:
            entries = sorted(os.listdir(d))
        except OSError:
            continue
        for entry in entries:
            if entry == "common" or entry.startswith(".") or entry.startswith("__"):
                continue
            try:
                cls = _load_decoder_class(d, entry)
                if cls is not None and str(getattr(cls, "id", "")) == decoder_id:
                    return cls
            except Exception:
                continue
    return None


def _parse_int(val: Any) -> int:
    if isinstance(val, bool):
        return int(val)
    if isinstance(val, int):
        return val
    if isinstance(val, float):
        if val.is_integer():
            return int(val)
        raise ValueError("non-integer float")
    if isinstance(val, str):
        s = val.strip()
        if s.startswith(("0x", "0X", "+0x", "+0X", "-0x", "-0X", "0b", "0B", "0o", "0O")):
            return int(s, 0)
        return int(s, 10)
    return int(val)


def _coerce_option(val: Any, default: Any, values: Any) -> Any:
    if val is None:
        return default

    coerced: Any = val
    if isinstance(default, int) and not isinstance(default, bool):
        try:
            coerced = _parse_int(val)
        except (ValueError, TypeError):
            coerced = val
    elif isinstance(default, float):
        try:
            coerced = float(val)
        except (ValueError, TypeError):
            coerced = val
    elif isinstance(default, str):
        coerced = str(val)

    if values:
        for allowed in values:
            if coerced == allowed and (isinstance(coerced, bool) == isinstance(allowed, bool)):
                return allowed
            if val == allowed and (isinstance(val, bool) == isinstance(allowed, bool)):
                return allowed
        for allowed in values:
            if isinstance(allowed, float):
                try:
                    if float(val) == allowed:
                        return allowed
                except (ValueError, TypeError):
                    pass
            elif isinstance(allowed, int) and not isinstance(allowed, bool):
                try:
                    if _parse_int(val) == allowed:
                        return allowed
                except (ValueError, TypeError):
                    pass
            elif str(val) == str(allowed):
                return allowed
        return default

    if isinstance(default, int) and not isinstance(default, bool):
        try:
            return _parse_int(val)
        except (ValueError, TypeError):
            return default
    if isinstance(default, float):
        try:
            return float(val)
        except (ValueError, TypeError):
            return default
    return str(val)


def _handle_list(req: dict[str, Any]) -> dict[str, Any]:
    dirs = [str(d) for d in req.get("dirs", []) if isinstance(d, str) and os.path.isdir(d)]
    _ensure_sys_path(dirs)
    decoders: list[dict[str, Any]] = []
    seen_ids: set[str] = set()
    errors: list[str] = []

    for d in dirs:
        try:
            entries = sorted(os.listdir(d))
        except OSError as exc:
            errors.append(f"{d}: {exc}")
            continue
        for entry in entries:
            if entry == "common" or entry.startswith(".") or entry.startswith("__"):
                continue
            if not os.path.isfile(os.path.join(d, entry, "pd.py")):
                continue
            try:
                cls = _load_decoder_class(d, entry)
                if cls is None:
                    continue
                meta = _extract_metadata(cls, d)
                dec_id = meta["id"]
                if not dec_id or dec_id in seen_ids:
                    continue
                seen_ids.add(dec_id)
                decoders.append(meta)
            except Exception as exc:
                errors.append(f"{entry}: {exc}")

    decoders.sort(key=lambda m: m["name"].lower())
    return {"ok": True, "decoders": decoders, "errors": errors[:20]}


_NAMEDTUPLE_CACHE: dict[tuple[str, tuple[str, ...]], type] = {}


def _get_namedtuple_type(name: str, fields: list[str]) -> type:
    key = (name, tuple(fields))
    cls = _NAMEDTUPLE_CACHE.get(key)
    if cls is None:
        cls = collections.namedtuple(name, fields)
        _NAMEDTUPLE_CACHE[key] = cls
    return cls


def _json_safe(obj: Any, depth: int = 0) -> Any:
    """Convert arbitrary Python OUTPUT_PYTHON payloads into lossless JSON-serializable values."""
    t = type(obj)
    if obj is None or t is bool or t is int or t is str:
        return obj
    if depth > 12:
        return repr(obj)
    if t is list:
        return [_json_safe(item, depth + 1) for item in obj]
    if t is float:
        return obj if (obj == obj and obj != float("inf") and obj != float("-inf")) else None
    if t is tuple:
        return {"__ew_py__": "tuple", "v": [_json_safe(item, depth + 1) for item in obj]}
    if isinstance(obj, tuple):
        fields = getattr(obj, "_fields", None)
        if fields is not None:
            return {
                "__ew_py__": "namedtuple",
                "n": t.__name__,
                "f": list(fields),
                "v": [_json_safe(item, depth + 1) for item in obj],
            }
        return {"__ew_py__": "tuple", "v": [_json_safe(item, depth + 1) for item in obj]}
    if t is bytes:
        return {"__ew_py__": "bytes", "b64": base64.b64encode(obj).decode("ascii")}
    if t is bytearray:
        return {"__ew_py__": "bytearray", "b64": base64.b64encode(bytes(obj)).decode("ascii")}
    if t is dict:
        if all(type(k) is str for k in obj) and "__ew_py__" not in obj:
            return {k: _json_safe(v, depth + 1) for k, v in obj.items()}
        return {
            "__ew_py__": "dict",
            "items": [[_json_safe(k, depth + 1), _json_safe(v, depth + 1)] for k, v in obj.items()],
        }
    if isinstance(obj, (set, frozenset)):
        return [_json_safe(item, depth + 1) for item in obj]
    if isinstance(obj, bool):
        return bool(obj)
    if isinstance(obj, int):
        return int(obj)
    if isinstance(obj, float):
        return float(obj) if (obj == obj and obj != float("inf") and obj != float("-inf")) else None
    if isinstance(obj, str):
        return str(obj)
    return str(obj)


def _restore_py(obj: Any) -> Any:
    """Restore typed Python objects encoded by `_json_safe` while leaving plain JSON intact."""
    t = type(obj)
    if obj is None or t is bool or t is int or t is float or t is str:
        return obj
    if t is list:
        return [_restore_py(item) for item in obj]
    if t is dict:
        tag = obj.get("__ew_py__")
        if tag == "tuple":
            return tuple(_restore_py(item) for item in obj.get("v", ()))
        if tag == "namedtuple":
            nt_cls = _get_namedtuple_type(str(obj.get("n", "Data")), [str(f) for f in obj.get("f", ())])
            return nt_cls(*(_restore_py(item) for item in obj.get("v", ())))
        if tag == "bytes":
            return base64.b64decode(obj.get("b64", ""))
        if tag == "bytearray":
            return bytearray(base64.b64decode(obj.get("b64", "")))
        if tag == "dict":
            return {_restore_py(k): _restore_py(v) for k, v in obj.get("items", ())}
        return {k: _restore_py(v) for k, v in obj.items()}
    return obj


def _prepare_decoder_run(
    cls: type,
    user_options: dict[str, Any],
    total_samples: int,
    max_annotations: int,
    capture_python: bool,
    max_python_outputs: int,
) -> tuple[dict[str, Any], list[str], list[list[dict[str, Any]]], list[list[Any]], dict[str, Any], Any]:
    merged_options: dict[str, Any] = {}
    for opt in getattr(cls, "options", ()) or ():
        oid = str(opt["id"])
        merged_options[oid] = _coerce_option(user_options.get(oid), opt.get("default"), opt.get("values"))

    row_names, cls_to_row = _row_definitions(cls)
    annotations_def = getattr(cls, "annotations", ()) or ()
    ann_class_map: list[int] = [
        _classify_annotation(str(a[0]), str(a[1]) if len(a) > 1 else "") for a in annotations_def
    ]
    num_rows = max(1, len(row_names))
    num_classes = max(len(ann_class_map), (max(cls_to_row.keys()) + 1) if cls_to_row else 0)
    cls_to_row_list: list[int] = [
        cls_to_row.get(i, 0) if 0 <= cls_to_row.get(i, 0) < num_rows else 0 for i in range(num_classes)
    ]

    rows: list[list[dict[str, Any]]] = [[] for _ in range(num_rows)]
    python_outputs: list[list[Any]] = []
    stats: dict[str, Any] = {"ann_count": 0, "truncated": False}
    ann_len = len(ann_class_map)
    row_map_len = len(cls_to_row_list)
    out_ann_kind = OUTPUT_ANN
    out_py_kind = OUTPUT_PYTHON
    ann_data_default = ANN_DATA
    json_safe = _json_safe
    py_append = python_outputs.append

    def sink(ss: int, es: int, output_id: Any, data: Any) -> None:
        if type(output_id) is not _OutputHandle:
            return
        kind = output_id.kind
        if kind == out_ann_kind:
            ann_count = stats["ann_count"]
            if ann_count >= max_annotations:
                stats["truncated"] = True
                return
            if not isinstance(data, (list, tuple)) or len(data) < 2:
                return
            ann_idx = data[0]
            if type(ann_idx) is not int:
                ann_idx = int(ann_idx)
            texts = data[1]
            if type(texts) is str:
                text = texts
            elif isinstance(texts, (list, tuple)) and texts:
                t0 = texts[0]
                text = t0 if type(t0) is str else str(t0)
            else:
                return
            row_idx = cls_to_row_list[ann_idx] if 0 <= ann_idx < row_map_len else 0
            vis_class = ann_class_map[ann_idx] if 0 <= ann_idx < ann_len else ann_data_default
            s_val = ss if type(ss) is int else int(ss)
            e_val = es if type(es) is int else int(es)
            if s_val < 0:
                s_val = 0
            if e_val < s_val:
                e_val = s_val
            rows[row_idx].append(
                {
                    "start": s_val,
                    "end": e_val,
                    "row": row_idx,
                    "class": vis_class,
                    "text": text,
                }
            )
            stats["ann_count"] = ann_count + 1
        elif kind == out_py_kind and capture_python:
            if len(python_outputs) >= max_python_outputs:
                stats["truncated"] = True
                return
            s_val = ss if type(ss) is int else int(ss)
            e_val = es if type(es) is int else int(es)
            if s_val < 0:
                s_val = 0
            if e_val < s_val:
                e_val = s_val
            py_append([s_val, e_val, json_safe(data)])

    return merged_options, row_names, rows, python_outputs, stats, sink


def _handle_decode(req: dict[str, Any]) -> dict[str, Any]:
    dirs = [str(d) for d in req.get("dirs", []) if isinstance(d, str) and os.path.isdir(d)]
    decoder_id = str(req.get("decoderId", ""))
    samplerate = int(req.get("samplerate", 0))
    total_samples = int(req.get("totalSamples", 0))
    initial_value = int(str(req.get("initialValue", 0)), 0)
    transitions_b64 = req.get("transitionsB64", "")
    channel_map = req.get("channels", {}) or {}
    user_options = req.get("options", {}) or {}
    max_annotations = max(1, int(req.get("maxAnnotations", 2_500_000)))
    capture_python = bool(req.get("capturePython", False))
    max_python_outputs = max(1, int(req.get("maxPythonOutputs", 2_500_000)))

    cls = _find_decoder_class(dirs, decoder_id)
    if cls is None:
        return {"ok": False, "error": f"Sigrok decoder '{decoder_id}' not found in configured directories"}

    # Build ordered logical channel -> hardware channel index list.
    all_ch_defs = list(getattr(cls, "channels", ()) or ()) + list(getattr(cls, "optional_channels", ()) or ())
    pin_hw: list[int | None] = []
    for ch_def in all_ch_defs:
        cid = str(ch_def["id"])
        mapped = channel_map.get(cid)
        if mapped is None or mapped == "":
            pin_hw.append(None)
        else:
            pin_hw.append(int(mapped))

    # Unpack little-endian <QQ (u64 sample index, u64 channel mask) transition stream.
    raw = base64.b64decode(transitions_b64) if transitions_b64 else b""
    t_pos: list[int] = []
    t_val: list[int] = []
    if raw:
        usable = len(raw) - (len(raw) % 16)
        pos_append = t_pos.append
        val_append = t_val.append
        for sample_idx, val in struct.iter_unpack("<QQ", memoryview(raw)[:usable]):
            pos_append(sample_idx)
            val_append(val)

    merged_options, row_names, rows, python_outputs, stats, sink = _prepare_decoder_run(
        cls, user_options, total_samples, max_annotations, capture_python, max_python_outputs
    )

    runner = _SignalRunner(total_samples, initial_value, t_pos, t_val, pin_hw)
    dec = cls()
    dec.options = merged_options
    setattr(dec, "_ew_runner", runner)
    setattr(dec, "_ew_sink", sink)

    try:
        if samplerate > 0:
            dec.metadata(SRD_CONF_SAMPLERATE, samplerate)
        dec.start()
        if total_samples > 0:
            dec.decode()
    except _EndOfStream:
        pass
    except Exception as exc:
        return {
            "ok": False,
            "error": f"{type(exc).__name__}: {exc}",
            "traceback": traceback.format_exc(limit=8),
        }

    resp: dict[str, Any] = {
        "ok": True,
        "rows": rows,
        "rowNames": row_names,
        "annotationCount": stats["ann_count"],
        "truncated": stats["truncated"],
    }
    if capture_python:
        resp["pythonOutputs"] = python_outputs
    return resp


def _handle_decode_stacked(req: dict[str, Any]) -> dict[str, Any]:
    dirs = [str(d) for d in req.get("dirs", []) if isinstance(d, str) and os.path.isdir(d)]
    decoder_id = str(req.get("decoderId", ""))
    samplerate = int(req.get("samplerate", 0))
    total_samples = int(req.get("totalSamples", 0))
    frames = req.get("frames", []) or []
    user_options = req.get("options", {}) or {}
    max_annotations = max(1, int(req.get("maxAnnotations", 2_500_000)))
    capture_python = bool(req.get("capturePython", False))
    max_python_outputs = max(1, int(req.get("maxPythonOutputs", 2_500_000)))

    cls = _find_decoder_class(dirs, decoder_id)
    if cls is None:
        return {"ok": False, "error": f"Sigrok decoder '{decoder_id}' not found in configured directories"}

    merged_options, row_names, rows, python_outputs, stats, sink = _prepare_decoder_run(
        cls, user_options, total_samples, max_annotations, capture_python, max_python_outputs
    )

    dec = cls()
    dec.options = merged_options
    setattr(dec, "_ew_runner", None)
    setattr(dec, "_ew_sink", sink)

    try:
        if samplerate > 0:
            dec.metadata(SRD_CONF_SAMPLERATE, samplerate)
        dec.start()
        restore = _restore_py
        decode_fn = dec.decode
        for frame in frames:
            if type(frame) is list and len(frame) >= 3:
                ss = int(frame[0])
                es = int(frame[1])
                data = restore(frame[2])
            elif isinstance(frame, dict):
                ss = int(frame.get("start", 0))
                es = int(frame.get("end", ss))
                data = restore(frame.get("data"))
            elif isinstance(frame, tuple) and len(frame) >= 3:
                ss = int(frame[0])
                es = int(frame[1])
                data = restore(frame[2])
            else:
                continue
            decode_fn(ss, es, data)
    except _EndOfStream:
        pass
    except Exception as exc:
        return {
            "ok": False,
            "error": f"{type(exc).__name__}: {exc}",
            "traceback": traceback.format_exc(limit=8),
        }

    resp: dict[str, Any] = {
        "ok": True,
        "rows": rows,
        "rowNames": row_names,
        "annotationCount": stats["ann_count"],
        "truncated": stats["truncated"],
    }
    if capture_python:
        resp["pythonOutputs"] = python_outputs
    return resp


def main() -> None:
    _install_sigrokdecode_module()
    # Reserve the original stdout strictly for NDJSON IPC; redirect decoder prints to stderr.
    ipc_out = sys.stdout
    sys.stdout = sys.stderr

    for raw_line in sys.stdin:
        line = raw_line.strip()
        if not line:
            continue
        req_id: Any = None
        try:
            req = json.loads(line)
            req_id = req.get("id")
            ver = req.get("v", 1)
            if ver != PROTOCOL_VERSION:
                reply: dict[str, Any] = {
                    "v": PROTOCOL_VERSION,
                    "id": req_id,
                    "ok": False,
                    "error": f"Unsupported protocol version {ver} (expected {PROTOCOL_VERSION})",
                }
            else:
                cmd = req.get("cmd")
                if cmd == "ping":
                    reply = {
                        "v": PROTOCOL_VERSION,
                        "id": req_id,
                        "ok": True,
                        "protocolVersion": PROTOCOL_VERSION,
                        "pythonVersion": ".".join(str(x) for x in sys.version_info[:3]),
                    }
                elif cmd == "list":
                    reply = {"v": PROTOCOL_VERSION, "id": req_id, **_handle_list(req)}
                elif cmd == "decode":
                    reply = {"v": PROTOCOL_VERSION, "id": req_id, **_handle_decode(req)}
                elif cmd == "decode_stacked":
                    reply = {"v": PROTOCOL_VERSION, "id": req_id, **_handle_decode_stacked(req)}
                else:
                    reply = {"v": PROTOCOL_VERSION, "id": req_id, "ok": False, "error": f"Unknown command: {cmd}"}
        except Exception as exc:
            reply = {
                "v": PROTOCOL_VERSION,
                "id": req_id,
                "ok": False,
                "error": f"{type(exc).__name__}: {exc}",
            }

        ipc_out.write(json.dumps(reply, separators=(",", ":")) + "\n")
        ipc_out.flush()


if __name__ == "__main__":
    main()
