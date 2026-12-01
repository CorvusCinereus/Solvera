"""OpenAI-compatible HTTP model gateway; provider credentials never enter run records."""
import asyncio
import json
import math
import re

import httpx
from .storage import DomainError


class ModelGateway:
    def __init__(self, settings, transport=None):
        self.settings = settings
        self.client = httpx.AsyncClient(timeout=httpx.Timeout(settings.model_timeout, connect=10),
                                        follow_redirects=False, transport=transport)

    async def close(self):
        await self.client.aclose()

    def body(self, messages, tools, stream):
        if not self.settings.api_key:
            raise DomainError("model_key_not_configured", 503)
        body = {"model": self.settings.model, "messages": messages, "stream": stream,
                "max_tokens": self.settings.max_output_tokens, **self.settings.extra_body}
        if tools:
            body.update(tools=tools, tool_choice="auto")
        return body

    async def stream(self, messages, tools):
        body = self.body(messages, tools, True)
        calls = {}
        finished = False
        try:
            async with self.client.stream("POST", self.settings.base_url + "/chat/completions",
                    headers={"Authorization": "Bearer " + self.settings.api_key}, json=body) as response:
                response.raise_for_status()
                async for line in response.aiter_lines():
                    if not line.startswith("data:"):
                        continue
                    raw = line[5:].strip()
                    if raw == "[DONE]":
                        finished = True
                        break
                    data = json.loads(raw)
                    if data.get("error"):
                        raise DomainError("model_stream_error", 502)
                    if data.get("model"):
                        yield {"type": "model", "model": str(data["model"])[:300]}
                    if isinstance(data.get("usage"), dict):
                        yield {"type": "usage", "usage": {k: v for k, v in data["usage"].items() if k in ("prompt_tokens", "completion_tokens", "total_tokens") and type(v) is int}}
                    for choice in data.get("choices", []):
                        delta = choice.get("delta", {})
                        if isinstance(delta.get("content"), str) and delta["content"]:
                            yield {"type": "delta", "text": delta["content"]}
                        for part in delta.get("tool_calls", []):
                            index = part.get("index")
                            if type(index) is not int or not 0 <= index < 16:
                                raise DomainError("invalid_model_tool_calls", 502)
                            call = calls.setdefault(index, {"id": "", "type": "function", "function": {"name": "", "arguments": ""}})
                            call["id"] += part.get("id") or ""
                            function = part.get("function") or {}
                            call["function"]["name"] += function.get("name") or ""
                            call["function"]["arguments"] += function.get("arguments") or ""
                            if len(call["function"]["arguments"]) > 16000 or len(call["function"]["name"]) > 100:
                                raise DomainError("model_tool_call_too_large", 502)
                        if choice.get("finish_reason"):
                            if choice["finish_reason"] not in ("stop", "tool_calls"):
                                raise DomainError("model_output_incomplete", 502)
                            finished = True
            if not finished:
                raise DomainError("model_stream_interrupted", 502)
            if calls:
                values = [calls[index] for index in sorted(calls)]
                if any(not c["id"] or not c["function"]["name"] for c in values):
                    raise DomainError("invalid_model_tool_calls", 502)
                yield {"type": "tools", "calls": values}
        except httpx.TimeoutException:
            raise DomainError("model_timeout", 504) from None
        except httpx.HTTPStatusError as exc:
            code = exc.response.status_code
            raise DomainError("model_auth_failed" if code in (401, 403) else "model_http_error", 502) from None
        except (httpx.HTTPError, ValueError, KeyError, TypeError):
            raise DomainError("model_protocol_error", 502) from None

    async def extract(self, text):
        messages = [{"role": "system", "content": '只从用户原文提取明确、未来有用的信息。拒绝问题、假设、引用、一次性情绪。最多8条。返回JSON {"memories":[{"content":"简洁事实","evidence":"逐字原文","scope":"user或persona或project"}]}。user仅用于通用偏好和明确身份，其他使用persona或project。'},
                    {"role": "user", "content": text}]
        try:
            response = await self.client.post(self.settings.base_url + "/chat/completions",
                headers={"Authorization": "Bearer " + self.settings.api_key}, json=self.body(messages, [], False))
            response.raise_for_status()
            raw = response.json()["choices"][0]["message"]["content"]
            raw = re.sub(r"^```(?:json)?\s*|\s*```$", "", raw.strip())
            return json.loads(raw)["memories"]
        except (httpx.HTTPError, ValueError, KeyError, TypeError, AttributeError):
            raise DomainError("memory_model_extraction_failed", 502) from None

    async def plan_memory(self, instructions, payload):
        messages = [{"role": "system", "content": instructions},
                    {"role": "user", "content": json.dumps(payload, ensure_ascii=False, separators=(",", ":"))}]
        try:
            response = await self.client.post(self.settings.base_url + "/chat/completions",
                headers={"Authorization": "Bearer " + self.settings.api_key}, json=self.body(messages, [], False))
            response.raise_for_status()
            choice = response.json()["choices"][0]
            if choice.get("finish_reason") not in (None, "stop"):
                raise ValueError("incomplete memory plan")
            raw = re.sub(r"^```(?:json)?\s*|\s*```$", "", choice["message"]["content"].strip())
            return json.loads(raw)
        except (httpx.HTTPError, ValueError, KeyError, TypeError, AttributeError, IndexError):
            raise DomainError("summary_plan_failed", 502) from None

    async def extract_adaptive(self, instructions, payload):
        return await self.plan_memory(instructions, payload)


