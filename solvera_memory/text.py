"""Deterministic bilingual lexical baselines, not trained language classifiers."""

import math
import re
import unicodedata
from collections import Counter


STOPWORDS = set("a an the and or to of for is are be i me my you your user uses has have with in on it this that please remember".split())
STOPWORDS.update({"我", "你", "的", "了", "是", "在", "和", "也", "都", "一个", "这个", "那个", "请", "帮我", "用户", "喜欢", "使用", "记住"})
ZH_WORDS = set("编程 代码 开发 后端 前端 数据库 项目 方案 测试 算法 记忆 人格 工作 文档 日历 邮件 详细 简洁 解释 学习 整理 排错 部署 称呼 昵称 约定 开心 难过 焦虑 担心 生气 失落 兴奋 今天 明天 最近 以后 杭州 苏州 宠物 蟒蛇".split())
TOKEN = re.compile(r"[a-z0-9]+(?:[._-][a-z0-9]+)*[+#]*|[\u3400-\u9fff]+")
HAN = re.compile(r"^[\u3400-\u9fff]+$")
EMOTIONS = {
    "开心": (1, 0.5), "高兴": (1, 0.5), "兴奋": (1, 0.8),
    "难过": (-1, 0.4), "失落": (-1, 0.4), "焦虑": (-1, 0.7),
    "担心": (-1, 0.5), "生气": (-1, 0.8),
}


def normalize(text):
    return unicodedata.normalize("NFKC", text).casefold().strip()


def _han_tokens(run, dictionary):
    """Longest dictionary match; unknown spans fall back to character bigrams."""
    position = 0
    unknown = ""
    while position < len(run):
        match = next((run[position:position + size] for size in range(min(12, len(run) - position), 0, -1)
                      if run[position:position + size] in dictionary), None)
        if match:
            if unknown:
                yield from ([unknown] if len(unknown) == 1 else [unknown[i:i + 2] for i in range(len(unknown) - 1)])
                unknown = ""
            yield match
            position += len(match)
        else:
            unknown += run[position]
            position += 1
    if unknown:
        yield from ([unknown] if len(unknown) == 1 else [unknown[i:i + 2] for i in range(len(unknown) - 1)])


def tokens(text, dictionary=()):
    lexicon = ZH_WORDS | STOPWORDS | {normalize(word) for word in dictionary if HAN.fullmatch(normalize(word))}
    result = []
    for token in TOKEN.findall(normalize(text)):
        parts = _han_tokens(token, lexicon) if HAN.fullmatch(token) else [token]
        result.extend(part for part in parts if part not in STOPWORDS and len(part) > 1)
    return result


def keywords(text, weights=None, limit=12):
    weights = weights or {}
    counts = Counter(tokens(text, weights))
    ranked = sorted(counts, key=lambda word: (-counts[word] * weights.get(word, 1.0), word))
    return ranked[:limit]


def weighted_jaccard(left, right, weights=None):
    weights = weights or {}
    left, right = set(left), set(right)
    union = left | right
    if not union:
        return 0.0
    return math.fsum(weights.get(word, 1.0) for word in sorted(left & right)) / math.fsum(weights.get(word, 1.0) for word in sorted(union))


def cosine(left, right):
    """Scale first to avoid overflow for otherwise valid finite inputs."""
    if len(left) != len(right):
        raise ValueError("embedding_dimension_mismatch")
    scale_left, scale_right = max(map(abs, left), default=0), max(map(abs, right), default=0)
    if not scale_left or not scale_right:
        return None
    left = [value / scale_left for value in left]
    right = [value / scale_right for value in right]
    value = math.fsum(a * b for a, b in zip(left, right)) / math.sqrt(math.fsum(a * a for a in left) * math.fsum(b * b for b in right))
    return max(-1.0, min(1.0, value))


def affect_hints(text):
    """Report surface cues only. They are not assertions about the user's mood."""
    signals = []
    for word, (valence, arousal) in EMOTIONS.items():
        for match in re.finditer(re.escape(word), text):
            prefix = text[max(0, match.start() - 3):match.start()]
            negated = bool(re.search(r"(?:不|没|没有|并非|不是)(?:太|很|那么|特别)?$", prefix))
            signals.append({"term": word, "start": match.start(), "end": match.end(),
                            "negated": negated, "valence_hint": 0 if negated else valence,
                            "arousal_hint": 0 if negated else arousal})
    return {"method": "lexicon-baseline-v1", "user_state_inferred": False,
            "signals": sorted(signals, key=lambda signal: signal["start"])}
