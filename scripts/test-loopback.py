#!/usr/bin/env python3
"""Isolated test SSH peer. Install paramiko and run from the project directory."""
import os
import pathlib
import socket
import subprocess
import tempfile
import threading
import time

import paramiko


class Server(paramiko.ServerInterface):
    def __init__(self, client_public):
        self.client_public = client_public
        self.shell = threading.Event()
        self.resized = threading.Event()

    def get_allowed_auths(self, username):
        return "publickey"

    def check_auth_publickey(self, username, key):
        if username == "mars" and key.get_base64() == self.client_public:
            return paramiko.AUTH_SUCCESSFUL
        return paramiko.AUTH_FAILED

    def check_channel_request(self, kind, chanid):
        if kind == "session":
            return paramiko.OPEN_SUCCEEDED
        return paramiko.OPEN_FAILED_ADMINISTRATIVELY_PROHIBITED

    def check_channel_pty_request(self, channel, term, width, height, pixwidth, pixheight, modes):
        return term == b"xterm-256color" and (width, height) == (80, 24)

    def check_channel_window_change_request(self, channel, width, height, pixwidth, pixheight):
        self.resized.set()
        return True

    def check_channel_shell_request(self, channel):
        self.shell.set()
        return True


def main():
    with tempfile.TemporaryDirectory(prefix="mars-ssh-loopback-") as root:
        work = pathlib.Path(root)
        identity = work / "identity"
        subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", str(identity)], check=True)
        client_public = identity.with_suffix(".pub").read_text().split()[1]
        host = paramiko.RSAKey.generate(2048)
        server = Server(client_public)
        errors = []
        with socket.socket() as listener:
            listener.bind(("127.0.0.1", 0))
            listener.listen(1)
            listener.settimeout(45)
            port = listener.getsockname()[1]
            known_hosts = work / "known_hosts"
            known_hosts.write_text(f"[127.0.0.1]:{port} {host.get_name()} {host.get_base64()}\n")

            def serve():
                try:
                    conn, _ = listener.accept()
                    with conn:
                        transport = paramiko.Transport(conn)
                        try:
                            transport.add_server_key(host)
                            transport.start_server(server=server)
                            channel = transport.accept(10)
                            if channel is None or not server.shell.wait(5):
                                raise RuntimeError("SSH did not open an interactive PTY")
                            with channel:
                                channel.settimeout(10)
                                channel.sendall(b"MARS-OK\r\n")
                                received = bytearray()
                                while len(received) < 4096:
                                    data = channel.recv(1024)
                                    if not data:
                                        break
                                    received.extend(data)
                                    if b"exit\r" in received or b"exit\n" in received:
                                        break
                                if b"exit" not in received:
                                    raise RuntimeError("Missing test command")
                                channel.sendall(b"MARS-BYE\r\n")
                                channel.send_exit_status(0)
                                channel.shutdown_write()
                            # Close the SSH channel first, but let OpenSSH send its
                            # own SSH disconnect before closing the TCP connection.
                            deadline = time.monotonic() + 4
                            while transport.is_active() and time.monotonic() < deadline:
                                time.sleep(0.05)
                        finally:
                            transport.close()
                except Exception as exc:
                    errors.append(exc)

            thread = threading.Thread(target=serve, daemon=True)
            thread.start()
            env = dict(os.environ, MARS_TEST_PORT=str(port), MARS_TEST_KNOWN_HOSTS=str(known_hosts), MARS_TEST_IDENTITY=str(identity))
            cargo = subprocess.run(
                ["cargo", "test", "--locked", "--lib", "session::tests::real_loopback_ssh", "--", "--ignored", "--nocapture"],
                env=env, timeout=110,
            )
            thread.join(12)
            if errors:
                raise RuntimeError("Loopback peer failed") from errors[0]
            if thread.is_alive() or not server.shell.is_set():
                raise RuntimeError("Loopback peer did not complete")
            return cargo.returncode


if __name__ == "__main__":
    raise SystemExit(main())
