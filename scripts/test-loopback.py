#!/usr/bin/env python3
"""Isolated SSH key selection, TCP loss, reconnect, resize and clean exit."""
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
        self.offered = []
        self.shell = threading.Event()
        self.resized = threading.Event()

    def get_allowed_auths(self, username):
        return "publickey"

    def check_auth_publickey(self, username, key):
        self.offered.append((key.get_base64(), key.public_blob is not None))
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
        if (width, height) == (117, 41):
            self.resized.set()
        return True

    def check_channel_shell_request(self, channel):
        self.shell.set()
        return True


def serve_connection(conn, host, client_public, other_public, phase):
    """No shell commands are executed. This is a fixed protocol fixture."""
    server = Server(other_public if phase in ("auto", "exclusive") else client_public)
    transport = paramiko.Transport(conn)
    try:
        transport.add_server_key(host)
        transport.start_server(server=server)
        channel = transport.accept(10)
        if phase != "auto" and set(server.offered) != {(client_public, False)}:
            if channel is not None and server.shell.wait(5):
                finish(transport, channel, b"MARS-OTHER\r\n")
            raise RuntimeError("Explicit key mode did not offer just the selected raw key")
        if phase == "exclusive":
            if channel is not None or transport.is_authenticated():
                raise RuntimeError("SSH key mode fell back to the configured key")
            return
        if channel is None or not server.shell.wait(5):
            raise RuntimeError("SSH did not open an interactive PTY")
        if phase == "auto":
            if (other_public, False) not in server.offered:
                raise RuntimeError("The SSH config control did not offer the other key")
            finish(transport, channel, b"MARS-OTHER\r\n")
            return
        channel.settimeout(8)
        reconnect = phase == "reconnect"
        phase = b"NEW" if reconnect else b"OLD"
        channel.sendall(b"MARS-READY-" + phase + b"\r\n")
        if not server.resized.wait(6):
            raise RuntimeError("Missing or incorrect 117x41 SSH window-change")
        channel.sendall(b"MARS-RESIZED\r\n")
        # A partial line must never cross the disconnect boundary. On the new
        # channel even one prefixed byte will fail the exact input check.
        expected = b"exit\r" if reconnect else b"unfinished-before-loss"
        received = bytearray()
        while len(received) < len(expected):
            data = channel.recv(1024)
            if not data:
                break
            received.extend(data)
        if received != expected:
            raise RuntimeError(f"Unexpected input on {phase.decode()} PTY")
        if not reconnect:
            # Drop TCP without an SSH channel-close or remote exit status.
            conn.shutdown(socket.SHUT_RDWR)
            return
        finish(transport, channel, b"MARS-BYE\r\n")
    finally:
        transport.close()


def finish(transport, channel, marker):
    channel.sendall(marker)
    channel.send_exit_status(0)
    channel.shutdown_write()
    channel.close()
    deadline = time.monotonic() + 4
    while transport.is_active() and time.monotonic() < deadline:
        time.sleep(0.05)


def main():
    with tempfile.TemporaryDirectory(prefix="mars-ssh-loopback-") as root:
        work = pathlib.Path(root)
        identity = work / "identity"
        other = work / "other"
        ca = work / "ca"
        for key in (identity, other, ca):
            subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", str(key)], check=True)
        # OpenSSH normally discovers identity-cert.pub next to identity.
        subprocess.run(["ssh-keygen", "-q", "-s", str(ca), "-I", "mars-loopback",
                        "-n", "mars", str(identity.with_suffix(".pub"))], check=True)
        client_public = identity.with_suffix(".pub").read_text().split()[1]
        other_public = other.with_suffix(".pub").read_text().split()[1]
        config = work / "config"
        config.write_text(f'Host *\n    IdentityFile "{other}"\n')
        host = paramiko.RSAKey.generate(2048)
        served = []
        errors = []
        with socket.socket() as listener:
            listener.bind(("127.0.0.1", 0))
            listener.listen(1)
            listener.settimeout(45)
            port = listener.getsockname()[1]
            known_hosts = work / "known_hosts"
            known_hosts.write_text(f"[127.0.0.1]:{port} {host.get_name()} {host.get_base64()}\n")

            phases = ["auto", "exclusive", "loss", "reconnect"]

            def serve():
                try:
                    for phase in phases:
                        conn, _ = listener.accept()
                        with conn:
                            serve_connection(conn, host, client_public, other_public, phase)
                        served.append(phase)
                except Exception as exc:
                    errors.append(exc)

            thread = threading.Thread(target=serve, daemon=True)
            thread.start()
            env = dict(os.environ, MARS_TEST_PORT=str(port), MARS_TEST_KNOWN_HOSTS=str(known_hosts),
                       MARS_TEST_IDENTITY=str(identity), MARS_TEST_CONFIG=str(config))
            cargo = subprocess.run(
                ["cargo", "test", "--locked", "--lib", "session::tests::real_loopback_ssh", "--", "--ignored", "--nocapture"],
                env=env, timeout=110,
            )
            thread.join(2 if cargo.returncode else 12)
            if errors:
                raise RuntimeError("Loopback peer failed") from errors[0]
            if thread.is_alive() or served != phases:
                raise RuntimeError(f"Loopback peer did not complete all checks: {served}")
            if known_hosts.read_text() != f"[127.0.0.1]:{port} {host.get_name()} {host.get_base64()}\n":
                raise RuntimeError("The pinned fixture known_hosts changed")
            print("Verified SSH config fallback in Auto and raw key exclusivity in SSH key mode.")
            if os.environ.get("MARS_TEST_ALLOW_NO_MUX") == "1":
                print("Verified SSH and reconnect, not the production mux authentication signal.")
            else:
                print("Verified SSH, reconnect and per-session mux authentication signals.")
            return cargo.returncode


if __name__ == "__main__":
    raise SystemExit(main())