class MockModel:
    """Explicit offline demonstration; never reported as a real LLM."""
    async def close(self):
        pass

    async def stream(self, messages, tools):
        yield {"type": "model", "model": "mock-offline-demo"}
        if messages[-1]["role"] == "tool":
            text = "【模拟模型】工具结果：" + messages[-1]["content"]
        else:
            query = messages[-1]["content"]
            expression = re.fullmatch(r"(?:计算|calculate)\s+([0-9.\s+*/()%\-]+)", query, re.I)
            if expression and any(t["function"]["name"] == "calculator" for t in tools):
                yield {"type": "tools", "calls": [{"id": "mock-calculator", "type": "function", "function": {"name": "calculator", "arguments": json.dumps({"expression": expression.group(1)})}}]}
                return
            drawing = re.match(r"^(?:生成图片[：:\s]*|画一张\s*|generate image[：:\s]+)(.+)$", query, re.I | re.S)
            if drawing and any(t["function"]["name"] == "generate_image" for t in tools):
                yield {"type": "tools", "calls": [{"id": "mock-image", "type": "function", "function": {"name": "generate_image", "arguments": json.dumps({"prompt": drawing.group(1)}, ensure_ascii=False)}}]}
                return
            text = "【模拟模型；不代表真实模型能力】收到：" + query + "\n参考资料：" + messages[1]["content"]
        for offset in range(0, len(text), 80):
            await asyncio.sleep(0)
            yield {"type": "delta", "text": text[offset:offset + 80]}

    async def extract(self, text):
        return []

    async def plan_memory(self, instructions, payload):
        from .summary_memory import mock_plan
        return mock_plan(payload)

    async def extract_adaptive(self, instructions, payload):
        from .adaptive_memory import mock_extract
        return mock_extract(payload)


class EmbeddingGateway:
    def __init__(self, settings, transport=None):
        import hashlib
        self.settings = settings
        self.signature = hashlib.sha256((settings.embedding_base + "|" + settings.embedding_model).encode()).hexdigest()
        self.client = httpx.AsyncClient(timeout=30, follow_redirects=False, transport=transport)

    async def close(self):
        await self.client.aclose()

    async def embed(self, texts):
        try:
            response = await self.client.post(self.settings.embedding_base + "/embeddings",
                headers={"Authorization": "Bearer " + self.settings.embedding_key}, json={"model": self.settings.embedding_model, "input": texts})
            response.raise_for_status()
            rows = sorted(response.json()["data"], key=lambda row: row["index"])
            if not rows or [row["index"] for row in rows] != list(range(len(texts))):
                raise ValueError()
            vectors = [row["embedding"] for row in rows]
            dimension = len(vectors[0])
            if not dimension or any(len(v) != dimension or not any(v) or not all(type(x) in (int, float) and math.isfinite(x) for x in v) for v in vectors):
                raise ValueError()
            return vectors
        except (httpx.HTTPError, ValueError, KeyError, TypeError):
            raise DomainError("embedding_failed", 502) from None
