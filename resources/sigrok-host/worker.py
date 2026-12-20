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
        self.cur_sample = -1
        self.next_idx = 0
        self.cur_val = self.init_val

    def val_at(self, sample: int) -> int:
        if sample <= 0 or self.num_transitions == 0:
            return self.init_val
        k = bisect.bisect_right(self.t_pos, sample) - 1
        return self.t_val[k] if k >= 0 else self.init_val

    def pins_from_val(self, v: int) -> tuple[int, ...]:
        return tuple(((v >> hw) & 1) if hw is not None else 0 for hw in self.pin_hw)

    def _compile_cond(
        self, cond: dict[Any, Any], search_start: int
    ) -> tuple[bool, int | None, bool, int, int, int, int, int, int]:
        """Compile a single condition dict into bitmasks.

        Returns:
            (possible, skip_target, has_edge, req_high, req_low, req_rise, req_fall, req_edge, req_stable)
        """
        skip_target: int | None = None
        if "skip" in cond:
            base = 0 if self.cur_sample < 0 else self.cur_sample
            skip_n = int(cond["skip"])
            skip_target = max(search_start, base + skip_n)

        req_high = 0
        req_low = 0
        req_rise = 0
        req_fall = 0
        req_edge = 0
        req_stable = 0
        has_edge = False

        for k, op in cond.items():
            if k == "skip":
                continue
            ch = int(k)
            if ch < 0 or ch >= self.num_pins:
                return (False, skip_target, False, 0, 0, 0, 0, 0, 0)
            hw = self.pin_hw[ch]
            if hw is None:
                # Unassigned optional channel is constantly 0 and never transitions.
                if op in ("r", "f", "e", "h"):
                    return (False, skip_target, False, 0, 0, 0, 0, 0, 0)
                continue
            bit = 1 << hw
            if op == "h":
                req_high |= bit
            elif op == "l":
                req_low |= bit
            elif op == "r":
                req_rise |= bit
                has_edge = True
            elif op == "f":
                req_fall |= bit
                has_edge = True
            elif op == "e":
                req_edge |= bit
                has_edge = True
            elif op == "s":
                req_stable |= bit

        # Contradictory requirements on the same bit can never match.
        if (req_high & req_low) or (req_rise & req_fall) or (req_rise & req_low) or (req_fall & req_high):
            return (False, skip_target, False, 0, 0, 0, 0, 0, 0)
        if (req_stable & (req_rise | req_fall | req_edge)):
            return (False, skip_target, False, 0, 0, 0, 0, 0, 0)

        return (True, skip_target, has_edge, req_high, req_low, req_rise, req_fall, req_edge, req_stable)

    @staticmethod
    def _masks_match(
        prev_v: int,
        cur_v: int,
        is_sample_zero: bool,
        req_high: int,
        req_low: int,
        req_rise: int,
        req_fall: int,
        req_edge: int,
        req_stable: int,
    ) -> bool:
        if (cur_v & req_high) != req_high:
            return False
        if (cur_v & req_low) != 0:
            return False
        if is_sample_zero:
            return (req_rise | req_fall | req_edge) == 0
        changed = prev_v ^ cur_v
        if (changed & req_edge) != req_edge:
            return False
        if ((~prev_v & cur_v) & req_rise) != req_rise:
            return False
        if ((prev_v & ~cur_v) & req_fall) != req_fall:
            return False
        if (changed & req_stable) != 0:
            return False
        return True

    def _earliest_for_cond(self, compiled: tuple[Any, ...], search_start: int, upper_bound: int) -> int | None:
        (possible, skip_target, has_edge, req_high, req_low, req_rise, req_fall, req_edge, req_stable) = compiled
        if not possible:
            return None

        base_t = skip_target if skip_target is not None else search_start
        if base_t >= upper_bound:
            return None

        any_pin = (req_high | req_low | req_rise | req_fall | req_edge | req_stable) != 0
        if not any_pin:
            return base_t

        t_pos = self.t_pos
        t_val = self.t_val
        n_trans = self.num_transitions

        if has_edge:
            # Edges can only happen at transition points t >= max(1, base_t).
            min_edge_t = 1 if base_t < 1 else base_t
            if skip_target is not None:
                # If both skip and edge are present in one dict, check only base_t.
                k = bisect.bisect_left(t_pos, base_t, lo=self.next_idx)
                if k < n_trans and t_pos[k] == base_t:
                    prev_v = t_val[k - 1] if k > 0 else self.init_val
                    if self._masks_match(
                        prev_v, t_val[k], False, req_high, req_low, req_rise, req_fall, req_edge, req_stable
                    ):
                        return base_t
                return None

            k = bisect.bisect_left(t_pos, min_edge_t, lo=self.next_idx)
            while k < n_trans:
                t = t_pos[k]
                if t >= upper_bound:
                    return None
                prev_v = t_val[k - 1] if k > 0 else self.init_val
                if self._masks_match(
                    prev_v, t_val[k], False, req_high, req_low, req_rise, req_fall, req_edge, req_stable
                ):
                    return t
                k += 1
            return None

        # Level / stable-only condition: test base_t first.
        cur_v = self.val_at(base_t)
        prev_v = self.init_val if base_t == 0 else self.val_at(base_t - 1)
        if self._masks_match(
            prev_v, cur_v, base_t == 0, req_high, req_low, req_rise, req_fall, req_edge, req_stable
        ):
            return base_t

        if skip_target is not None:
            return None

        # If base_t was a transition that broke req_stable while levels already hold,
        # the very next sample base_t + 1 might be stable.
        if req_stable and base_t + 1 < upper_bound:
            nxt_t = base_t + 1
            nxt_v = self.val_at(nxt_t)
            if self._masks_match(
                cur_v, nxt_v, False, req_high, req_low, req_rise, req_fall, req_edge, req_stable
            ):
                return nxt_t

        # Otherwise level state can only change at subsequent transitions.
        k = bisect.bisect_right(t_pos, base_t, lo=self.next_idx)
        while k < n_trans:
            t = t_pos[k]
            if t >= upper_bound:
                return None
            prev_v = t_val[k - 1] if k > 0 else self.init_val
            cur_v = t_val[k]
            if self._masks_match(
                prev_v, cur_v, False, req_high, req_low, req_rise, req_fall, req_edge, req_stable
            ):
                return t
            if req_stable and t + 1 < upper_bound:
                after_v = self.val_at(t + 1)
                if self._masks_match(
                    cur_v, after_v, False, req_high, req_low, req_rise, req_fall, req_edge, req_stable
                ):
                    return t + 1
            k += 1
        return None

    def _matches_at(self, compiled: tuple[Any, ...], sample: int, prev_v: int, cur_v: int) -> bool:
        (possible, skip_target, _has_edge, req_high, req_low, req_rise, req_fall, req_edge, req_stable) = compiled
        if not possible:
            return False
        if skip_target is not None and sample != skip_target:
            return False
        return self._masks_match(
            prev_v, cur_v, sample == 0, req_high, req_low, req_rise, req_fall, req_edge, req_stable
        )

    def wait(self, conds: Any = None) -> tuple[int, tuple[bool, ...], tuple[int, ...]]:
        if self.total_samples <= 0:
            raise _EndOfStream()

        search_start = 0 if self.cur_sample < 0 else self.cur_sample + 1
        if search_start >= self.total_samples:
            raise _EndOfStream()

        if conds is None:
            cond_list: list[dict[Any, Any]] = [{}]
        elif isinstance(conds, dict):
            cond_list = [conds]
        else:
            cond_list = list(conds)
            if not cond_list:
                cond_list = [{}]

        compiled_list = [self._compile_cond(c, search_start) for c in cond_list]

        best_t = self.total_samples
        found = False
        for comp in compiled_list:
            cand = self._earliest_for_cond(comp, search_start, best_t)
            if cand is not None and cand < best_t:
                best_t = cand
                found = True

        if not found or best_t >= self.total_samples:
            raise _EndOfStream()

        cur_v = self.val_at(best_t)
        prev_v = self.init_val if best_t == 0 else self.val_at(best_t - 1)
        matched = tuple(self._matches_at(comp, best_t, prev_v, cur_v) for comp in compiled_list)

        self.cur_sample = best_t
        self.cur_val = cur_v
        self.next_idx = bisect.bisect_right(self.t_pos, best_t, lo=self.next_idx)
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
    if ann_rows:
        row_names: list[str] = []
        cls_to_row: dict[int, int] = {}
        for r_idx, row in enumerate(ann_rows):
            r_name = str(row[1]) if len(row) > 1 else str(row[0])
            row_names.append(r_name)
            if len(row) > 2:
                for ann_idx in row[2]:
                    cls_to_row[int(ann_idx)] = r_idx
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


