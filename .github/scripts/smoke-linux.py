"""Keep every Linux desktop smoke descendant under supervision, even across setsid()."""
import ctypes
import os
from pathlib import Path
import signal
import sys
import time


# Orphans are reparented here, not to the runner's init. Reap a generation before
# signalling its adopted children. Only waitpid reporting ECHILD proves we're done;
# a /proc snapshot can miss a child being reparented during the read.
def stop_tree():
    start = time.monotonic()
    while True:
        try:
            while os.waitpid(-1, os.WNOHANG)[0]:
                pass
        except ChildProcessError:
            return
        elapsed = time.monotonic() - start
        if elapsed >= 10:
            sys.exit("Linux desktop smoke descendants did not stop within 10 seconds")
        # Only this process reaps its children, so these PIDs cannot be reused here.
        for pid in Path("/proc/thread-self/children").read_text().split():
            os.kill(int(pid), signal.SIGTERM if elapsed < 1 else signal.SIGKILL)
        time.sleep(0.05)


def main():
    libc = ctypes.CDLL(None, use_errno=True)
    PR_SET_CHILD_SUBREAPER = 36
    if libc.prctl(PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) != 0:
        raise OSError(ctypes.get_errno(), "cannot supervise desktop descendants")

    stopping = False

    def stop(signum, frame):
        nonlocal stopping
        stopping = True

    signal.signal(signal.SIGTERM, stop)
    app = os.posix_spawn(sys.argv[1], sys.argv[1:], os.environ, setsid=True, setsigdef=(signal.SIGPIPE,))
    try:
        while not stopping:
            if os.waitpid(app, os.WNOHANG)[0]:
                sys.exit("Linux desktop app exited before smoke cleanup")
            time.sleep(0.05)
    finally:
        stop_tree()


if __name__ == "__main__":
    main()
