"""Command-line example using the reusable HTTP client, without model API keys."""
import argparse
import os
from pathlib import Path
import sys

if __package__ in (None, ""):
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from solvera_server.client import AgentClient, AgentClientError


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("text", nargs="?", default="你好")
    parser.add_argument("--server", default=os.getenv("SOLVERA_SERVER_URL", "http://127.0.0.1:8000"))
    parser.add_argument("--conversation", help="Reuse a previously returned conversation ID")
    parser.add_argument("--persona-index", type=int, default=0)
    parser.add_argument("--persona-id")
    parser.add_argument("--purpose", default="companion", choices=("companion", "coding", "work"))
    projects = parser.add_mutually_exclusive_group()
    projects.add_argument("--project", help="Existing project ID")
    projects.add_argument("--create-project", metavar="NAME")
    parser.add_argument("--request-id", help="Reuse if a previous submission was interrupted")
    parser.add_argument("--run-id", help="Resume an existing run without submitting a new prompt")
    parser.add_argument("--after", type=int, default=0, help="Last fully received event cursor")
    parser.add_argument("--algorithm", default="adaptive", choices=("adaptive", "summary", "hybrid", "keyword", "embedding"))
    parser.add_argument("--context-mode", default="selective", choices=("selective", "full"))
    parser.add_argument("--top-k", type=int, default=8)
    parser.add_argument("--recent-turns", type=int, default=None, help="Limit current-chat history (adaptive/summary default: all)")
    parser.add_argument("--allow-image", action="store_true", help="Allow the Agent to submit image generation jobs this turn")
    args = parser.parse_args()
    token = os.getenv("SOLVERA_USER_TOKEN", "")
    if not token:
        parser.error("Set SOLVERA_USER_TOKEN to your Agent user token")
    if args.after < 0 or args.after and not args.run_id:
        parser.error("Use --after with --run-id and a nonnegative event cursor")
    try:
        with AgentClient(args.server, token) as client:
            if args.run_id:
                run = client.get_run(args.run_id)
                conversation_id = run["conversation_id"]
            else:
                if args.conversation:
                    conversation_id = args.conversation
                else:
                    persona_id = args.persona_id
                    if not persona_id:
                        personas = client.list_personas()
                        if not 0 <= args.persona_index < len(personas):
                            parser.error("Persona index is out of range")
                        persona_id = personas[args.persona_index]["id"]
                    project_id = client.create_project(args.create_project)["id"] if args.create_project else args.project
                    conversation_id = client.create_conversation(persona_id, purpose=args.purpose, project_id=project_id)["id"]
                print("Conversation:", conversation_id, flush=True)
                run = client.start_run(conversation_id, args.text, request_id=args.request_id, algorithm=args.algorithm,
                                       context_mode=args.context_mode, top_k=args.top_k, recent_turns=args.recent_turns,
                                       allowed_tools=["calculator","current_time","memory_search","generate_image"] if args.allow_image else None)
            print("Conversation:", conversation_id, "Run:", run["id"], "Request:", run.get("request_key", args.request_id), flush=True)
            pieces = []
            for event in client.stream_run(run["id"], after=args.after):
                if event.kind == "delta":
                    pieces.append(event.data["text"])
                    print(event.data["text"], end="", flush=True)
            reply = client.get_reply(run["id"])
            if args.after == 0 and "".join(pieces) != reply.text:
                print("\nPersisted reply:", reply.text)
            print("\nStatus:", reply.status, "Returned model:", reply.response_model)
            if reply.error:
                print("Run error:", reply.error)
            for image in reply.images:
                print("Image job:", image["id"], image["status"], "(use examples/image_client.py --image-id to retrieve)")
            return 0 if reply.status == "completed" else 1
    except AgentClientError as exc:
        print(str(exc), file=sys.stderr)
        if getattr(exc, "request_id", None):
            print("Repeat the same conversation and input with --request-id", exc.request_id, file=sys.stderr)
        if getattr(exc, "run_id", None):
            print("Resume with --run-id", exc.run_id, "--after", getattr(exc, "after", 0), file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
