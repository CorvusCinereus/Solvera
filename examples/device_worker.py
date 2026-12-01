"""Human-controlled desktop connector. Tokens come from environment, never CLI arguments.

With no --command-file the operator performs the task manually and enters a result.
A command file is a LOCAL trusted JSON argv list, e.g. ["your-harness", "{task}"].
The server can supply task text, never the executable, workspace or permission flags.
"""
import argparse
import asyncio
import json
import os
from pathlib import Path
import signal
import subprocess

import httpx


async def run_command(argv, workspace):
    extra = {"creationflags": subprocess.CREATE_NO_WINDOW} if os.name == "nt" else {"start_new_session": True}
    process = await asyncio.create_subprocess_exec(*argv, cwd=workspace, stdout=asyncio.subprocess.PIPE,
                                                  stderr=asyncio.subprocess.STDOUT, **extra)
    output = bytearray()
    async def stop():
        if process.returncode is None:
            if os.name == "nt":
                killer = await asyncio.create_subprocess_exec("taskkill", "/PID", str(process.pid), "/T", "/F",
                    stdout=asyncio.subprocess.DEVNULL, stderr=asyncio.subprocess.DEVNULL, creationflags=subprocess.CREATE_NO_WINDOW)
                await killer.wait()
            else:
                os.killpg(process.pid, signal.SIGKILL)
            await process.wait()
    try:
        async with asyncio.timeout(300):
            while chunk := await process.stdout.read(4096):
                output.extend(chunk)
                if len(output) > 64000:
                    await stop()
                    return False, output[:64000].decode("utf-8", errors="replace") + "\n[output limit]"
            return await process.wait() == 0, output.decode("utf-8", errors="replace")
    except BaseException:
        await stop()
        raise


async def main(args):
    token = os.environ.get("AGENT_DEVICE_TOKEN", "")
    if not token:
        raise SystemExit("Set AGENT_DEVICE_TOKEN to the device token returned by POST /devices")
    workspace = args.workspace.resolve()
    if not workspace.is_dir():
        raise SystemExit("Workspace must exist")
    command = json.loads(args.command_file.read_text(encoding="utf-8")) if args.command_file else None
    if command is not None and (not isinstance(command, list) or not command or not all(isinstance(x, str) for x in command)):
        raise SystemExit("Command file must contain an argv string array")
    async with httpx.AsyncClient(base_url=args.server.rstrip("/"), headers={"Authorization": "Bearer " + token}, timeout=15) as client:
        while True:
            response = await client.post("/device/tasks/claim")
            response.raise_for_status()
            task = response.json()
            if not task:
                await asyncio.sleep(1)
                continue
            print("\nTask:", task["task"], "\nWorkspace:", workspace)
            worker = asyncio.current_task()
            async def heartbeat():
                while True:
                    await asyncio.sleep(15)
                    try:
                        response = await client.post(f"/device/tasks/{task['id']}/heartbeat", json={"claim_token": task["claim_token"]})
                        response.raise_for_status()
                    except httpx.HTTPError:
                        worker.cancel()
                        return
            heartbeat_task = asyncio.create_task(heartbeat())
            try:
                approved = await asyncio.to_thread(input, "Accept this task? [y/N] ")
                if approved.strip().lower() != "y":
                    success, result = False, "Operator declined the task."
                elif command:
                    argv = [part.replace("{task}", task["task"]) for part in command]
                    success, result = await run_command(argv, workspace)
                else:
                    success = True
                    result = await asyncio.to_thread(input, "Perform the task locally, then enter its actual result: ")
                response = await client.post(f"/device/tasks/{task['id']}/result", json={"claim_token": task["claim_token"], "success": success, "result": result[:64000]})
                response.raise_for_status()
                print("Result submitted.")
            except asyncio.CancelledError:
                print("Server cancelled the task or lease expired. Connector stopped.")
                return
            finally:
                heartbeat_task.cancel()
                await asyncio.gather(heartbeat_task, return_exceptions=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", default="http://127.0.0.1:8000")
    parser.add_argument("--workspace", required=True, type=Path)
    parser.add_argument("--command-file", type=Path)
    asyncio.run(main(parser.parse_args()))
