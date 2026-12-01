import copy
import json
import math
import unittest

from solvera_memory import AlgorithmError, process


NOW = 2_000_000_000


def memory(mid="m1", **changes):
    return {"id": mid, "user_id": "u1", "scope": "persona", "persona_id": "a",
            "binding_id": "u1:a", "content": "Python backend development",
            "keywords": ["python", "backend", "development"], "created_at": NOW,
            "updated_at": NOW, "weight": 0.5, **changes}


def request(memories=None, **changes):
    return {"version": 1, "request_id": "event-1", "operation": "rank",
            "context": {"user_id": "u1", "persona_id": "a", "binding_id": "u1:a",
                        "session_id": "s2", "purpose": "coding", "project_id": "p1", "now": NOW},
            "query": {"text": "Python backend development"},
            "memories": [memory()] if memories is None else memories, **changes}


def result(value):
    return process(value)["result"]


class ScopeTests(unittest.TestCase):
    def test_same_persona_across_chats_and_shared_user_preferences(self):
        data = result(request([memory(session_id="s1"), memory("shared", scope="user", binding_id="u1:b")]))
        self.assertEqual({m["id"] for m in data["selected"]}, {"m1", "shared"})

    def test_hidden_memories_are_filtered_before_embedding_computation(self):
        # Deliberately malformed embeddings would fail if a hidden item were scored.
        hidden = [memory("persona-b", persona_id="b", binding_id="u1:b", embedding="private invalid vector"),
                  memory("other-user", user_id="u2", embedding="private invalid vector")]
        data = result(request(hidden + [memory()]))
        self.assertEqual([m["id"] for m in data["selected"]], ["m1"])
        self.assertNotIn("private invalid vector", json.dumps(data))

    def test_project_requires_matching_project_and_persona_allowlist(self):
        allowed = memory("project", scope="project", project_id="p1", allowed_persona_ids=["a"])
        disallowed = [memory("project-2", scope="project", project_id="p2", allowed_persona_ids=["a"]),
                      memory("not-allowed", scope="project", project_id="p1", allowed_persona_ids=["b"])]
        self.assertEqual([m["id"] for m in result(request([allowed] + disallowed))["selected"]], ["project"])

    def test_companion_excludes_project_and_raw_coding_transcript(self):
        value = request([memory("project", scope="project", project_id="p1", allowed_persona_ids=["a"]),
                         memory("raw", scope="user", source_type="coding_transcript"), memory("preference", scope="user")])
        value["context"]["purpose"] = "companion"
        self.assertEqual([m["id"] for m in result(value)["selected"]], ["preference"])

    def test_session_memory_does_not_cross_chat(self):
        self.assertEqual(result(request([memory(scope="session", session_id="s1")]))["selected"], [])

    def test_deleted_superseded_expired_and_future_are_not_retrieved(self):
        rows = [memory("deleted", status="deleted"), memory("old", status="superseded"),
                memory("expired", expires_at=NOW), memory("future", created_at=NOW + 1),
                memory("notyet", valid_from=NOW + 1)]
        data = result(request(rows))
        self.assertEqual(data["selected"], [])
        self.assertEqual(data["proposed_updates"], [])

    def test_pinned_does_not_bypass_scope_or_expiration(self):
        rows = [memory(pinned=True, expires_at=NOW), memory("b", persona_id="b", pinned=True)]
        self.assertEqual(result(request(rows))["selected"], [])

    def test_vocabulary_does_not_cross_binding(self):
        value = request(vocabulary={"user_id": "u1", "binding_id": "u1:b", "weights": {"python": 2}})
        with self.assertRaisesRegex(AlgorithmError, "vocabulary_scope_mismatch"):
            process(value)


class RankingTests(unittest.TestCase):
    def test_keyword_gate_rejects_polysemous_embedding_match(self):
        pet = memory("pet", content="User has a pet python named Monty", keywords=["python", "pet", "monty"],
                     embedding=[1, 0], embedding_model="fixture")
        value = request([pet], query={"text": "python backend development", "embedding": [1, 0], "embedding_model": "fixture"})
        self.assertEqual(result(value)["selected"], [])
        value["config"] = {"mode": "embedding"}
        self.assertEqual([m["id"] for m in result(value)["selected"]], ["pet"])

    def test_missing_embeddings_use_lexical_fallback(self):
        self.assertEqual([m["id"] for m in result(request())["selected"]], ["m1"])

    def test_different_embedding_models_are_not_compared(self):
        value = request([memory(embedding=[1, 0, 0], embedding_model="model-a")],
                        query={"text": "python backend development", "embedding": [1, 0], "embedding_model": "model-b"})
        self.assertIsNone(result(value)["ranking"][0]["semantic"])

    def test_visible_dimension_mismatch_is_explicit(self):
        value = request([memory(embedding=[1, 0, 0], embedding_model="fixture")],
                        query={"text": "python", "embedding": [1, 0], "embedding_model": "fixture"})
        with self.assertRaisesRegex(AlgorithmError, "embedding_dimension_mismatch"):
            process(value)

    def test_zero_embedding_falls_back_to_lexical(self):
        value = request([memory(embedding=[0, 0], embedding_model="fixture")],
                        query={"text": "python backend development", "embedding": [1, 0], "embedding_model": "fixture"})
        self.assertEqual(len(result(value)["selected"]), 1)

    def test_utf8_budget_includes_envelope_and_skips_large_item_without_truncation(self):
        small = memory("small", content="中文原文完整保留")
        large = memory("large", content="非常长的原文" * 500)
        record = {"id": "small", "scope": "persona", "content": small["content"], "created_at": NOW}
        budget = len(json.dumps({"memories": [record]}, ensure_ascii=False, separators=(",", ":")).encode("utf-8"))
        data = result(request([large, small], config={"budget_bytes": budget}))
        self.assertEqual(data["selected"], [record])
        self.assertEqual(data["context_utf8_bytes"], budget)
        self.assertEqual(len(data["context_json"].encode("utf-8")), budget)

    def test_affect_cannot_activate_unrelated_memory(self):
        value = request([memory(keywords=["music"], unresolved=True, arousal=1, weight=1)])
        value["context"]["purpose"] = "companion"
        self.assertEqual(result(value)["selected"], [])

    def test_top_k_and_tie_order_are_deterministic(self):
        data = result(request([memory("z"), memory("a")], config={"top_k": 1}))
        self.assertEqual([m["id"] for m in data["selected"]], ["a"])

    def test_request_is_not_mutated(self):
        value = request()
        before = copy.deepcopy(value)
        self.assertEqual(process(value), process(value))
        self.assertEqual(value, before)


