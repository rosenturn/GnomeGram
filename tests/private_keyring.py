"""Run the ignored libsecret integration test on a disposable D-Bus session."""
from contextlib import contextmanager
from pathlib import Path
import os
import secrets
import subprocess
import sys
import tempfile


@contextmanager
def daemon(command, env, **options):
    with subprocess.Popen(command, env=env, **options) as process:
        try:
            yield process
        finally:
            process.terminate()
            try:
                process.wait(timeout=3)
            except subprocess.TimeoutExpired:
                process.kill()


def run(directory, test):
    address = f"unix:path={directory}/bus"
    env = dict(PATH=os.environ["PATH"], HOME=directory, XDG_RUNTIME_DIR=directory,
               XDG_CONFIG_HOME=f"{directory}/config", XDG_DATA_HOME=f"{directory}/data",
               XDG_CACHE_HOME=f"{directory}/cache", DBUS_SESSION_BUS_ADDRESS=address,
               GSETTINGS_BACKEND="keyfile", GNOMEGRAM_TEST_ROOT=directory)
    # Do not activate any services from the host.
    config = Path(directory, "bus.conf")
    config.write_text(f"""<busconfig><type>session</type><listen>{address}</listen>
        <policy context="default"><allow user="{os.getuid()}"/><allow own="*"/>
        <allow send_destination="*"/><allow receive_sender="*"/></policy></busconfig>""")
    with daemon(["dbus-daemon", "--nofork", f"--config-file={config}", "--print-address=1"],
                env, stdout=subprocess.PIPE) as bus:
        assert bus.stdout.readline().startswith(address.encode())
        # oo7 also opens a PAM socket in /run/user/<uid> regardless of XDG_RUNTIME_DIR.
        private_service = [
            "bwrap", "--die-with-parent", "--unshare-net", "--ro-bind", "/usr", "/usr",
            "--ro-bind-try", "/lib64", "/lib64", "--ro-bind-try", "/lib", "/lib",
            "--ro-bind", "/etc", "/etc", "--proc", "/proc", "--dev", "/dev",
            "--dir", f"/run/user/{os.getuid()}", "--bind", directory, directory,
            "oo7-daemon", "--login",
        ]
        with daemon(private_service, env, stdin=subprocess.PIPE) as service:
            service.stdin.write(secrets.token_hex(32).encode())
            service.stdin.close()
            subprocess.run(["gdbus", "wait", "--session", "--timeout", "8",
                            "org.freedesktop.secrets"], env=env, check=True)
            subprocess.run([*test, "private_secret_service", "--ignored"], env=env,
                           check=True, timeout=45)


if __name__ == "__main__":
    if len(sys.argv) < 2:
        sys.exit("Usage: private_keyring.py <Rust test binary>")
    with tempfile.TemporaryDirectory() as root:
        run(root, sys.argv[1:])
