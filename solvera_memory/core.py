"""Versioned JSON-in/JSON-out memory ranking and feedback reference policy.

There is no database, clock, network or model call here. All state belongs to the
host, which must authorize inputs, deduplicate events and commit with revisions.
"""

import json
import math

from .text import affect_hints, cosine, keywords, normalize, tokens, weighted_jaccard


DEFAULTS = {
    "mode": "hybrid", "semantic_weight": 0.6, "keyword_threshold": 0.2,
    "activation_threshold": 0.25, "half_life_days": 30.0,
    "long_term_half_life_days": 180.0, "reinforcement": 0.1,
    "long_term_after": 5, "pinned_floor": 0.8, "affect_bonus": 0.05,
    "top_k": 5, "budget_bytes": 12000, "learning_rate": 0.15,
}


class AlgorithmError(ValueError):
    """Stable, non-sensitive error code; never include input content."""


def _object(value):
    if not isinstance(value, dict):
        raise AlgorithmError("expected_object")
    return value


def _string(value, empty=False):
    if not isinstance(value, str) or (not empty and not value.strip()):
        raise AlgorithmError("expected_string")
    return value


def _number(value, low=0.0, high=float("inf")):
    try:
        valid = not isinstance(value, bool) and isinstance(value, (int, float)) and math.isfinite(value) and low <= value <= high
    except OverflowError:
        valid = False
    if not valid:
        raise AlgorithmError("invalid_number")
    return value


def _integer(value, low=0):
    if isinstance(value, bool) or not isinstance(value, int) or value < low:
        raise AlgorithmError("invalid_integer")
    return value


def _boolean(value):
    if not isinstance(value, bool):
        raise AlgorithmError("invalid_boolean")
    return value


def _strings(value):
    if not isinstance(value, list):
        raise AlgorithmError("expected_array")
    return [_string(item) for item in value]


def _embedding(value):
    if value is None:
        return None
    if not isinstance(value, list) or not value:
        raise AlgorithmError("invalid_embedding")
    return [_number(item, -float("inf")) for item in value]


def _configuration(raw):
    raw = _object(raw)
    if set(raw) - set(DEFAULTS):
        raise AlgorithmError("unknown_configuration")
    config = DEFAULTS | raw
    if config["mode"] not in ("hybrid", "keyword", "embedding"):
        raise AlgorithmError("invalid_mode")
    for key in ("semantic_weight", "keyword_threshold", "activation_threshold", "reinforcement", "pinned_floor", "affect_bonus"):
        _number(config[key], 0, 1)
    for key in ("half_life_days", "long_term_half_life_days", "learning_rate"):
        if _number(config[key]) <= 0:
            raise AlgorithmError("invalid_positive_number")
    for key in ("top_k", "budget_bytes", "long_term_after"):
        _integer(config[key], 1)
    return config


def _context(raw):
    raw = _object(raw)
    for key in ("user_id", "persona_id", "binding_id", "session_id"):
        _string(raw.get(key))
    if raw.get("purpose") not in ("companion", "coding", "work"):
        raise AlgorithmError("invalid_purpose")
    _string(raw.get("project_id", ""), empty=True)
    _number(raw.get("now"))
    return raw


def _vocabulary(raw, context):
    raw = _object(raw)
    if raw.get("user_id") != context["user_id"] or raw.get("binding_id") != context["binding_id"]:
        raise AlgorithmError("vocabulary_scope_mismatch")
    _integer(raw.get("revision", 0))
    _string(raw.get("last_event_id", ""), empty=True)
    weights = _object(raw.get("weights", {}))
    for word, value in weights.items():
        if not isinstance(word, str) or normalize(word) != word or not word:
            raise AlgorithmError("invalid_vocabulary_term")
        _number(value, 0.25, 4.0)
    return raw, weights


def _visible(memory, context):
    """Host-authorized scope is an invariant, not part of relevance scoring."""
    if memory.get("user_id") != context["user_id"]:
        return "different_user"
    if memory.get("status", "active") != "active":
        return "inactive"
    if memory.get("source_type") == "coding_transcript":
        return "raw_coding_transcript"
    scope = memory.get("scope")
    if scope == "persona":
        if memory.get("binding_id") != context["binding_id"] or memory.get("persona_id") != context["persona_id"]:
            return "different_persona_binding"
    elif scope == "project":
        if context["purpose"] == "companion":
            return "project_excluded_from_companion"
        if not context.get("project_id") or memory.get("project_id") != context["project_id"]:
            return "different_project"
        if context["persona_id"] not in _strings(memory.get("allowed_persona_ids", [])):
            return "project_persona_not_allowed"
    elif scope == "session":
        if (memory.get("session_id") != context["session_id"] or memory.get("binding_id") != context["binding_id"]
                or memory.get("persona_id") != context["persona_id"]):
            return "different_session"
    elif scope != "user":
        return "invalid_scope"
    channels = _strings(memory.get("purposes", ["companion", "coding", "work"]))
    if context["purpose"] not in channels:
        return "different_purpose"
    created = _number(memory.get("created_at"))
    if created > context["now"]:
        return "future_memory"
    for key in ("expires_at", "valid_until"):
        if memory.get(key) is not None and _number(memory[key]) <= context["now"]:
            return "expired"
    if _number(memory.get("valid_from", created)) > context["now"]:
        return "not_yet_valid"
    return None


