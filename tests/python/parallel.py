"""Runs every ``test*.py`` module in this directory, each in its own
``python -m unittest -v`` process, several at once.

The same tests as ``python -m unittest discover -s tests/python -v``, but
most of their time is spent waiting on sockets and subprocesses, so running
modules side by side takes about as long as the slowest one. Each module's
output is printed whole when it finishes; the exit status is 1 if any
module failed or ran past ``--timeout``.

    python tests/python/parallel.py [--jobs N] [--timeout SECONDS] [module ...]

Standard library only (Python 3.9+), like the tests.
"""

import argparse
import os
import subprocess
import sys
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor, as_completed
from pathlib import Path
from typing import List, Tuple

HERE = Path(__file__).resolve().parent


def run_module(module: str, timeout: float) -> Tuple[str, int, float, str]:
    start = time.monotonic()
    # The output goes to a file, not a pipe: a worker the tests start may
    # inherit it and outlive a killed module, and a pipe would then never
    # reach end of file.
    with open(os.devnull, "rb") as stdin, tempfile.TemporaryFile() as out:
        proc = subprocess.Popen([sys.executable, "-m", "unittest", "-v", module], cwd=HERE, stdin=stdin, stdout=out, stderr=subprocess.STDOUT)
        try:
            code = proc.wait(timeout)
            note = ""
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()
            code = 1
            note = f"\n{module}: TIMED OUT after {timeout:g} s; output so far is above\n"
        out.seek(0)
        text = out.read().decode(errors="replace") + note
    return module, code, time.monotonic() - start, text


def main(argv: List[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--jobs", type=int, default=8, help="modules to run at once (default 8)")
    parser.add_argument("--timeout", type=float, default=300, help="seconds one module may take (default 300)")
    parser.add_argument("modules", nargs="*", help="module names (default: every test*.py here)")
    args = parser.parse_args(argv)

    files = [HERE / f"{m}.py" for m in args.modules] or sorted(HERE.glob("test*.py"))
    # Larger modules usually take longer; starting them first keeps the
    # slowest one from starting last.
    files.sort(key=lambda p: p.stat().st_size, reverse=True)
    modules = [p.stem for p in files]

    results = []
    start = time.monotonic()
    with ThreadPoolExecutor(max_workers=max(1, args.jobs)) as pool:
        futures = [pool.submit(run_module, m, args.timeout) for m in modules]
        for future in as_completed(futures):
            module, code, took, text = future.result()
            results.append((module, code, took))
            print(f"===== {module}: {'ok' if code == 0 else 'FAILED'} in {took:.1f} s =====", flush=True)
            print(text, flush=True)

    failed = sorted(m for m, code, _ in results if code != 0)
    print(f"===== {len(results)} modules in {time.monotonic() - start:.1f} s =====")
    for module, code, took in sorted(results, key=lambda r: -r[2]):
        print(f"{took:7.1f} s  {'ok    ' if code == 0 else 'FAILED'}  {module}")
    if failed:
        print(f"FAILED: {', '.join(failed)}")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
