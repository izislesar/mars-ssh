#!/usr/bin/env python3
"""Exercise the actual helper binary and system OpenSSH on isolated localhost."""
import os
import pathlib
import socket
import subprocess
import tempfile
import threading

import paramiko


class Server(paramiko.ServerInterface):
    def __init__(self, expected):
        self.expected = expected
        self.answers = []
        self.shell = threading.Event()

    def get_allowed_auths(self, username):
        return "keyboard-interactive" if self.expected == "fixture code" else "password"

    def check_auth_interactive(self, username, submethods):
        query = paramiko.InteractiveQuery()
        query.add_prompt("mars@127.0.0.1's password: ", echo=False)
        return query

    def check_auth_interactive_response(self, responses):
        if responses == ["fixture code"]:
            self.answers.append(("mars", responses[0]))
            return paramiko.AUTH_SUCCESSFUL
        return paramiko.AUTH_FAILED

    def check_auth_password(self, username, password):
        self.answers.append((username, password))
        return (
            paramiko.AUTH_SUCCESSFUL
            if username == "mars" and password == self.expected
            else paramiko.AUTH_FAILED
        )

    def check_channel_request(self, kind, chanid):
        return (
            paramiko.OPEN_SUCCEEDED
            if kind == "session"
            else paramiko.OPEN_FAILED_ADMINISTRATIVELY_PROHIBITED
        )

    def check_channel_pty_request(self, *args):
        return True

    def check_channel_shell_request(self, channel):
        self.shell.set()
        return True


def main():
    key = paramiko.RSAKey.generate(2048)
    changed = paramiko.RSAKey.generate(2048)
    scenarios = [
        (key, "good ß password", ["wrong synthetic", "good ß password"]),
        (key, "fresh synthetic", ["fresh synthetic"]),
        (changed, None, []),
        (changed, None, []),
        (key, None, []),
        (key, "fixture code", ["fixture code"]),
    ]
    errors = []
    completed = []
    with tempfile.TemporaryDirectory(prefix="mars-password-test-") as root, socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        listener.listen()
        listener.settimeout(35)

        def serve():
            try:
                for host, expected, answers in scenarios:
                    conn, _ = listener.accept()
                    transport = paramiko.Transport(conn)
                    srv = Server(expected)
                    try:
                        transport.add_server_key(host)
                        try:
                            transport.start_server(server=srv)
                        except EOFError:
                            # OpenSSH can close during key exchange when it
                            # refuses a changed or untrusted host key.
                            if expected is not None:
                                raise
                        channel = transport.accept(8)
                        if expected is not None:
                            assert channel is not None and srv.shell.wait(4)
                            channel.sendall(b"fixture shell ready\r\n")
                            channel.send_exit_status(0)
                            channel.shutdown_write()
                            channel.close()
                            transport.join(4)
                        else:
                            assert channel is None and not transport.is_authenticated()
                        assert srv.answers == [("mars", a) for a in answers]
                    finally:
                        transport.close()
                    completed.append(True)
            except Exception as exc:
                errors.append(exc)

        worker = threading.Thread(target=serve, daemon=True)
        worker.start()
        folder = pathlib.Path(root)
        helper = pathlib.Path(os.environ["CARGO_TARGET_DIR"]) / "release" / "mars-ssh"
        env = dict(
            os.environ,
            MARS_TEST_PASSWORD_PORT=str(listener.getsockname()[1]),
            MARS_TEST_PASSWORD_HOSTS=str(folder / "known_hosts"),
            MARS_TEST_PASSWORD_CANCEL_HOSTS=str(folder / "cancelled_known_hosts"),
            MARS_TEST_PASSWORD_EXE=str(helper.resolve(strict=True)),
        )
        result = subprocess.run(
            ["cargo", "test", "--release", "--locked", "--lib", "session::tests::real_loopback_gui_password", "--", "--ignored"],
            env=env,
            timeout=85,
        )
        worker.join(timeout=10)
        if errors:
            raise RuntimeError("Fake SSH server failed") from errors[0]
        if result.returncode:
            return result.returncode
        assert len(completed) == len(scenarios)
        assert not (folder / "cancelled_known_hosts").exists()
        print("Verified host trust before keyring lookup, rejected saved password, automatic reconnect login, changed key on connect/retry, cancellation, manual MFA and no password echo.")
        return 0


if __name__ == "__main__":
    raise SystemExit(main())
