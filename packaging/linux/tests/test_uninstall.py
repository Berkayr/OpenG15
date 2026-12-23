"""Exercise the uninstaller's user cleanup after replacing a running executable."""

import os
from pathlib import Path
import subprocess
import sys
import tempfile


def test_upgrade_cleanup():
    source = (Path(__file__).resolve().parents[1] / "uninstall.sh").read_text()
    # Run the actual unprivileged cleanup block with an isolated install and home.
    cleanup = source.split('runuser -u "$user" -- sh -eu -c \'\n', 1)[1].split(
        '\n\' sh "$home" "$purge" "$user_path" "$uid"', 1
    )[0]
    with tempfile.TemporaryDirectory(prefix="openg15-uninstall-") as directory:
        root = Path(directory)
        installed = root / "bin" / "openg15"
        unrelated = root / "other" / "openg15"
        config = root / "config"
        config.mkdir()
        env = dict(os.environ, XDG_CONFIG_HOME=str(config))
        processes = []

        def start(path, ignore_term=False):
            code = (
                "import signal, time\n"
                f"signal.signal(signal.SIGTERM, {'signal.SIG_IGN' if ignore_term else 'signal.SIG_DFL'})\n"
                "print('ready', flush=True)\n"
                "time.sleep(60)\n"
            )
            process = subprocess.Popen(
                [sys.executable, "-c", code], executable=path, env=env,
                stdout=subprocess.PIPE, text=True,
            )
            processes.append(process)
            with process.stdout:
                assert process.stdout.readline().strip() == "ready"
            return process

        def install(path):
            subprocess.run(["install", "-Dm755", sys.executable, path], check=True)

        def executable(process):
            return os.readlink(f"/proc/{process.pid}/exe")

        try:
            install(installed)
            old = start(installed, ignore_term=True)
            assert executable(old) == str(installed)
            install(installed)
            assert executable(old) == f"{installed} (deleted)"
            new = start(installed)
            install(unrelated)
            other = start(unrelated)
            assert executable(new) == str(installed)
            assert executable(other) == str(unrelated)
            subprocess.run(
                [
                    "sh", "-eu", "-c", cleanup.replace("/usr/local/bin/openg15", str(installed)),
                    "sh", str(root), "false", env["PATH"], str(os.getuid() or 1),
                ],
                env=env, check=True, timeout=20,
            )
            assert old.poll() is not None, "UI from before the upgrade is still running"
            assert new.poll() is not None, "UI from after the upgrade is still running"
            assert other.poll() is None, "unrelated executable was stopped"
        finally:
            for process in processes:
                if process.poll() is None:
                    process.kill()
                process.wait()


if __name__ == "__main__":
    test_upgrade_cleanup()
    print("Upgrade cleanup passed")
