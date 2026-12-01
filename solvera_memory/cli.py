"""One request per JSONL line; stdout contains protocol responses only."""

import json
import sys

from .core import AlgorithmError, process


def _reject_constant(value):
    raise ValueError("non_finite_json_number")


def _unique_object(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError("duplicate_json_key")
        result[key] = value
    return result


def serve(source, target):
    for line in source:
        if not line.strip():
            continue
        request_id = None
        try:
            request = json.loads(line, parse_constant=_reject_constant, object_pairs_hook=_unique_object)
            if isinstance(request, dict) and isinstance(request.get("request_id"), str):
                request_id = request["request_id"]
            response = process(request)
        except AlgorithmError as exc:
            response = {"version": 1, "request_id": request_id, "ok": False, "error": str(exc)}
        except (ValueError, TypeError, OverflowError, RecursionError):
            response = {"version": 1, "request_id": request_id, "ok": False, "error": "invalid_request"}
        target.write(json.dumps(response, ensure_ascii=False, separators=(",", ":"), allow_nan=False) + "\n")
        target.flush()


def main():
    if hasattr(sys.stdin, "reconfigure"):
        sys.stdin.reconfigure(encoding="utf-8")
        sys.stdout.reconfigure(encoding="utf-8")
    serve(sys.stdin, sys.stdout)
