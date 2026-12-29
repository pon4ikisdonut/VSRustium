"""Small stdout protocol for trusted unittest/pytest projects, invoked via python -c."""
import json
from pathlib import Path
import sys

provider, action, *ids = sys.argv[1:]
sys.argv[1:] = []
debug_cursor = action == "debug-cursor"
if debug_cursor:
    if len(ids) != 4:
        sys.exit("Debug Test at Cursor requires a reviewed file and test ID.")
    test_id, relative, revision, line_number = ids
    action, ids = "debug", [test_id]
if action == "debug" and (len(ids) != 1 or not ids[0].strip() or ids[0].lstrip().startswith("-")):
    sys.exit("Debug Test requires one test ID.")
requested = set(ids)
root = Path.cwd().resolve()
measuring = action == "coverage"
at_cursor = action == "cursor" or debug_cursor
file_run = action == "file" or at_cursor
protocol = None


class CoverageStream:
    """Use only the inherited, anonymous file. Project stdout goes to the log pipe."""
    def __init__(self):
        import os
        self.file = os.fdopen(os.dup(1), "wb")
        os.dup2(2, 1)
        self.left = 4 * 1024 * 1024

    def write(self, text):
        data = text.encode("utf-8")
        if len(data) > self.left:
            raise ValueError("Test results or LCOV exceed the coverage size limit.")
        self.left -= len(data)
        self.file.write(data)
        return len(text)

    def flush(self):
        self.file.flush()


if debug_cursor:
    # DAP carries individual arguments, never a command or a catalog on stdin.
    expected = {test_id: [relative, int(line_number)]}
    ids = [relative, revision, line_number]
elif measuring or file_run:
    protocol = CoverageStream()
    expected = json.load(sys.stdin)
    if not expected or not isinstance(expected, dict):
        sys.exit("Select discovered tests first.")
    requested = set(expected)


def verify_file():
    import hashlib
    if (entry.resolve(strict=True) != entry or not entry.is_file()
            or entry.stat().st_size > 1024 * 1024
            or hashlib.sha256(entry.read_bytes()).hexdigest() != revision):
        sys.exit("Test file changed. Save it and Discover again.")


if file_run:
    if at_cursor:
        line = int(ids.pop())
        requested = {name for name, location in expected.items() if location[1] == line}
        if line <= 0 or not requested or (provider == "unittest" and len(requested) != 1):
            sys.exit("No discovered test at this location.")
    relative, revision = ids
    entry = root / relative
    if (not entry.is_relative_to(root) or entry.suffix != ".py"
            or (provider == "pytest" and "::" in str(entry))
            or any(location[0] != relative for location in expected.values())):
        sys.exit("Run File requires one local Python test file.")
    verify_file()
    if debug_cursor:
        import os
        os.environ.pop("PYTEST_ADDOPTS", None)
        # A cache prefix under an existing file cannot contain stale bytecode.
        sys.dont_write_bytecode = True
        sys.pycache_prefix = str(entry)
    sys.path.insert(0, str(root))


def source(filename, line):
    if filename and line:
        try:
            path = Path(filename).resolve().relative_to(root)
            return {"path": path.as_posix(), "line": line}
        except (ValueError, OSError, RuntimeError):
            pass


def exact_selection(items, names=requested):
    found = set()
    for name, filename, line in items:
        location = source(filename, line)
        if not location or name in found or expected.get(name) != [str(Path(location["path"])), line]:
            return False
        found.add(name)
    return found == names


def exact_catalog(items):
    if debug_cursor:
        # Reject a second parameter at the same definition even when its ID
        # was absent at review. Check the original ID if its location moved.
        items = (item for item in items if item[0] in requested or item[2] == line)
    return exact_selection(items, expected.keys())


def emit(name, status, filename=None, line=None, failure=None):
    if action == "debug":
        return  # The debug console already shows the framework's own output.
    item = {"name": name, "status": status, "source": source(filename, line)}
    if failure:
        item["failure"] = failure
    print("\nVSR:" + json.dumps(item, separators=(",", ":")), file=protocol, flush=True)


