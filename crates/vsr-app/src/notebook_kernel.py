"""Line-delimited JSON bridge to one local Python kernel."""
import json
import queue
import re
import subprocess
import sys
import threading
import time

requests = queue.Queue()
closed = threading.Event()


def receive():
    try:
        for line in sys.stdin.buffer:
            requests.put(line)
    finally:
        closed.set()
        requests.put(None)


def execute(client, source):
    request = client.execute(source, allow_stdin=False)
    deadline = time.monotonic() + 120
    outputs = []
    remaining = 32768
    truncated = False
    count = None
    while not closed.is_set():
        if time.monotonic() > deadline:
            raise TimeoutError("Cell exceeded 120 seconds")
        try:
            msg = client.get_iopub_msg(timeout=0.25)
        except queue.Empty:
            continue
        if msg["parent_header"].get("msg_id") != request:
            continue
        kind = msg["msg_type"]
        body = msg["content"]
        if kind == "status" and body["execution_state"] == "idle":
            break
        if kind == "execute_input":
            count = body["execution_count"]
            continue
        if kind == "clear_output":
            outputs.clear()
            remaining = 32768
            truncated = False
            continue
        if remaining <= 0 or len(outputs) >= 256:
            truncated = True
            continue
        if kind == "stream":
            text = body["text"]
        elif kind == "error":
            text = "\n".join(body["traceback"])
        elif kind in ("execute_result", "display_data"):
            text = body["data"].get("text/plain", "[Rich output omitted]")
        else:
            continue
        text = re.sub(r"\x1b\[[0-9;]*m", "", text)
        data = text.encode("utf-8", errors="replace")
        truncated |= len(data) > remaining
        text = data[:remaining].decode("utf-8", errors="ignore")
        remaining -= len(data)
        if kind == "stream":
            outputs.append(dict(output_type=kind, name=body["name"], text=text))
        elif kind == "error":
            outputs.append(dict(output_type=kind, ename=body["ename"][:128],
                                evalue=body["evalue"][:512], traceback=text.splitlines()))
        else:
            entry = dict(output_type=kind, metadata={}, data={"text/plain": text})
            if kind == "execute_result":
                entry["execution_count"] = body["execution_count"]
            outputs.append(entry)
    if truncated:
        outputs.append(dict(output_type="stream", name="stderr", text="[Output truncated]"))
    return dict(outputs=outputs, execution_count=count)


def main():
    from jupyter_client import KernelManager
    manager = KernelManager(kernel_name="python3")
    manager.kernel_spec.argv = [sys.executable, "-I", "-m", "ipykernel_launcher",
                                "-f", "{connection_file}"]
    client = None
    try:
        manager.start_kernel(stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                             stdin=subprocess.DEVNULL)
        client = manager.client()
        client.start_channels()
        client.wait_for_ready(timeout=20)
        while not closed.is_set():
            line = requests.get()
            if line is None:
                break
            result = execute(client, json.loads(line))
            if not closed.is_set():
                print(json.dumps(result), flush=True)
    finally:
        if client:
            client.stop_channels()
        if manager.has_kernel:
            manager.shutdown_kernel(now=True)


if __name__ == "__main__":
    threading.Thread(target=receive, daemon=True).start()
    try:
        main()
    except Exception as error:
        print(json.dumps({"failure": str(error)[:1024]}), flush=True)
