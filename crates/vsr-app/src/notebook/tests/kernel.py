"""Exercise the bridge and its stdin reader without a Jupyter installation."""
import queue
import runpy
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

BRIDGE = Path(__file__).resolve().parents[2] / "notebook_kernel.py"
bridge = runpy.run_path(str(BRIDGE))


class BridgeTests(unittest.TestCase):
    def setUp(self):
        self.manager = Mock()
        self.client = self.manager.client.return_value
        bridge["closed"].clear()

    def test_crash_before_idle_or_during_shell_reply(self):
        self.manager.is_alive.return_value = False
        self.client.execute.return_value = "request"
        idle = dict(msg_type="status", parent_header=dict(msg_id="request"),
                    content=dict(execution_state="idle"))
        for messages in ([queue.Empty], [idle]):
            self.client.get_iopub_msg.side_effect = messages
            self.client.get_shell_msg.side_effect = [queue.Empty]
            with self.assertRaisesRegex(RuntimeError, "kernel exited"):
                bridge["execute"](self.manager, self.client, dict(id=1, source="42"))

    def test_kernel_keeps_history_in_memory_even_with_an_existing_kernel_spec(self):
        self.manager.kernel_spec.argv = ["python", "--HistoryManager.hist_file=shared.sqlite"]
        self.manager.start_kernel.side_effect = lambda **kwargs: bridge["closed"].set()
        fake = Mock()
        fake.KernelManager.return_value = self.manager
        with patch.dict(sys.modules, jupyter_client=fake):
            bridge["main"]()
        self.assertEqual(self.manager.kernel_spec.argv, [
            sys.executable, "-I", "-m", "ipykernel_launcher",
            "--HistoryManager.hist_file=:memory:", "-f", "{connection_file}",
        ])

    def test_eof_during_startup_stops_kernel_without_running_cell(self):
        def wait(timeout):
            self.assertLessEqual(timeout, 0.5)
            if self.client.wait_for_ready.call_count == 2:
                bridge["closed"].set()
            raise RuntimeError("Kernel didn't respond")

        self.client.wait_for_ready.side_effect = wait
        fake = Mock()
        fake.KernelManager.return_value = self.manager
        with patch.dict(sys.modules, jupyter_client=fake):
            bridge["main"]()
        self.assertEqual(self.client.wait_for_ready.call_count, 2)
        self.client.execute.assert_not_called()
        self.client.stop_channels.assert_called_once_with()
        self.manager.shutdown_kernel.assert_called_once_with(now=True)

    def test_pipe_closure_during_blocked_startup(self):
        # Use the bridge's real daemon thread and stdin pipe. Only the Jupyter
        # client is simulated, so a failed assertion cannot orphan a kernel.
        script = """
import runpy, sys, time
from pathlib import Path
from unittest.mock import Mock

manager = Mock()
client = manager.client.return_value
def wait(timeout):
    Path("waiting").touch()
    time.sleep(timeout)
    raise RuntimeError("Kernel didn't respond")

client.wait_for_ready.side_effect = wait
sys.modules["jupyter_client"] = Mock(KernelManager=Mock(return_value=manager))
runpy.run_path(sys.argv[1], run_name="__main__")
client.execute.assert_not_called()
client.stop_channels.assert_called_once_with()
manager.shutdown_kernel.assert_called_once_with(now=True)
"""
        with tempfile.TemporaryDirectory() as folder, subprocess.Popen(
            [sys.executable, "-I", "-B", "-u", "-c", script, str(BRIDGE)],
            cwd=folder, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        ) as child:
            try:
                child.stdin.write(b'{"op":"run","id":1,"source":"42"}\n')
                child.stdin.flush()
                deadline = time.monotonic() + 5
                while not (Path(folder) / "waiting").exists():
                    self.assertIsNone(child.poll(), "Bridge exited before readiness check")
                    self.assertLess(time.monotonic(), deadline, "Bridge did not reach startup")
                    time.sleep(0.01)
                # communicate closes stdin without sending another request.
                output, error = child.communicate(timeout=4)
                self.assertEqual(child.returncode, 0, error)
                self.assertEqual(output, b"")
            finally:
                if child.poll() is None:
                    child.kill()


if __name__ == "__main__":
    unittest.main()