class DynamicsTests(unittest.TestCase):
    def test_half_life_and_reinforcement_reference(self):
        row = memory(created_at=NOW - 30 * 86400, updated_at=NOW - 30 * 86400, weight=0.8)
        state = result(request([row]))["proposed_updates"][0]["proposed_state"]
        self.assertAlmostEqual(state["weight"], 0.5)
        self.assertEqual(state["activation_count"], 1)

    def test_unrelated_memory_decays_without_activation(self):
        row = memory(keywords=["music"], created_at=NOW - 30 * 86400, updated_at=NOW - 30 * 86400, weight=0.8)
        state = result(request([row]))["proposed_updates"][0]["proposed_state"]
        self.assertAlmostEqual(state["weight"], 0.4)
        self.assertEqual(state["activation_count"], 0)

    def test_long_term_decays_more_slowly(self):
        fields = {"created_at": NOW - 30 * 86400, "updated_at": NOW - 30 * 86400, "keywords": ["music"]}
        data = result(request([memory("short", **fields), memory("long", long_term=True, **fields)]))
        states = {u["memory_id"]: u["proposed_state"] for u in data["proposed_updates"]}
        self.assertGreater(states["long"]["weight"], states["short"]["weight"])

    def test_promotion_and_saturation(self):
        state = result(request([memory(activation_count=4, weight=0.99)]))["proposed_updates"][0]["proposed_state"]
        self.assertTrue(state["long_term"])
        self.assertEqual(state["weight"], 1)

    def test_replay_of_last_committed_event_does_not_reinforce_again(self):
        value = request()
        update = result(value)["proposed_updates"][0]
        value["memories"][0].update(update["proposed_state"])
        self.assertEqual(result(value)["proposed_updates"], [])

    def test_revision_is_exposed_for_host_compare_and_swap(self):
        update = result(request([memory(revision=7)]))["proposed_updates"][0]
        self.assertEqual(update["expected_revision"], 7)
        self.assertEqual(update["proposed_state"]["revision"], 8)


class FeedbackTests(unittest.TestCase):
    def test_helpful_and_irrelevant_adjust_attention_weights(self):
        value = request(operation="feedback", feedback=[{"memory_id": "m1", "label": "helpful"}])
        data = result(value)
        self.assertAlmostEqual(data["proposed_vocabulary"]["weights"]["python"], math.exp(0.15))
        value["feedback"][0]["label"] = "irrelevant"
        self.assertLess(result(value)["proposed_vocabulary"]["weights"]["python"], 1)
        self.assertNotIn("confidence", data["proposed_vocabulary"])

    def test_only_intersection_terms_are_learned(self):
        value = request(query={"text": "python music"}, operation="feedback", feedback=[{"memory_id": "m1", "label": "helpful"}])
        self.assertEqual(result(value)["changed_terms"], ["python"])

    def test_feedback_cannot_touch_other_persona(self):
        value = request([memory(persona_id="b", binding_id="u1:b")], operation="feedback",
                        feedback=[{"memory_id": "m1", "label": "helpful"}])
        with self.assertRaisesRegex(AlgorithmError, "feedback_memory_not_available"):
            process(value)

    def test_last_committed_feedback_is_not_applied_twice(self):
        value = request(operation="feedback", feedback=[{"memory_id": "m1", "label": "helpful"}])
        value["vocabulary"] = result(value)["proposed_vocabulary"]
        self.assertIsNone(result(value)["proposed_vocabulary"])

    def test_feedback_weights_remain_bounded(self):
        value = request(operation="feedback", config={"learning_rate": 100000},
                        feedback=[{"memory_id": "m1", "label": "helpful"}])
        self.assertEqual(result(value)["proposed_vocabulary"]["weights"]["python"], 4)


class ValidationTests(unittest.TestCase):
    def test_rejects_nonfinite_boolean_negative_and_unknown_config(self):
        for config in ({"reinforcement": float("nan")}, {"top_k": True}, {"half_life_days": -1}, {"unknown": 1}):
            with self.subTest(config=config), self.assertRaises(AlgorithmError):
                process(request(config=config))

    def test_rejects_duplicate_ids_and_future_update(self):
        for rows in ([memory(), memory()], [memory(updated_at=NOW + 1)]):
            with self.assertRaises(AlgorithmError):
                process(request(rows))

    def test_protocol_version_is_explicit(self):
        for version in (True, 2, None):
            with self.assertRaisesRegex(AlgorithmError, "unsupported_version"):
                process(request(version=version))


if __name__ == "__main__":
    unittest.main()