def run_unittest():
    import inspect
    import unittest

    def cases(suite):
        for case in suite:
            if isinstance(case, unittest.TestSuite):
                yield from cases(case)
            else:
                yield case

    def location(case):
        method = getattr(case, getattr(case, "_testMethodName", ""), None)
        code = getattr(inspect.unwrap(method), "__code__", None)
        return (code.co_filename, code.co_firstlineno) if code else (None, None)

    def report(case, status, failure=None):
        emit(case.id(), status, *location(case), failure)

    loader = unittest.TestLoader()
    if file_run:
        # Discovery would import other test modules, even with an ID filter.
        import importlib.util
        parts = entry.relative_to(root).with_suffix("").parts
        if not all(p.isidentifier() for p in parts) or parts[-1] == "__init__":
            sys.exit("Run File needs an importable unittest module.")
        module = ".".join(parts)
        spec = importlib.util.find_spec(module)
        if not spec or not spec.origin or Path(spec.origin).resolve() != entry:
            sys.exit("Python module path changed. Discover again.")
        suite = loader.loadTestsFromModule(importlib.import_module(module))
    else:
        suite = loader.discover(".")
    if loader.errors:
        sys.exit("\n".join(loader.errors))
    if action == "list":
        for case in cases(suite):
            report(case, "ready")
        return 0
    if requested:
        if at_cursor:
            collected = list(cases(suite))
            if not exact_catalog((case.id(), *location(case)) for case in collected):
                sys.exit("Test file selection changed or is ambiguous. Discover again.")
            suite = unittest.TestSuite(case for case in collected if case.id() in requested)
        else:
            suite = unittest.TestSuite(case for case in cases(suite) if file_run or case.id() in requested)
        if not suite.countTestCases():
            sys.exit("Test not found. Discover again.")
        if action == "debug" and suite.countTestCases() != 1:
            sys.exit("Ambiguous test ID. Discover again.")
        if (measuring or file_run) and not exact_selection((case.id(), *location(case)) for case in suite):
            sys.exit("Test selection changed or is ambiguous. Discover again.")
        if file_run:
            verify_file()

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
            if at_cursor:
                # Check all IDs and locations first, including newly added parameters.
                if any(Path(item.path).resolve() != entry for item in items) or not exact_catalog(
                    (item.nodeid, *self.location(config, item)) for item in items
                ):
                    pytest.exit("Test file selection changed or is ambiguous. Discover again.", returncode=4)
            if requested and (not file_run or at_cursor):
                # Match complete node IDs even when parameters contain brackets or '::'.
                others = [item for item in items if item.nodeid not in requested]
                config.hook.pytest_deselected(items=others)
                items[:] = [item for item in items if item.nodeid in requested]

        def location(self, config, item):
            file, line, _ = item.location
            return (config.rootpath / file, None if line is None else line + 1)

        @pytest.hookimpl(trylast=True)
        def pytest_collection_finish(self, session):
            if action == "debug" and (len(session.items) != 1 or session.items[0].nodeid not in requested):
                pytest.exit("Expected one matching test. Discover again.", returncode=4)
            for item in session.items:
                source = self.location(session.config, item)
                self.locations[item.nodeid] = source
                if action == "list":
                    emit(item.nodeid, "ready", *source)
            if file_run:
                verify_file()
                if any(Path(item.path).resolve() != entry for item in session.items):
                    pytest.exit("Unexpected test file. Discover again.", returncode=4)
            if (measuring or file_run) and not exact_selection(
                (item.nodeid, *self.locations[item.nodeid]) for item in session.items
            ):
                pytest.exit("Test selection changed or is ambiguous. Discover again.", returncode=4)
            if at_cursor:
                # Plugins can edit session.items even after collection_finish.
                # Keep the actual objects as well as their reviewed IDs.
                self.remaining = {item.nodeid: item for item in session.items}

        @pytest.hookimpl(tryfirst=True)
        def pytest_runtest_protocol(self, item):
            if not at_cursor:
                return
            if len(self.remaining) == len(requested):
                verify_file()
                items = item.session.items
                if (len(items) != len(requested)
                        or {i.nodeid for i in items} != requested
                        or any(self.remaining.get(i.nodeid) is not i for i in items)):
                    pytest.exit("Test selection changed after collection. Discover again.", returncode=4)
            if (self.remaining.pop(item.nodeid, None) is not item
                    or Path(item.path).resolve() != entry
                    or self.location(item.config, item) != self.locations[item.nodeid]):
                pytest.exit("Test selection changed during the run. Discover again.", returncode=4)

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
    if measuring or file_run:
        # Do not let project addopts start another coverage writer or distribute the run.
        options.extend(["-o", "addopts=", "-p", "no:cov", "-p", "no:cacheprovider", "-p", "no:xdist"])
    if file_run:
        options.extend(["--", str(entry)])
    return int(pytest.main(options, plugins=[Reporter()]))


def run_with_coverage(run):
    import contextlib
    import os
    # -I keeps local coverage.py files and PYTHONPATH out of this import.
    try:
        import coverage
    except ImportError:
        sys.exit("Install coverage.py with LCOV support in " + sys.executable)
    if not hasattr(getattr(coverage, "Coverage", None), "lcov_report"):
        sys.exit("Upgrade coverage.py for LCOV support in " + sys.executable)
    tracer = coverage.Coverage(config_file=False, data_file=None)
    sys.path.insert(0, str(root))
    tracer.start()
    result = run()
    tracer.stop()
    if result not in (0, 1):
        return result
    protocol.write("\nVSR-LCOV\n")
    protocol.flush()
    protocol.left = 16 * 1024 * 1024
    try:
        os.chdir(root)
        files = [name for name in tracer.get_data().measured_files()
                 if Path(name).is_relative_to(root) and Path(name).resolve().is_relative_to(root)]
        if not files:
            raise ValueError("No measured Python files in the active folder.")
        with contextlib.redirect_stdout(protocol):
            tracer.lcov_report(morfs=files, outfile="-")
        protocol.file.write(b"\nVSR-END\n")
    except Exception as error:
        print("Cannot generate LCOV:", error, file=sys.stderr)
    finally:
        protocol.file.close()
    return result


run = run_pytest if provider == "pytest" else run_unittest
sys.exit(run_with_coverage(run) if measuring else run())
