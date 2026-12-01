import ast
import asyncio
import hashlib
from datetime import datetime
import json
import math
from pathlib import Path
import secrets
import time
from zoneinfo import ZoneInfo

from pydantic import Field, ValidationError
import yaml
from .schemas import Strict, ImagePrompt
from .storage import DomainError, encode, token_hash, uid


class Calculate(Strict):
    expression: str = Field(min_length=1, max_length=300)


class CurrentTime(Strict):
    timezone: str = "Asia/Shanghai"


class SearchMemory(Strict):
    query: str = Field(min_length=1, max_length=2000)


class CodingTask(Strict):
    task: str = Field(min_length=1, max_length=8000)


def calculate(expression):
    tree = ast.parse(expression, mode="eval")
    if len(list(ast.walk(tree))) > 60:
        raise ValueError("expression_too_complex")
    def visit(node):
        if isinstance(node, ast.Expression):
            value = visit(node.body)
        elif isinstance(node, ast.Constant) and type(node.value) in (int, float):
            value = node.value
        elif isinstance(node, ast.UnaryOp) and isinstance(node.op, (ast.UAdd, ast.USub)):
            value = visit(node.operand) * (-1 if isinstance(node.op, ast.USub) else 1)
        elif isinstance(node, ast.BinOp):
            left, right = visit(node.left), visit(node.right)
            if isinstance(node.op, ast.Add): value = left + right
            elif isinstance(node.op, ast.Sub): value = left - right
            elif isinstance(node.op, ast.Mult): value = left * right
            elif isinstance(node.op, ast.Div): value = left / right
            elif isinstance(node.op, ast.FloorDiv): value = left // right
            elif isinstance(node.op, ast.Mod): value = left % right
            elif isinstance(node.op, ast.Pow) and abs(right) <= 12: value = left ** right
            else: raise ValueError("operator_not_allowed")
        else:
            raise ValueError("expression_not_allowed")
        if not isinstance(value, (int, float)) or not math.isfinite(value) or abs(value) > 1e15:
            raise ValueError("numeric_limit")
        return value
    return visit(tree)


