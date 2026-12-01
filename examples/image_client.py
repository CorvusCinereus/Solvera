"""Generate an image through the existing Agent HTTP port (no local GPU required)."""
import argparse
import os
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from solvera_server.client import AgentClient, AgentClientError


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("prompt", nargs="?", default="A dog.")
    parser.add_argument("--server", default=os.getenv("SOLVERA_SERVER_URL","http://127.0.0.1:8000"))
    parser.add_argument("--conversation")
    parser.add_argument("--image-id", help="Resume an already-submitted job instead of submitting again")
    parser.add_argument("--request-id", help="Retry the same creation request with this ID")
    parser.add_argument("--width", type=int, default=1024)
    parser.add_argument("--height", type=int, default=1024)
    parser.add_argument("--seed", type=int)
    parser.add_argument("--timeout", type=float, default=360)
    parser.add_argument("--output", type=Path, help="Output path; default image-<job-id>.png")
    args = parser.parse_args()
    token = os.getenv("SOLVERA_USER_TOKEN", "")
    if not token:
        parser.error("Set SOLVERA_USER_TOKEN")
    try:
        with AgentClient(args.server, token) as client:
            ident = args.image_id
            if not ident:
                conversation = args.conversation or client.create_conversation(client.list_personas()[0]["id"], title="图片生成")["id"]
                job = client.start_image(conversation,args.prompt,width=args.width,height=args.height,seed=args.seed,request_id=args.request_id)
                ident = job["id"]
                print("Conversation:",conversation,"Image job:",ident,flush=True)
            job = client.wait_image(ident,timeout=args.timeout)
            print("Status:",job["status"],"Model:",job["model"],"Mock:",job["mock"],flush=True)
            if job["status"] != "completed":
                print("Error:",job["error"],file=sys.stderr)
                return 1
            path = args.output or Path(f"image-{ident}.png")
            data = client.download_image(ident)
            path.write_bytes(data)
            print("Saved:",path.resolve())
            return 0
    except TimeoutError as exc:
        print(str(exc),file=sys.stderr)
        return 1
    except AgentClientError as exc:
        print(str(exc),file=sys.stderr)
        if getattr(exc,"request_id",None):
            print("Retry same conversation and parameters with --request-id",exc.request_id,file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
