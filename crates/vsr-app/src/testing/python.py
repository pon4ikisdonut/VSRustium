"""Small stdout protocol for trusted unittest/pytest projects, invoked via python -c."""
import json
from pathlib import Path
import sys

provider, action, *ids = sys.argv[1:]
sys.argv[1:] = []
if action == "debug" and (len(ids) != 1 or not ids[0].strip() or ids[0].lstrip().startswith("-")):
    sys.exit("Debug Test requires one test ID.")
requested = set(ids)
root = Path.cwd().resolve()


def source(filename, line):
    if filename and line:
        try:
            path = Path(filename).resolve().relative_to(root)
            return {"path": path.as_posix(), "line": line}
        except (ValueError, OSError, RuntimeError):
            pass


def emit(name, status, filename=None, line=None, failure=None):
    if action == "debug":
        return  # The debug console already shows the framework's own output.
    item = {"name": name, "status": status, "source": source(filename, line)}
    if failure:
        item["failure"] = failure
    print("\nVSR:" + json.dumps(item, separators=(",", ":")), flush=True)


def run_unittest():
    import inspect
    import unittest

    def cases(suite):
        for case in suite:
            if isinstance(case, unittest.TestSuite):
                yield from cases(case)
            else:
                yield case

    def report(case, status, failure=None):
        method = getattr(case, getattr(case, "_testMethodName", ""), None)
        code = getattr(inspect.unwrap(method), "__code__", None)
        if code is None:
            emit(case.id(), status, failure=failure)
        else:
            emit(case.id(), status, code.co_filename, code.co_firstlineno, failure)

    loader = unittest.TestLoader()
    suite = loader.discover(".")
    if loader.errors:
        sys.exit("\n".join(loader.errors))
    if action == "list":
        for case in cases(suite):
            report(case, "ready")
        return 0
    if requested:
        suite = unittest.TestSuite(case for case in cases(suite) if case.id() in requested)
        if not suite.countTestCases():
            sys.exit("Test not found. Discover again.")
        if action == "debug" and suite.countTestCases() != 1:
            sys.exit("Ambiguous test ID. Discover again.")

    class Results(unittest.TextTestResult):
        def startTest(self, test):
            super().startTest(test)
            self.before = len(self.failures) + len(self.errors) + len(self.unexpectedSuccesses)
            self.skips = len(self.skipped) + len(self.expectedFailures)
            self.failure = None

        def remember(self, err):
            exc, value, tb = err
            location = None
            while tb:
                # Pick the innermost project frame, not the unittest assertion implementation.
                location = source(tb.tb_frame.f_code.co_filename, tb.tb_lineno) or location
                tb = tb.tb_next
            self.failure = {"message": (exc.__name__ + ": " + str(value))[:1024], "source": location}

        def addFailure(self, test, err):
            self.remember(err)
            super().addFailure(test, err)

        def addError(self, test, err):
            self.remember(err)
            super().addError(test, err)

        def addSubTest(self, test, subtest, err):
            if err:
                self.remember(err)
            super().addSubTest(test, subtest, err)

        def stopTest(self, test):
            super().stopTest(test)
            # Counts include failures recorded against a subTest rather than its parent.
            if len(self.failures) + len(self.errors) + len(self.unexpectedSuccesses) > self.before:
                status = "failed"
            elif len(self.skipped) + len(self.expectedFailures) > self.skips:
                status = "skipped"
            else:
                status = "passed"
            report(test, status, self.failure)

    result = unittest.TextTestRunner(verbosity=2, resultclass=Results).run(suite)
    return int(not result.wasSuccessful())


def run_pytest():
    try:
        import pytest
    except ModuleNotFoundError as e:
        if e.name != "pytest":
            raise
        sys.exit("pytest is not installed for " + sys.executable)

    class Reporter:
        def __init__(self):
            self.locations = {}
            self.outcomes = {}
            self.failures = {}

        @pytest.hookimpl(trylast=True)
        def pytest_collection_modifyitems(self, config, items):
            if requested:
                # Match complete node IDs even when parameters contain brackets or '::'.
                others = [item for item in items if item.nodeid not in requested]
                config.hook.pytest_deselected(items=others)
                items[:] = [item for item in items if item.nodeid in requested]

        def pytest_collection_finish(self, session):
            if action == "debug" and (len(session.items) != 1 or session.items[0].nodeid not in requested):
                pytest.exit("Expected one matching test. Discover again.", returncode=4)
            for item in session.items:
                file, line, _ = item.location
                source = (session.config.rootpath / file, None if line is None else line + 1)
                self.locations[item.nodeid] = source
                if action == "list":
                    emit(item.nodeid, "ready", *source)

        def pytest_runtest_logreport(self, report):
            name = report.nodeid
            if report.failed:
                self.outcomes[name] = "failed"
                crash = getattr(report.longrepr, "reprcrash", None)
                self.failures[name] = {
                    "message": (crash.message if crash else str(report.longrepr))[:1024],
                    "source": source(crash.path, crash.lineno) if crash else None,
                }
            elif report.skipped and self.outcomes.get(name) != "failed":
                self.outcomes[name] = "skipped"
            elif report.when == "call" and report.passed:
                self.outcomes.setdefault(name, "passed")

        def pytest_runtest_logfinish(self, nodeid, location):
            if nodeid in self.outcomes:
                emit(nodeid, self.outcomes.pop(nodeid), *self.locations.get(nodeid, ()),
                     failure=self.failures.pop(nodeid, None))

    options = ["--color=no", "-q"]
    if action == "list":
        options.append("--collect-only")
    elif action == "debug":
        options.append("--capture=no")
    return int(pytest.main(options, plugins=[Reporter()]))


sys.exit(run_pytest() if provider == "pytest" else run_unittest())