def _coerce_option(val: Any, default: Any, values: Any) -> Any:
    if val is None:
        return default
    if values:
        for allowed in values:
            if val == allowed or str(val) == str(allowed):
                return allowed
    if isinstance(default, int) and not isinstance(default, bool):
        try:
            return int(val)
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


def _json_safe(obj: Any, depth: int = 0) -> Any:
    """Convert arbitrary Python OUTPUT_PYTHON payloads into JSON-serializable values."""
    if depth > 12:
        return repr(obj)
    if obj is None or isinstance(obj, (bool, int, str)):
        return obj
    if isinstance(obj, float):
        return obj if (obj == obj and obj != float("inf") and obj != float("-inf")) else None
    if isinstance(obj, (bytes, bytearray)):
        return list(obj)
    if isinstance(obj, (list, tuple)):
        return [_json_safe(item, depth + 1) for item in obj]
    if isinstance(obj, (set, frozenset)):
        return [_json_safe(item, depth + 1) for item in obj]
    if isinstance(obj, dict):
        return {str(k): _json_safe(v, depth + 1) for k, v in obj.items()}
    return str(obj)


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

    rows: list[list[dict[str, Any]]] = [[] for _ in range(max(1, len(row_names)))]
    python_outputs: list[list[Any]] = []
    stats: dict[str, Any] = {"ann_count": 0, "truncated": False}

    def sink(ss: int, es: int, output_id: Any, data: Any) -> None:
        if not isinstance(output_id, _OutputHandle):
            return
        if output_id.kind == OUTPUT_ANN:
            if stats["ann_count"] >= max_annotations:
                stats["truncated"] = True
                return
            if not isinstance(data, (list, tuple)) or len(data) < 2:
                return
            ann_idx = int(data[0])
            texts = data[1]
            if isinstance(texts, str):
                text = texts
            elif isinstance(texts, (list, tuple)) and len(texts) > 0:
                text = str(texts[0])
            else:
                return
            row_idx = cls_to_row.get(ann_idx, 0)
            if row_idx < 0 or row_idx >= len(rows):
                row_idx = 0
            vis_class = ann_class_map[ann_idx] if 0 <= ann_idx < len(ann_class_map) else ANN_DATA
            s_clamped = max(0, min(int(ss), total_samples))
            e_clamped = max(s_clamped, min(int(es), total_samples))
            if e_clamped == s_clamped and s_clamped < total_samples:
                e_clamped = s_clamped + 1
            rows[row_idx].append(
                {
                    "start": s_clamped,
                    "end": e_clamped,
                    "row": row_idx,
                    "class": vis_class,
                    "text": text,
                }
            )
            stats["ann_count"] += 1
        elif output_id.kind == OUTPUT_PYTHON and capture_python:
            if len(python_outputs) < max_python_outputs:
                s_clamped = max(0, int(ss))
                e_clamped = max(s_clamped, int(es))
                python_outputs.append([s_clamped, e_clamped, _json_safe(data)])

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
    max_annotations = max(1, int(req.get("maxAnnotations", 250_000)))
    capture_python = bool(req.get("capturePython", False))
    max_python_outputs = max(1, int(req.get("maxPythonOutputs", 250_000)))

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
        for sample_idx, val in struct.iter_unpack("<QQ", memoryview(raw)[:usable]):
            t_pos.append(sample_idx)
            t_val.append(val)

    merged_options, row_names, rows, python_outputs, stats, sink = _prepare_decoder_run(
        cls, user_options, total_samples, max_annotations, capture_python, max_python_outputs
    )

    runner = _SignalRunner(total_samples, initial_value, t_pos, t_val, pin_hw)
    dec = cls()
    dec.options = merged_options
    setattr(dec, "_ew_runner", runner)
    setattr(dec, "_ew_sink", sink)

    try:
        dec.start()
        if samplerate > 0:
            dec.metadata(SRD_CONF_SAMPLERATE, samplerate)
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
    max_annotations = max(1, int(req.get("maxAnnotations", 250_000)))
    capture_python = bool(req.get("capturePython", False))
    max_python_outputs = max(1, int(req.get("maxPythonOutputs", 250_000)))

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
        dec.start()
        if samplerate > 0:
            dec.metadata(SRD_CONF_SAMPLERATE, samplerate)
        for frame in frames:
            if isinstance(frame, dict):
                ss = int(frame.get("start", 0))
                es = int(frame.get("end", ss))
                data = frame.get("data")
            elif isinstance(frame, (list, tuple)) and len(frame) >= 3:
                ss = int(frame[0])
                es = int(frame[1])
                data = frame[2]
            else:
                continue
            dec.decode(ss, es, data)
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
