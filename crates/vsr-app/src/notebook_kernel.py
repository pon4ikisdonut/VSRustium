"""Line-delimited JSON bridge to one explicitly approved local Python kernel."""
import base64
import binascii
import json
import queue
import re
import subprocess
import sys
import threading
import time

# One run and its optional interrupt. There is no queue of future cells.
requests = queue.Queue(maxsize=2)
closed = threading.Event()
MAX_INPUT = 6 * 128 * 1024 + 256
MAX_PNG_INPUT = 1536 * 1024
MAX_PNG_BYTES = 1024 * 1024
MAX_PNG_TOTAL = 2 * 1024 * 1024
MAX_IMAGES = 4
MAX_TEXT = 32768
MAX_OUTPUTS = 256
WHITESPACE = str.maketrans("", "", " \t\r\n\v\f")


def receive():
    try:
        # Use a private buffered reader so a blocked daemon doesn't hold the
        # interpreter's stdin lock when the kernel fails and Python exits.
        with open(0, "rb", closefd=False) as reader:
            while True:
                line = reader.readline(MAX_INPUT + 1)
                if not line or len(line) > MAX_INPUT or not line.endswith(b"\n"):
                    break
                requests.put(json.loads(line))
    finally:
        closed.set()
        requests.put(None)


def take_interrupt(run_id):
    try:
        command = requests.get_nowait()
    except queue.Empty:
        return False
    if command is None:
        return False
    if command["op"] != "interrupt":
        raise RuntimeError("Unexpected second execution request")
    return command["id"] == run_id