def _memory_fields(memory, now):
    _string(memory.get("content"))
    _number(memory.get("weight", 0.5), 0, 1)
    updated = _number(memory.get("updated_at", memory["created_at"]))
    if updated < memory["created_at"] or updated > now:
        raise AlgorithmError("invalid_memory_timestamp")
    _integer(memory.get("revision", 0))
    _integer(memory.get("activation_count", 0))
    _boolean(memory.get("long_term", False))
    _boolean(memory.get("pinned", False))
    _boolean(memory.get("unresolved", False))
    _number(memory.get("emotional_valence", 0), -1, 1)
    _number(memory.get("arousal", 0), 0, 1)
    _string(memory.get("last_event_id", ""), empty=True)


def _query(raw, weights):
    raw = _object(raw)
    text = _string(raw.get("text"), empty=True)
    embedding = _embedding(raw.get("embedding"))
    if embedding is not None:
        _string(raw.get("embedding_model"))
    return text, set(tokens(text, weights)), embedding


def _semantic(query, query_embedding, memory):
    if query_embedding is None or memory.get("embedding") is None:
        return None
    query_model = _string(query.get("embedding_model"))
    memory_model = _string(memory.get("embedding_model"))
    if query_model != memory_model:
        return None
    embedding = _embedding(memory["embedding"])
    try:
        value = cosine(query_embedding, embedding)
    except ValueError:
        raise AlgorithmError("embedding_dimension_mismatch") from None
    return None if value is None else max(0.0, value)


def _memory_tokens(memory, weights):
    # Host-supplied curated keywords are supported; they are not trusted facts.
    if "keywords" in memory:
        return {token for word in _strings(memory["keywords"]) for token in tokens(word, weights)}
    return set(tokens(memory["content"], weights))


def _relevance(lexical, semantic, config):
    if config["mode"] == "keyword":
        return lexical, lexical > config["activation_threshold"]
    if config["mode"] == "embedding":
        score = semantic if semantic is not None else 0.0
        return score, score > config["activation_threshold"]
    score = lexical if semantic is None else config["semantic_weight"] * semantic + (1 - config["semantic_weight"]) * lexical
    return score, lexical > config["keyword_threshold"] and score > config["activation_threshold"]


def _snapshot(memory, context, event_id, activated, config):
    weight = memory.get("weight", 0.5)
    count = memory.get("activation_count", 0)
    long_term = memory.get("long_term", False)
    if memory.get("last_event_id") == event_id:
        return weight, None
    half_life = config["long_term_half_life_days"] if long_term else config["half_life_days"]
    elapsed_days = (context["now"] - memory.get("updated_at", memory["created_at"])) / 86400
    decayed = weight * 2 ** (-elapsed_days / half_life)
    if memory.get("pinned", False):
        decayed = max(decayed, config["pinned_floor"])
    updated_weight = min(1.0, decayed + config["reinforcement"] * activated)
    updated_count = count + int(activated)
    state = {"weight": updated_weight, "activation_count": updated_count,
             "long_term": long_term or updated_count >= config["long_term_after"],
             "updated_at": context["now"], "last_event_id": event_id,
             "revision": memory.get("revision", 0) + 1}
    return decayed, {"memory_id": memory["id"], "expected_revision": memory.get("revision", 0), "proposed_state": state}


def _context_json(selected):
    return json.dumps({"memories": selected}, ensure_ascii=False, separators=(",", ":"), allow_nan=False)