class Tools:
    DEFINITIONS = {
        "calculator": ("计算有限的数字算术表达式，不执行代码。", Calculate),
        "current_time": ("获取UTC或北京时间。", CurrentTime),
        "memory_search": ("在当前账号、人格和项目范围内进一步检索记忆。", SearchMemory),
        "delegate_coding": ("委托用户明确授权的桌面设备执行编程任务；任务在桌面执行器中运行。", CodingTask),
        "generate_image": ("用户明确要求生成图片时，提交独立 FLUX 文生图任务，返回任务 ID 和当前状态。排队不代表生成完成。", ImagePrompt),
    }

    def __init__(self, store, memory, images=None):
        self.store, self.memory, self.images = store, memory, images
        self.skills = []
        for path in sorted((Path(__file__).parent / "skills").glob("*/SKILL.md")):
            text = path.read_text(encoding="utf-8")
            _, header, body = text.split("---", 2)
            meta = yaml.safe_load(header)
            self.skills.append({"name": meta["name"], "description": meta["description"], "body": body.strip()})

    def schemas(self, allowed):
        return [{"type": "function", "function": {"name": name, "description": self.DEFINITIONS[name][0],
                "parameters": self.DEFINITIONS[name][1].model_json_schema()}} for name in dict.fromkeys(allowed)]

    def skill_context(self, allowed):
        activated = {"basic-assistance"}
        if "memory_search" in allowed: activated.add("memory-awareness")
        if "delegate_coding" in allowed: activated.add("coding-delegation")
        if "generate_image" in allowed: activated.add("image-generation")
        return [{"name": s["name"], "instructions": s["body"]} for s in self.skills if s["name"] in activated]

    async def execute(self, run, conversation, call, allowed):
        name = call["function"]["name"]
        if name not in allowed or name not in self.DEFINITIONS:
            return {"error": "tool_not_allowed"}
        try:
            raw = json.loads(call["function"]["arguments"])
            args = self.DEFINITIONS[name][1].model_validate(raw)
            if name == "calculator":
                return {"result": calculate(args.expression)}
            if name == "current_time":
                if args.timezone not in ("UTC", "Asia/Shanghai"):
                    return {"error": "timezone_not_allowed"}
                return {"time": datetime.now(ZoneInfo(args.timezone)).isoformat()}
            if name == "memory_search":
                if json.loads(run["input"]).get("algorithm") == "adaptive":
                    selected, _, _ = self.memory.adaptive.recall(conversation, args.query, datetime.fromtimestamp(run["created"], ZoneInfo("Asia/Shanghai")), 5)
                    return {"memories": selected}
                result = await self.memory.rank(conversation, args.query, run["id"] + ":search:" + call["id"], {"top_k": 5, "budget_bytes": self.memory.settings.memory_budget_bytes})
                return {"memories": result["selected"]}
            if name == "delegate_coding":
                return await self.delegate(run, call["id"], args.task)
            if name == "generate_image":
                if not self.images or not self.images.enabled:
                    raise DomainError("image_generation_disabled", 503)
                key = "tool:" + run["id"] + ":" + hashlib.sha256(call["id"].encode()).hexdigest()
                job = self.images.enqueue(run["user_id"], conversation["id"], args.model_dump(), key, run_id=run["id"])
                self.store.append(run["id"], "image_task", {"image_id": job["id"], "status": job["status"], "model": job["model"], "mock": job["mock"]})
                return {"image_id": job["id"], "status": job["status"], "status_url": job["status_url"], "file_url": job["file_url"], "mock": job["mock"]}
        except (ValueError, TypeError, SyntaxError, OverflowError, ZeroDivisionError, ValidationError):
            return {"error": "invalid_tool_arguments"}
        except DomainError as exc:
            return {"error": exc.code}

    async def delegate(self, run, call_id, prompt):
        options = json.loads(run["input"])
        device = self.store.owned("devices", options["device_id"], run["user_id"])
        with self.store.connect(True) as db:
            db.execute("INSERT OR IGNORE INTO device_tasks(id,user_id,device_id,run_id,call_id,status,prompt,created) VALUES(?,?,?,?,?,'queued',?,?)",
                       (uid(), run["user_id"], device["id"], run["id"], call_id, prompt, time.time()))
            task = db.execute("SELECT * FROM device_tasks WHERE run_id=? AND call_id=?", (run["id"], call_id)).fetchone()
        self.store.append(run["id"], "device_task", {"task_id": task["id"], "device_id": device["id"]})
        while True:
            row = self.store.rows("SELECT * FROM device_tasks WHERE id=?", (task["id"],))[0]
            if row["status"] in ("completed", "failed", "cancelled"):
                return {"status": row["status"], "result": row["result"]}
            if row["status"] == "running" and row["lease_until"] < time.time():
                with self.store.connect(True) as db:
                    db.execute("UPDATE device_tasks SET status='failed',result='device_lease_expired' WHERE id=? AND status='running'", (task["id"],))
            active = self.store.rows("SELECT status FROM runs WHERE id=?", (run["id"],))[0]["status"]
            if active != "running":
                raise DomainError("run_not_active", 409)
            await asyncio.sleep(0.2)

    def claim_device_task(self, device):
        claim = secrets.token_urlsafe(32)
        with self.store.connect(True) as db:
            db.execute("UPDATE device_tasks SET status='failed',result='device_lease_expired' WHERE device_id=? AND status='running' AND lease_until<?", (device["id"], time.time()))
            row = db.execute("SELECT t.* FROM device_tasks t JOIN runs r ON r.id=t.run_id WHERE t.device_id=? AND t.status='queued' AND r.status='running' ORDER BY t.created LIMIT 1", (device["id"],)).fetchone()
            if not row:
                return None
            db.execute("UPDATE device_tasks SET status='running',claim_hash=?,lease_until=? WHERE id=?", (token_hash(claim), time.time() + 60, row["id"]))
            return {"id": row["id"], "run_id": row["run_id"], "task": row["prompt"], "claim_token": claim, "lease_seconds": 60}

    def device_result(self, device, task_id, claim, success=None, result=""):
        with self.store.connect(True) as db:
            task = db.execute("SELECT * FROM device_tasks WHERE id=? AND device_id=? AND user_id=?", (task_id, device["id"], device["user_id"])).fetchone()
            if not task:
                raise DomainError("not_found", 404)
            if not task["claim_hash"] or not secrets.compare_digest(task["claim_hash"], token_hash(claim)):
                raise DomainError("invalid_task_claim", 403)
            if task["status"] in ("completed", "failed") and success is not None:
                return {"status": task["status"], "already_recorded": True}
            if task["status"] != "running" or task["lease_until"] < time.time():
                raise DomainError("task_not_active", 409)
            if success is None:
                db.execute("UPDATE device_tasks SET lease_until=? WHERE id=?", (time.time() + 60, task_id))
                return {"status": "running"}
            status = "completed" if success else "failed"
            db.execute("UPDATE device_tasks SET status=?,result=? WHERE id=?", (status, result, task_id))
            return {"status": status}