class Output:
    def __init__(self):
        self.items = []
        self.remaining = MAX_TEXT
        self.image_budget = MAX_PNG_TOTAL
        self.images = 0
        self.truncated = False

    def text(self, value):
        # Slice before processing a large stream message. Byte accounting is
        # separate from the independent PNG budget.
        if not isinstance(value, str):
            self.truncated = True
            return ""
        self.truncated |= len(value) > self.remaining
        text = re.sub(r"\x1b\[[0-9;]*m", "", value[:self.remaining])
        data = text.encode("utf-8", errors="replace")
        self.truncated |= len(data) > self.remaining
        data = data[:self.remaining]
        self.remaining -= len(data)
        return data.decode("utf-8", errors="ignore")

    def png(self, value):
        if (self.images >= MAX_IMAGES or not isinstance(value, str)
                or len(value) > min(MAX_PNG_INPUT, self.image_budget)
                or not value.isascii()):
            return None
        self.images += 1
        self.image_budget -= len(value)
        encoded = value.translate(WHITESPACE)
        if len(encoded) > ((MAX_PNG_BYTES + 2) // 3) * 4:
            return None
        try:
            raw = base64.b64decode(encoded, validate=True)
        except (ValueError, binascii.Error):
            return None
        if len(raw) > MAX_PNG_BYTES or not raw.startswith(b"\x89PNG\r\n\x1a\n"):
            return None
        # Never decompress in Python. The native renderer checks dimensions,
        # decompression and the current cell's texture budget.
        return encoded

    def append(self, kind, body):
        if kind not in ("stream", "error", "execute_result", "display_data"):
            return
        if len(self.items) >= MAX_OUTPUTS:
            self.truncated = True
            return
        if kind == "stream":
            text = self.text(body["text"])
            if text:
                name = "stderr" if body["name"] == "stderr" else "stdout"
                self.items.append(dict(output_type=kind, name=name, text=text))
        elif kind == "error":
            ename = self.text(body["ename"][:128])
            evalue = self.text(body["evalue"][:512])
            trace = []
            for line in body["traceback"]:
                if not self.remaining or len(trace) == 256:
                    self.truncated = True
                    break
                trace.append(self.text(line))
            self.items.append(dict(output_type=kind, ename=ename, evalue=evalue, traceback=trace))
        else:
            bundle = body["data"]
            data = {}
            if "image/png" in bundle:
                png = self.png(bundle["image/png"])
                if png is not None:
                    data["image/png"] = png
                else:
                    self.truncated = True
            if "text/plain" in bundle:
                data["text/plain"] = self.text(bundle["text/plain"])
            elif not data:
                data["text/plain"] = self.text("[Rich output omitted]")
            entry = dict(output_type=kind, metadata={}, data=data)
            if kind == "execute_result":
                entry["execution_count"] = body["execution_count"]
            self.items.append(entry)

    def finish(self):
        if self.truncated:
            self.items.append(dict(output_type="stream", name="stderr", text="[Output truncated]"))
        return self.items


def execute(manager, client, command):
    run_id = command["id"]
    # Handle a cancellation queued during startup without submitting the code.
    if take_interrupt(run_id) or closed.is_set():
        return dict(id=run_id, cancelled=True)
    request = client.execute(command["source"], allow_stdin=False)
    deadline = time.monotonic() + 120
    output = Output()
    count = None
    interrupt_deadline = None
    signalled = False
    idle = False
    while not closed.is_set():
        now = time.monotonic()
        if now >= deadline:
            raise TimeoutError("Cell exceeded 120 seconds. Closing the Python kernel.")
        if take_interrupt(run_id) and interrupt_deadline is None:
            interrupt_deadline = now + 5
        if interrupt_deadline is not None:
            if now >= interrupt_deadline:
                raise TimeoutError("Kernel did not respond to Interrupt within 5 seconds. "
                                   "Closing the Python kernel.")
            # Avoid signalling an idle kernel before the request reaches it.
            if count is not None and not signalled and not idle:
                try:
                    manager.interrupt_kernel()
                except Exception as error:
                    raise RuntimeError("Interrupt failed. Closing the Python kernel: "
                                       + str(error)) from error
                signalled = True
        try:
            msg = (client.get_shell_msg if idle else client.get_iopub_msg)(timeout=0.1)
        except queue.Empty:
            if not manager.is_alive():
                raise RuntimeError("Python kernel exited unexpectedly during execution.")
            continue
        if msg["parent_header"].get("msg_id") != request:
            continue
        kind = msg["msg_type"]
        body = msg["content"]
        if kind == "status" and body["execution_state"] == "idle":
            # Drain this request's shell reply too. A subsequent run must
            # never consume a late result or be interrupted by this request.
            idle = True
        elif kind == "execute_reply" and idle:
            if interrupt_deadline is not None and body.get("ename") == "KeyboardInterrupt":
                return dict(id=run_id, cancelled=True)
            # A full output buffer can omit an error. Never infer success
            # from an empty list of visible tracebacks when running a batch.
            return dict(id=run_id, outputs=output.finish(), execution_count=count,
                        status=body.get("status"))
        elif kind == "execute_input":
            count = body["execution_count"]
        elif kind == "clear_output":
            output = Output()
        else:
            output.append(kind, body)


def main():
    from jupyter_client import KernelManager
    manager = KernelManager(kernel_name="python3", autorestart=False)
    # Concurrent editors must not compete for the user's IPython history DB
    # or insert history-writer errors into cell output. Keep In[] and the
    # execution counter available for the lifetime of this kernel.
    manager.kernel_spec.argv = [sys.executable, "-I", "-m", "ipykernel_launcher",
                                "--HistoryManager.hist_file=:memory:", "-f", "{connection_file}"]
    client = None
    try:
        manager.start_kernel(stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                             stdin=subprocess.DEVNULL)
        client = manager.client()
        client.start_channels()
        # jupyter_client reports a readiness timeout as RuntimeError.
        # Keep the overall startup budget but observe stdin EOF between attempts.
        deadline = time.monotonic() + 20
        while not closed.is_set():
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError("Python kernel did not start within 20 seconds.")
            try:
                client.wait_for_ready(timeout=min(0.5, remaining))
                break
            except (RuntimeError, TimeoutError):
                if not manager.is_alive():
                    raise
        while not closed.is_set():
            command = requests.get()
            if command is None:
                break
            if command["op"] == "interrupt":
                # The matching cell already finished. Never signal the next one.
                continue
            if command["op"] != "run":
                raise RuntimeError("Unknown kernel request")
            result = execute(manager, client, command)
            if not closed.is_set():
                print(json.dumps(result, separators=(",", ":")), flush=True)
    finally:
        try:
            if client:
                client.stop_channels()
        finally:
            if manager.has_kernel:
                manager.shutdown_kernel(now=True)


if __name__ == "__main__":
    threading.Thread(target=receive, daemon=True).start()
    try:
        main()
    except Exception as error:
        print(json.dumps({"failure": str(error)[:1024]}), flush=True)
