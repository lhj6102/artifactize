"""Own a native Windows host and all its subprocesses in one Job Object."""
import ctypes
from contextlib import contextmanager
from ctypes import wintypes
import msvcrt
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time
import _winapi

kernel = ctypes.WinDLL("kernel32", use_last_error=True)
kernel.CreateJobObjectW.restype = wintypes.HANDLE
# Windows SDK JOBOBJECT_BASIC_ACCOUNTING_INFORMATION: four time counters,
# TotalPageFaultCount, TotalProcesses, ActiveProcesses, TotalTerminatedProcesses.
class Accounting(ctypes.Structure):
    _fields_ = [("times", ctypes.c_int64 * 4), ("faults", wintypes.DWORD),
                ("total", wintypes.DWORD), ("active", wintypes.DWORD), ("exited", wintypes.DWORD)]


# Poll kernel state only until the caller's watchdog expires.
POLL_SECONDS = 0.02
BASIC_ACCOUNTING = 1


def check(ok):
    if not ok:
        raise ctypes.WinError(ctypes.get_last_error())


def read_pipe(stream, deadline):
    """Windows selectors support sockets but not subprocess pipes."""
    handle = msvcrt.get_osfhandle(stream.fileno())
    while time.monotonic() < deadline:
        try:
            available, _ = _winapi.PeekNamedPipe(handle, 0)
        except BrokenPipeError:
            return b""
        if available:
            return os.read(stream.fileno(), available)
        time.sleep(POLL_SECONDS)
    return None


def cleanup(scratch, timeout):
    # A Job can reach zero active processes before Windows has released the
    # last sharing reservation on a mapped SQLite file in the private profile.
    deadline = time.monotonic() + timeout
    while True:
        try:
            shutil.rmtree(scratch)
            return
        except PermissionError as error:
            if error.winerror != 32 or time.monotonic() >= deadline:
                raise
            time.sleep(POLL_SECONDS)


@contextmanager
def command(argv, options, ownership):
    # Gate the broker on one unbuffered byte, before it can spawn the real host:
    # no child can race assignment to the Job or inherit the controller's handle.
    job = wintypes.HANDLE(kernel.CreateJobObjectW(None, None))
    check(job)
    process = None
    try:
        with ownership.defer_interrupts():
            process = subprocess.Popen([sys.executable, "-I", str(Path(__file__).resolve()), *argv],
                                       **{**options, "stdin": subprocess.PIPE})
            check(kernel.AssignProcessToJobObject(job, wintypes.HANDLE(int(process._handle))))
            process.stdin.write("+")
            process.stdin.flush()
        yield process
    finally:
        with ownership.defer_interrupts():
            try:
                if process is not None:
                    process.kill()
                    check(kernel.TerminateJobObject(job, 1))
                    process.wait(timeout=ownership.EXIT_BOUND)
                    deadline = time.monotonic() + ownership.EXIT_BOUND
                    counts = Accounting()
                    while True:
                        check(kernel.QueryInformationJobObject(job, BASIC_ACCOUNTING, ctypes.byref(counts),
                                                               ctypes.sizeof(counts), None))
                        if not counts.active:
                            break
                        if time.monotonic() >= deadline:
                            raise TimeoutError("Windows host job is still active")
                        time.sleep(POLL_SECONDS)
                    for stream in (process.stdin, process.stdout, process.stderr):
                        if stream is not None:
                            stream.close()
            except BaseException as error:
                raise ownership.ProcessExitError("Windows host cleanup was not confirmed", process=process) from error
            finally:
                _winapi.CloseHandle(job.value)


if __name__ == "__main__":
    if os.read(0, 1) != b"+":
        sys.exit("Host broker did not receive its start signal")
    sys.exit(subprocess.call(sys.argv[1:]))
