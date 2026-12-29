"""Run the bridge without a Jupyter installation or child processes."""
import queue
import runpy
import sys
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

bridge = runpy.run_path(str(Path(__file__).parents[2] / "notebook_kernel.py"))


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


if __name__ == "__main__":
    unittest.main()
