"""Evaluate the integrated server gate on the supplied 100 labeled synthetic cases.

Uses a temporary SQLite database and simulated model facts. Never calls a paid model.
Pass --mode bge after prewarming the public model cache, or --mode keyword offline.
"""
import argparse
import asyncio
from collections import Counter
from datetime import datetime
import json
import os
from pathlib import Path
import sys
import tempfile
import time
import uuid

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))

from solvera_server.adaptive_memory import AdaptiveMemory, BEIJING
from solvera_server.config import Settings
from solvera_server.memory import MemoryService
from solvera_server.storage import Store


class FixtureModel:
    def __init__(self, case):
        self.case = case
        self.calls = 0

    async def extract_adaptive(self, instructions, payload):
        self.calls += 1
        assert payload["user_message"] == self.case["text"]
        fact = self.case.get("fact")
        return {"new_memories": [dict(fact, evidence=self.case["text"], scope="user")] if fact else []}


async def evaluate(mode, cache_dir):
    cases = json.loads((ROOT / "tests" / "fixtures" / "memory_gate_eval.json").read_text(encoding="utf-8"))
    assert len(cases) == 100
    (ROOT / ".tmp").mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="adaptive-eval-", dir=ROOT / ".tmp") as directory:
        settings = Settings(data_dir=Path(directory), provider="mock", gate_mode=mode, gate_cache_dir=cache_dir, requests_per_minute=1000)
        store = Store(settings.data_dir / "agent.sqlite3")
        engine = AdaptiveMemory(MemoryService(store, settings), settings)
        if mode == "bge":
            os.environ["HF_HUB_OFFLINE"] = "1"
            engine.gate.use_bge = True
            try:
                await asyncio.to_thread(engine.gate.warm, True)
            except Exception:
                raise SystemExit("BGE cache unavailable. Run python -m solvera_server warm-memory-gate first.") from None
        user = store.create_user("evaluation")['user_id']
        persona = store.rows("SELECT id FROM personas WHERE user_id=? ORDER BY rowid", (user,))[0]["id"]
        outcomes = Counter()
        rows = []
        for index, case in enumerate(cases, 1):
            conv = store.create_conversation(user, {"persona_id": persona, "purpose": "companion", "project_id": None, "title": f"case-{index}"})
            now = datetime.now(BEIJING)
            options = {"request_id": uuid.uuid4().hex, "text": case["text"], "allowed_tools": [], "algorithm": "adaptive"}
            # One synthetic run per case. Source identity and saving use the same
            # production storage transactions, but no real reply provider.
            run = store.enqueue(user, conv["id"], options, settings)
            store.claim_run()
            recent = [{"role": "user" if i == 0 else "assistant", "content": content, "created": now.timestamp(), "status": "complete"}
                      for i, content in enumerate(case.get("history", []))]
            model = FixtureModel(case)
            started = time.perf_counter()
            plan = await engine.prepare(conv, case["text"], recent, now, model, 8)
            if mode == "bge" and (plan.get("gate_notice") or plan.get("notice")):
                raise SystemExit("BGE evaluation encountered a fallback or extraction failure.")
            store.update_run(run["id"], diagnostics={"memory": plan})
            store.append(run["id"], "delta", {"text": "模拟答复"})
            store.end_run(run["id"], "completed", extraction="adaptive", summary_commit=lambda db, c, r: engine.save(db, c, r, plan))
            final = json.loads(store.owned("runs", run["id"], user)["diagnostics"])["memory"]
            called = bool(model.calls)
            assert called == plan["extraction_called"] and model.calls <= 1
            wanted = case["label"] == "extract"
            result = "tp" if called and wanted else "fp" if called else "fn" if wanted else "tn"
            outcomes[result] += 1
            rows.append({"id": index, "category": case["category"], "text": case["text"], "expected": case["label"], "called": called,
                         "method": plan["gate"], "positive": plan["positive"], "negative": plan["negative"], "result": result,
                         "saved": final.get("saved", 0), "save_error": final.get("save_error", ""), "ms": round((time.perf_counter()-started)*1000, 2)})
        tp, tn, fp, fn = [outcomes[key] for key in ("tp", "tn", "fp", "fn")]
        return {"provider": "simulated", "gate_mode": mode, "total": len(rows), "accuracy": (tp+tn)/len(rows),
                "tp": tp, "tn": tn, "fp": fp, "fn": fn, "extraction_calls": tp+fp, "rows": rows}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--mode", choices=["keyword", "bge"], default="keyword")
    parser.add_argument("--output", type=Path, help="Optional JSON report path")
    args = parser.parse_args()
    settings = Settings.from_env()
    cache = settings.gate_cache_dir or settings.data_dir / ".cache" / "memory-embeddings"
    result = asyncio.run(evaluate(args.mode, cache))
    if args.output:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(json.dumps(result, ensure_ascii=False, indent=2), encoding="utf-8")
    print(json.dumps({key: value for key, value in result.items() if key != "rows"}, ensure_ascii=False))


if __name__ == "__main__":
    main()
