"""Use the same Agent HTTP port for audio input, memory/chat, and speech output."""
import argparse
import os
from pathlib import Path

from solvera_server.client import AgentClient


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("conversation_id")
    parser.add_argument("input", type=Path, help="16-bit PCM WAV, <=60 seconds")
    parser.add_argument("--output", type=Path, default=Path("reply.wav"))
    parser.add_argument("--url", default="http://127.0.0.1:8000")
    parser.add_argument("--language", default="zh")
    args = parser.parse_args()
    token = os.environ.get("SOLVERA_USER_TOKEN")
    if not token:
        parser.error("Set SOLVERA_USER_TOKEN to your user token")
    with AgentClient(args.url, token) as agent:
        transcript, reply, audio = agent.voice_chat(args.conversation_id, args.input.read_bytes(), language=args.language)
        print("Transcript:", transcript)
        print("Agent:", reply.text or reply.error)
        if audio:
            args.output.write_bytes(audio.wav)
            print(f"WAV: {args.output} ({audio.provider}; truncated={audio.truncated})")


if __name__ == "__main__":
    main()