def _rank(request, context, vocabulary, config, event_id):
    _, query_tokens, query_embedding = _query(request.get("query"), vocabulary)
    memories = request.get("memories")
    if not isinstance(memories, list):
        raise AlgorithmError("expected_array")
    seen, eligible, excluded, updates = set(), [], [], []
    for raw in memories:
        memory = _object(raw)
        mid = _string(memory.get("id"))
        if mid in seen:
            raise AlgorithmError("duplicate_memory_id")
        seen.add(mid)
        reason = _visible(memory, context)
        if reason:
            excluded.append({"memory_id": mid, "reason": reason})
            continue
        _memory_fields(memory, context["now"])
        lexical = weighted_jaccard(query_tokens, _memory_tokens(memory, vocabulary), vocabulary)
        semantic = _semantic(request["query"], query_embedding, memory)
        relevance, activated = _relevance(lexical, semantic, config)
        decayed, update = _snapshot(memory, context, event_id, activated, config)
        if update:
            updates.append(update)
        affect = config["affect_bonus"] * memory.get("arousal", 0) if context["purpose"] == "companion" and memory.get("unresolved", False) else 0.0
        score = relevance * (0.5 + 0.5 * decayed) + (affect if activated else 0.0)
        eligible.append({"id": mid, "memory": memory, "score": score, "activated": activated,
                         "lexical": lexical, "semantic": semantic, "relevance": relevance,
                         "weight_before_reinforcement": decayed, "affect_bonus": affect if activated else 0.0})
    eligible.sort(key=lambda item: (-item["score"], item["id"]))
    selected, ranking = [], []
    if len(_context_json([]).encode("utf-8")) > config["budget_bytes"]:
        raise AlgorithmError("budget_below_envelope_size")
    for item in eligible:
        memory = item["memory"]
        record = {"id": memory["id"], "scope": memory["scope"], "content": memory["content"],
                  "created_at": memory["created_at"]}
        reason = "below_gate"
        if item["activated"]:
            if len(selected) >= config["top_k"]:
                reason = "top_k"
            elif len(_context_json(selected + [record]).encode("utf-8")) > config["budget_bytes"]:
                reason = "budget"
            else:
                selected.append(record)
                reason = "selected"
        ranking.append({key: value for key, value in item.items() if key != "memory"} | {"selection": reason})
    serialized = _context_json(selected)
    return {"selected": selected, "ranking": ranking, "excluded": excluded,
            "proposed_updates": updates, "context_json": serialized,
            "context_utf8_bytes": len(serialized.encode("utf-8")),
            "query_keywords": sorted(query_tokens), "budget_unit": "utf8_bytes"}


def _feedback(request, context, vocab_state, weights, config, event_id):
    # Explicit utility feedback changes attention weights, never factual confidence.
    if vocab_state.get("last_event_id") == event_id:
        return {"changed_terms": [], "proposed_vocabulary": None, "duplicate_last_event": True}
    _, query_tokens, _ = _query(request.get("query"), weights)
    memories = request.get("memories")
    feedback = request.get("feedback")
    if not isinstance(memories, list) or not isinstance(feedback, list):
        raise AlgorithmError("expected_array")
    by_id = {}
    for memory in memories:
        memory = _object(memory)
        mid = _string(memory.get("id"))
        if mid in by_id:
            raise AlgorithmError("duplicate_memory_id")
        by_id[mid] = memory
    changes, seen = {}, set()
    for item in feedback:
        item = _object(item)
        mid = _string(item.get("memory_id"))
        if mid in seen:
            raise AlgorithmError("duplicate_feedback")
        seen.add(mid)
        if item.get("label") not in ("helpful", "irrelevant"):
            raise AlgorithmError("invalid_feedback_label")
        memory = by_id.get(mid)
        if memory is None or _visible(memory, context):
            raise AlgorithmError("feedback_memory_not_available")
        _memory_fields(memory, context["now"])
        direction = 1 if item["label"] == "helpful" else -1
        for word in query_tokens & _memory_tokens(memory, weights):
            changes[word] = changes.get(word, 0) + direction
    updated = dict(weights)
    for word, signal in changes.items():
        # Clamp the exponent as well as the final weight for large batches.
        exponent = max(-20, min(20, config["learning_rate"] * signal))
        updated[word] = max(0.25, min(4.0, updated.get(word, 1.0) * math.exp(exponent)))
    state = {"user_id": context["user_id"], "binding_id": context["binding_id"], "weights": updated,
             "revision": vocab_state.get("revision", 0) + 1, "last_event_id": event_id}
    return {"changed_terms": sorted(word for word in changes if updated[word] != weights.get(word, 1.0)),
            "expected_revision": vocab_state.get("revision", 0), "proposed_vocabulary": state,
            "duplicate_last_event": False}


def process(request):
    """Return a proposal without mutating the supplied snapshot."""
    request = _object(request)
    if type(request.get("version")) is not int or request["version"] != 1:
        raise AlgorithmError("unsupported_version")
    event_id = _string(request.get("request_id"))
    operation = request.get("operation")
    config = _configuration(request.get("config", {}))
    if operation == "analyze":
        text = _string(request.get("text"), empty=True)
        result = {"keywords": keywords(text), "affect_hints": affect_hints(text),
                  "method": "dictionary-and-bigrams-v1"}
    elif operation in ("rank", "feedback"):
        context = _context(request.get("context"))
        empty_vocab = {"user_id": context["user_id"], "binding_id": context["binding_id"], "weights": {}}
        vocab_state, weights = _vocabulary(request.get("vocabulary", empty_vocab), context)
        if operation == "rank":
            result = _rank(request, context, weights, config, event_id)
        else:
            result = _feedback(request, context, vocab_state, weights, config, event_id)
    else:
        raise AlgorithmError("unsupported_operation")
    return {"version": 1, "request_id": event_id, "ok": True,
            "algorithm_version": "solvera-reference-v1", "result": result}
