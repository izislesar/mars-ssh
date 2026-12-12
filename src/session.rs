//! Linux PTY transport. OpenSSH owns authentication, tty modes, host keys and config.
use crate::{askpass, profiles::AuthMethod};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::net::Ipv6Addr;
use std::os::fd::BorrowedFd;
use std::os::unix::{
    fs::{DirBuilderExt, FileTypeExt},
    net::UnixDatagram,
};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;

const MAX_INPUT: usize = 128 * 1024;
const OUTPUT_CHUNK: usize = 8192;
const EVENT_CAPACITY: usize = 64;

#[derive(Clone, Debug)]
pub struct SshTarget {
    pub host: String,
    pub user: Option<String>,
    pub port: Option<u16>,
    pub identity: Option<PathBuf>,
    pub auth: AuthMethod,
}

#[derive(Debug)]
pub enum SessionEvent {
    Output(Vec<u8>),
    Authenticated,
    AuthenticationPrompt(askpass::Prompt),
    Exited(Option<u32>),
    Fault(String),
}

// OpenSSH starts its local mux listener *after* ssh_login. A different,
// unguessable private path per session prevents cross-pane reuse. Neither
// terminal text nor the remote shell hook is a trusted signal of authentication.
struct Control {
    path: PathBuf,
}

impl Control {
    fn create() -> io::Result<Self> {
        let mut nonce = [0; 16];
        File::open("/dev/urandom")?.read_exact(&mut nonce)?;
        let dir = PathBuf::from(format!("/tmp/mars-ssh-{:032x}", u128::from_ne_bytes(nonce)));
        fs::DirBuilder::new().mode(0o700).create(&dir)?;
        Ok(Self {
            path: dir.join("ctl"),
        })
    }

    fn ready(&self) -> bool {
        self.path
            .symlink_metadata()
            .is_ok_and(|m| m.file_type().is_socket())
    }
}

impl Drop for Control {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
        if let Some(dir) = self.path.parent() {
            let _ = fs::remove_dir(dir);
        }
    }
}

fn ssh_command(
    target: &SshTarget,
    control: &Control,
    retry: bool,
) -> Result<CommandBuilder, String> {
    // Config directives such as ProxyCommand can expand %h and %r into
    // shell commands. argv separation alone is not enough for those fields.
    fn atom(s: &str) -> bool {
        !s.is_empty()
            && !s.starts_with('-')
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    }
    let host = &target.host;
    if !(atom(host) || host.parse::<Ipv6Addr>().is_ok()) {
        return Err("Enter a host, IP address or SSH alias, not a URL or command.".into());
    }
    let mut cmd = CommandBuilder::new("/usr/bin/ssh");
    cmd.env("SSH_ASKPASS_REQUIRE", "never");
    cmd.args([
        "-t",
        "-a",
        "-o",
        "ControlMaster=yes",
        "-o",
        "ControlPersist=no",
        "-o",
        "RemoteCommand=none",
        "-o",
        "PermitLocalCommand=no",
        "-o",
        "ConnectTimeout=15",
        "-o",
        "ServerAliveInterval=20",
        "-o",
        "ServerAliveCountMax=3",
        "-S",
    ]);
    cmd.arg(&control.path);
    // Never auto-accept a new host key on reconnect. A password reconnect
    // uses the same protected askpass path as an initial connection.
    if retry {
        cmd.args(["-o", "StrictHostKeyChecking=yes"]);
        if target.auth != AuthMethod::Password {
            cmd.args(["-o", "BatchMode=yes"]);
        }
    }
    match target.auth {
        AuthMethod::Auto => {} // Preserve OpenSSH config, agent and legacy -i.
        AuthMethod::Key => {
            let identity = target
                .identity
                .as_ref()
                .ok_or("Choose a private key file.")?;
            let path = identity.to_string_lossy();
            if !(identity.is_absolute() || path.starts_with("~/"))
                || path.contains('%')
                || path.contains("${")
            {
                return Err("Use an absolute key path or ~/path, without SSH tokens.".into());
            }
            // IdentityFile and CertificateFile accumulate across SSH config
            // files. IdentitiesOnly=yes does NOT exclude configured keys.
            // This is a direct connection: keep the normal known_hosts
            // checks, but don't load user/system config, agent or sibling
            // certificates. An inaccessible -i must not enable default keys.
            cmd.args([
                "-F",
                "none",
                "-o",
                "IdentityFile=none",
                "-o",
                "CertificateFile=none",
                "-o",
                "IdentityAgent=none",
                "-o",
                "PreferredAuthentications=publickey",
                "-o",
                "PubkeyAuthentication=yes",
                "-o",
                "IdentitiesOnly=yes",
            ]);
        }
        AuthMethod::Password => {
            if target.identity.is_some() {
                return Err("Password sign-in cannot specify a key file.".into());
            }
            // Scope saved credentials to the direct destination. SSH config
            // could otherwise redirect an alias or port, change trust files
            // or send a jump host's prompts to this same askpass helper.
            cmd.args(["-F", "none"]);
            if !retry {
                cmd.args(["-o", "StrictHostKeyChecking=ask"]);
            }
            cmd.args([
                "-o",
                "PreferredAuthentications=password,keyboard-interactive",
                "-o",
                "PasswordAuthentication=yes",
                "-o",
                "KbdInteractiveAuthentication=yes",
                "-o",
                "PubkeyAuthentication=no",
                "-o",
                "BatchMode=no",
            ]);
        }
    }
    if let Some(user) = &target.user {
        if !atom(user) {
            return Err("Invalid SSH user.".into());
        }
        cmd.args(["-l", user]);
    }
    if let Some(port) = target.port {
        if port == 0 {
            return Err("Port must be between 1 and 65535.".into());
        }
        cmd.arg("-p");
        cmd.arg(port.to_string());
    }
    if let Some(identity) = &target.identity {
        let path = identity.to_string_lossy();
        if path.trim().is_empty()
            || path.contains("-----BEGIN ")
            || path.contains("://")
            || path.chars().any(char::is_control)
        {
            return Err("Invalid identity path.".into());
        }
        cmd.arg("-i");
        cmd.arg(identity);
    }
    cmd.args(["--", host]);
    Ok(cmd)
}

fn size(cols: u16, rows: u16) -> PtySize {
    PtySize {
        cols: cols.max(1),
        rows: rows.max(1),
        ..Default::default()
    }
}

pub struct Session {
    master: Box<dyn MasterPty + Send>,
    input: UnixDatagram,
    events: mpsc::Receiver<SessionEvent>,
    finished: bool,
    child: Arc<Mutex<Box<dyn Child + Send + Sync>>>,
    _control: Option<Arc<Control>>,
    askpass: Option<askpass::Broker>,
}

impl Session {
    pub fn start(
        target: &SshTarget,
        cols: u16,
        rows: u16,
        wake: impl Fn() + Send + 'static,
    ) -> Result<Self, String> {
        Self::connect(target, false, cols, rows, wake)
    }

    pub fn start_retry(
        target: &SshTarget,
        cols: u16,
        rows: u16,
        wake: impl Fn() + Send + 'static,
    ) -> Result<Self, String> {
        Self::connect(target, true, cols, rows, wake)
    }

    fn connect(
        target: &SshTarget,
        retry: bool,
        cols: u16,
        rows: u16,
        wake: impl Fn() + Send + 'static,
    ) -> Result<Self, String> {
        let control = Control::create()
            .map_err(|e| format!("Cannot create private SSH socket directory: {e}"))?;
        let mut command = ssh_command(target, &control, retry)?;
        let askpass = if target.auth == AuthMethod::Password {
            Some(
                askpass::Broker::configure(
                    &mut command,
                    control.path.parent().expect("private SSH socket directory"),
                )
                .map_err(|e| format!("Cannot start the SSH password dialog: {e}"))?,
            )
        } else {
            None
        };
        let control = Arc::new(control);
        let mut session = match Self::spawn(command, Some(control.clone()), cols, rows, wake) {
            Ok(session) => session,
            Err(error) => {
                drop(askpass);
                return Err(error);
            }
        };
        session.askpass = askpass;
        Ok(session)
    }

    pub fn demo(cols: u16, rows: u16, wake: impl Fn() + Send + 'static) -> Result<Self, String> {
        let mut cmd = CommandBuilder::new("/bin/bash");
        cmd.args(["--noprofile", "--norc", "-i"]);
        cmd.env("HISTFILE", "/dev/null");
        cmd.env_remove("PROMPT_COMMAND");
        Self::spawn(cmd, None, cols, rows, wake)
    }

    fn spawn(
        mut cmd: CommandBuilder,
        control: Option<Arc<Control>>,
        cols: u16,
        rows: u16,
        wake: impl Fn() + Send + 'static,
    ) -> Result<Self, String> {
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        cmd.env_remove("LINES");
        cmd.env_remove("COLUMNS");
        let pty = native_pty_system()
            .openpty(size(cols, rows))
            .map_err(|e| format!("Cannot allocate PTY: {e}"))?;
        // Never take portable-pty's writer: its Unix Drop writes newline + EOF,
        // which risks executing an unfinished command when a pane closes.
        let raw = pty
            .master
            .as_raw_fd()
            .ok_or("PTY lacks a Linux file descriptor")?;
        // SAFETY: master owns this live fd; only borrow until the CLOEXEC dup.
        let fd = unsafe { BorrowedFd::borrow_raw(raw) }
            .try_clone_to_owned()
            .map_err(|e| e.to_string())?;
        let flags = fcntl_getfl(&fd).map_err(|e| e.to_string())?;
        fcntl_setfl(&fd, flags | OFlags::NONBLOCK).map_err(|e| e.to_string())?;
        let (input, incoming) = UnixDatagram::pair().map_err(|e| e.to_string())?;
        input.set_nonblocking(true).map_err(|e| e.to_string())?;
        incoming.set_nonblocking(true).map_err(|e| e.to_string())?;
        let (tx, events) = mpsc::sync_channel(EVENT_CAPACITY);
        let child = pty
            .slave
            .spawn_command(cmd)
            .map_err(|e| format!("Cannot start terminal process: {e}"))?;
        drop(pty.slave);
        let child = Arc::new(Mutex::new(child));
        let session = Self {
            master: pty.master,
            input,
            events,
            finished: false,
            child: child.clone(),
            _control: control.clone(),
            askpass: None,
        };
        thread::Builder::new()
            .name("mars-pty".into())
            .spawn(move || {
                // Backpressure must pause PTY *reads*, never PTY input.
                let emit = |event| match tx.try_send(event) {
                    Ok(()) => {
                        wake();
                        Ok(None)
                    }
                    Err(mpsc::TrySendError::Full(event)) => Ok(Some(event)),
                    Err(mpsc::TrySendError::Disconnected(_)) => {
                        Err(io::ErrorKind::BrokenPipe.into())
                    }
                };
                let event = match pump(fd.into(), incoming, &child, control.as_deref(), &emit) {
                    Ok(code) => SessionEvent::Exited(code),
                    Err(e) => SessionEvent::Fault(format!("PTY: {e}")),
                };
                // Only terminal events may wait for a queue slot. No child
                // input remains to service; disconnecting the receiver wakes us.
                if tx.send(event).is_ok() {
                    wake();
                }
            })
            .map_err(|e| format!("Cannot start PTY worker: {e}"))?;
        Ok(session)
    }

    /// A refusal is local backpressure, not evidence that OpenSSH exited.
    /// No bytes are queued for retry: each Session owns a fresh socketpair.
    pub fn send(&self, bytes: &[u8]) -> Result<(), String> {
        if self.finished {
            return Err("Terminal session has ended.".into());
        }
        if bytes.is_empty() {
            return Ok(());
        }
        if bytes.len() > MAX_INPUT {
            return Err("Paste exceeds the 128 KiB input limit.".into());
        }
        // A bounded datagram queue accepts the entire key/paste or none of it.
        self.input
            .send(bytes)
            .map(|_| ())
            .map_err(|e| format!("Terminal input unavailable: {e}"))
    }

    pub fn resize(&self, cols: u16, rows: u16) -> Result<(), String> {
        self.master
            .resize(size(cols, rows))
            .map_err(|e| format!("PTY resize: {e}"))
    }

    pub fn poll(&mut self) -> Option<SessionEvent> {
        if self.finished {
            return None;
        }
        let event = match self.events.try_recv() {
            Ok(event) => event,
            Err(mpsc::TryRecvError::Empty) => {
                return self
                    .askpass
                    .as_ref()?
                    .poll()
                    .map(SessionEvent::AuthenticationPrompt);
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                SessionEvent::Fault("PTY worker stopped unexpectedly.".into())
            }
        };
        self.finished = matches!(event, SessionEvent::Exited(_) | SessionEvent::Fault(_));
        Some(event)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.askpass = None;
        // Serialize with try_wait to avoid signalling a reaped/reused pid.
        // Lock is never held across PTY I/O, backpressure or UI callbacks.
        let mut child = self.child.lock().unwrap_or_else(|e| e.into_inner());
        if let Ok(None) = child.try_wait() {
            let _ = child.kill(); // portable-pty: SIGHUP, grace period, then SIGKILL.
            let _ = child.wait();
        }
    }
}

fn pump(
    mut pty: File,
    incoming: UnixDatagram,
    child: &Mutex<Box<dyn Child + Send + Sync>>,
    mut control: Option<&Control>,
    emit: &impl Fn(SessionEvent) -> io::Result<Option<SessionEvent>>,
) -> io::Result<Option<u32>> {
    let mut input = vec![0; MAX_INPUT];
    let mut pending = 0..0;
    let mut output = [0; OUTPUT_CHUNK];
    let timeout = Timespec {
        tv_sec: 0,
        tv_nsec: 100_000_000,
    };
    let backoff = Timespec {
        tv_sec: 0,
        tv_nsec: 5_000_000,
    };
    let mut waiting = None;
    loop {
        if waiting.is_none() && control.is_some_and(Control::ready) {
            control = None;
            waiting = Some(SessionEvent::Authenticated);
        }
        if let Some(event) = waiting.take() {
            waiting = emit(event)?;
        }
        // Keep at most one event outside the bounded channel. A slow UI
        // eventually stops the producer through normal kernel PTY flow control.
        let busy = !pending.is_empty();
        let mut interest = if waiting.is_none() {
            PollFlags::IN
        } else {
            PollFlags::empty()
        };
        if busy {
            interest |= PollFlags::OUT;
        }
        let mut fds = [
            PollFd::new(&pty, interest),
            PollFd::new(
                &incoming,
                if busy {
                    PollFlags::empty()
                } else {
                    PollFlags::IN
                },
            ),
        ];
        let delay = if waiting.is_some() {
            &backoff
        } else {
            &timeout
        };
        match poll(&mut fds, Some(delay)) {
            Err(rustix::io::Errno::INTR) => continue,
            Err(e) => return Err(e.into()),
            Ok(_) => {}
        }
        let ready = fds[0].revents();
        let has_input = fds[1].revents().contains(PollFlags::IN);
        let status = child.lock().unwrap_or_else(|e| e.into_inner()).try_wait()?;
        // Drain queued output before reporting exit. Limit each pass so a
        // continuously printing command cannot starve the input side.
        if waiting.is_none()
            && (status.is_some()
                || ready.intersects(PollFlags::IN | PollFlags::HUP | PollFlags::ERR))
        {
            for _ in 0..16 {
                match pty.read(&mut output) {
                    Ok(0) => break,
                    Ok(n) => {
                        waiting = emit(SessionEvent::Output(output[..n].to_vec()))?;
                        if waiting.is_some() {
                            break;
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e)
                        if e.kind() == io::ErrorKind::WouldBlock
                            || e.raw_os_error() == Some(rustix::io::Errno::IO.raw_os_error()) =>
                    {
                        break;
                    }
                    Err(e) => return Err(e),
                }
            }
        }
        if let Some(status) = status {
            if waiting.is_none() {
                return Ok(status.signal().is_none().then(|| status.exit_code()));
            }
            thread::sleep(std::time::Duration::from_millis(5));
            continue;
        }
        if ready.intersects(PollFlags::HUP | PollFlags::ERR) {
            thread::sleep(std::time::Duration::from_millis(5));
            continue;
        }
        if has_input {
            pending = 0..incoming.recv(&mut input)?;
        }
        if !pending.is_empty() {
            match pty.write(&input[pending.clone()]) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => {
                    // Input can include password or MFA bytes. Do not retain
                    // old keystrokes in this long-lived scratch buffer.
                    input[pending.start..pending.start + n].fill(0);
                    pending.start += n;
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
                    ) => {}
                Err(e) => return Err(e),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        os::unix::{fs::PermissionsExt, net::UnixListener},
        time::{Duration, Instant},
    };

    fn target() -> SshTarget {
        SshTarget {
            host: "db-lab".into(),
            user: None,
            port: None,
            identity: None,
            auth: AuthMethod::Auto,
        }
    }

    #[test]
    fn config_alias_and_retry_policy() {
        let marker = Control::create().unwrap();
        let normal = ssh_command(&target(), &marker, false).unwrap();
        let args = normal.get_argv();
        assert_eq!(args[0], "/usr/bin/ssh");
        assert_eq!(args[args.len() - 2], "--");
        assert_eq!(args.last().unwrap(), "db-lab");
        for flag in [
            "-F",
            "-l",
            "-p",
            "-i",
            "BatchMode=yes",
            "StrictHostKeyChecking=no",
        ] {
            assert!(!args.iter().any(|a| a == flag));
        }
        let custom = SshTarget {
            host: "2001:db8::1".into(),
            user: Some("ops".into()),
            port: Some(2222),
            identity: Some("/home/u/key with spaces".into()),
            auth: AuthMethod::Key,
        };
        let retry = ssh_command(&custom, &marker, true).unwrap();
        for arg in [
            "-t",
            "-a",
            "BatchMode=yes",
            "StrictHostKeyChecking=yes",
            "ControlMaster=yes",
            "ControlPersist=no",
            "ops",
            "2222",
            "/home/u/key with spaces",
        ] {
            assert!(retry.get_argv().iter().any(|a| a == arg), "{arg}");
        }
    }

    #[test]
    fn authentication_is_scoped_to_the_requested_method() {
        let control = Control::create().unwrap();
        for auth in [AuthMethod::Auto, AuthMethod::Key, AuthMethod::Password] {
            for retry in [false, true] {
                let t = SshTarget {
                    auth,
                    identity: (auth != AuthMethod::Password).then(|| "/example/key file".into()),
                    ..target()
                };
                let cmd = ssh_command(&t, &control, retry).unwrap();
                let has = |s: &str| cmd.get_argv().iter().any(|a| a == s);
                assert_eq!(has("StrictHostKeyChecking=yes"), retry);
                assert!(!has("StrictHostKeyChecking=no"));
                assert_eq!(has("BatchMode=yes"), retry && auth != AuthMethod::Password);
                assert_eq!(has("BatchMode=no"), auth == AuthMethod::Password);
                assert_eq!(has("-i"), auth != AuthMethod::Password);
                assert_eq!(has("/example/key file"), auth != AuthMethod::Password);
                assert_eq!(has("IdentitiesOnly=yes"), auth == AuthMethod::Key);
                assert_eq!(has("-F"), auth != AuthMethod::Auto);
                assert_eq!(
                    has("StrictHostKeyChecking=ask"),
                    auth == AuthMethod::Password && !retry
                );
                for arg in [
                    "IdentityAgent=none",
                    "IdentityFile=none",
                    "CertificateFile=none",
                ] {
                    assert_eq!(has(arg), auth == AuthMethod::Key, "{arg} in {auth:?}");
                }
                if auth != AuthMethod::Auto {
                    assert!(
                        cmd.get_argv()
                            .windows(2)
                            .any(|w| w[0] == "-F" && w[1] == "none")
                    );
                }
                assert_eq!(
                    has("PreferredAuthentications=publickey"),
                    auth == AuthMethod::Key
                );
                assert_eq!(has("PubkeyAuthentication=no"), auth == AuthMethod::Password);
                assert_eq!(
                    has("PreferredAuthentications=password,keyboard-interactive"),
                    auth == AuthMethod::Password
                );
                assert_eq!(
                    has("PasswordAuthentication=yes"),
                    auth == AuthMethod::Password
                );
                assert_eq!(
                    has("KbdInteractiveAuthentication=yes"),
                    auth == AuthMethod::Password
                );
                assert_eq!(
                    cmd.get_env("SSH_ASKPASS_REQUIRE"),
                    Some(std::ffi::OsStr::new("never"))
                );
            }
        }
        let key_missing = SshTarget {
            auth: AuthMethod::Key,
            ..target()
        };
        assert!(ssh_command(&key_missing, &control, false).is_err());
        let stale_key = SshTarget {
            auth: AuthMethod::Password,
            identity: Some("example".into()),
            ..target()
        };
        assert!(ssh_command(&stale_key, &control, false).is_err());
    }

    #[test]
    fn explicit_key_uses_one_literal_path_and_does_not_expand_ssh_tokens() {
        let control = Control::create().unwrap();
        for path in [
            "~/key with spaces",
            "/keys/client",
            "none",
            "~other/key",
            "/keys/%h",
            "/keys/${KEY}",
        ] {
            let target = SshTarget {
                auth: AuthMethod::Key,
                identity: Some(path.into()),
                ..target()
            };
            let cmd = ssh_command(&target, &control, false);
            if matches!(path, "~/key with spaces" | "/keys/client") {
                let cmd = cmd.unwrap();
                let args = cmd.get_argv();
                assert_eq!(args.iter().filter(|arg| *arg == "-i").count(), 1);
                assert!(args.windows(2).any(|w| w[0] == "-i" && w[1] == path));
            } else {
                assert!(cmd.is_err());
            }
        }
    }

    #[test]
    fn unsafe_fields_rejected_without_spawn() {
        let marker = Control::create().unwrap();
        for host in [
            "",
            "-oProxyCommand=x",
            "x\nUser u",
            "user@example",
            "ssh://foo",
            "a;echo",
            "h:22",
            "$(id)",
        ] {
            let t = SshTarget {
                host: host.into(),
                ..target()
            };
            assert!(ssh_command(&t, &marker, false).is_err(), "{host}");
        }
        let t = SshTarget {
            user: Some("x;id".into()),
            ..target()
        };
        assert!(ssh_command(&t, &marker, false).is_err());
        let t = SshTarget {
            port: Some(0),
            ..target()
        };
        assert!(ssh_command(&t, &marker, false).is_err());
    }

    #[test]
    fn only_a_private_socket_signals_authentication() {
        let control = Control::create().unwrap();
        let path = control.path.clone();
        let dir = path.parent().unwrap();
        assert_eq!(
            fs::metadata(dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert!(!control.ready());
        fs::write(&path, "Authenticated").unwrap();
        assert!(!control.ready());
        fs::remove_file(&path).unwrap();
        match UnixListener::bind(&path) {
            Ok(_listener) => assert!(control.ready()),
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                // Some CI sandboxes disable pathname sockets. Exercise rejection
                // of a symlink to an actual anonymous socket in that case.
                use std::os::fd::AsRawFd;
                let (socket, _) = UnixDatagram::pair().unwrap();
                let fd_path = format!("/proc/self/fd/{}", socket.as_raw_fd());
                assert!(fs::metadata(&fd_path).unwrap().file_type().is_socket());
                std::os::unix::fs::symlink(fd_path, &path).unwrap();
                assert!(!control.ready());
            }
            Err(e) => panic!("Cannot open test socket: {e}"),
        }
        drop(control);
        assert!(!dir.exists());
    }

    #[test]
    fn local_interactive_pty_resize_io_and_exit_order() {
        let mut session = Session::demo(80, 24, || {}).unwrap();
        session.resize(117, 41).unwrap();
        session
            .send(b"stty size; printf 'last-%s' line; exit 7\r")
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut output = Vec::new();
        loop {
            assert!(
                Instant::now() < deadline,
                "PTY timed out: {:?}",
                String::from_utf8_lossy(&output)
            );
            match session.poll() {
                Some(SessionEvent::Output(bytes)) => output.extend(bytes),
                Some(SessionEvent::Exited(code)) => {
                    assert_eq!(code, Some(7));
                    break;
                }
                Some(SessionEvent::Fault(e)) => panic!("{e}"),
                Some(SessionEvent::Authenticated | SessionEvent::AuthenticationPrompt(_)) => {
                    panic!("a demo shell isn't SSH")
                }
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        }
        let text = String::from_utf8_lossy(&output);
        assert!(text.contains("41 117"), "{text}");
        assert!(text.contains("last-line"), "{text}");
    }

    #[test]
    fn abrupt_exit_discards_queued_input_before_a_fresh_pty_is_started() {
        use crate::reconnect::Reconnect;

        let mut policy = Reconnect::default();
        policy.set_enabled(true);
        // Freeze the pump after its first output. At this barrier the old
        // process is running but *no* datagram can have reached it yet.
        let (ready, barrier) = std::sync::mpsc::channel();
        let (release, blocked) = std::sync::mpsc::channel::<()>();
        let once = std::sync::Once::new();
        let mut sleeping = CommandBuilder::new("/bin/sh");
        sleeping.args(["-c", "printf ready; exec sleep 15"]);
        let mut old = Session::spawn(sleeping, None, 80, 24, move || {
            once.call_once(|| {
                ready.send(()).unwrap();
                let _ = blocked.recv_timeout(Duration::from_secs(5));
            });
        })
        .unwrap();
        barrier.recv_timeout(Duration::from_secs(5)).unwrap();
        // This is a local PTY test: emulate a previously verified connection
        // independently of the prompt text or any other terminal output.
        policy.connected();
        old.send(b"echo NEVER-REPLAY-THIS\r").unwrap();
        let refused = (0..2048).any(|_| old.send(&[b'x'; 8192]).is_err());
        assert!(refused, "input must be bounded and non-blocking");
        {
            let mut child = old.child.lock().unwrap();
            child.kill().unwrap();
            child.wait().unwrap();
        }
        release.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            assert!(Instant::now() < deadline);
            match old.poll() {
                Some(SessionEvent::Exited(code)) => {
                    assert_ne!(code, Some(0));
                    break;
                }
                Some(SessionEvent::Output(_)) => {}
                None => thread::sleep(Duration::from_millis(5)),
                unexpected => panic!("unexpected event: {unexpected:?}"),
            }
        }
        assert!(old.send(b"stale").is_err());
        assert!(old.poll().is_none(), "must not report an exit twice");
        drop(old);
        let now = Instant::now();
        policy.disconnected(true, now);
        assert!(!policy.take_due(now));
        assert!(policy.take_due(now + Duration::from_secs(1)));
        let mut fresh = Session::demo(80, 24, || {}).unwrap();
        policy.connected();
        fresh.send(b"printf 'FRESH-%s' ONLY; exit 0\r").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut bytes = Vec::new();
        loop {
            assert!(Instant::now() < deadline);
            match fresh.poll() {
                Some(SessionEvent::Output(chunk)) => bytes.extend(chunk),
                Some(SessionEvent::Exited(Some(0))) => break,
                None => thread::sleep(Duration::from_millis(5)),
                unexpected => panic!("unexpected event: {unexpected:?}"),
            }
        }
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.contains("FRESH-ONLY"));
        assert!(!text.contains("NEVER-REPLAY-THIS"));
        policy.disconnected(false, now + Duration::from_secs(1));
        assert!(policy.remaining(now).is_none());
    }

    #[test]
    fn an_unexpected_worker_disconnect_is_one_fault_not_a_stuck_pane() {
        let mut session = Session::demo(80, 24, || {}).unwrap();
        let (tx, rx) = mpsc::sync_channel(1);
        session.events = rx;
        drop(tx);
        assert!(matches!(session.poll(), Some(SessionEvent::Fault(_))));
        assert!(session.poll().is_none());
    }

    // Temporary, isolated key and pinned host key from scripts/test-loopback.py.
    fn loopback_session(retry: bool, no_mux: bool, auth: AuthMethod) -> Session {
        let port = std::env::var("MARS_TEST_PORT")
            .unwrap()
            .parse::<u16>()
            .unwrap();
        let hosts = std::env::var("MARS_TEST_KNOWN_HOSTS").unwrap();
        let config = std::env::var("MARS_TEST_CONFIG").unwrap();
        let key = PathBuf::from(std::env::var_os("MARS_TEST_IDENTITY").unwrap());
        assert!(std::path::Path::new(&hosts).is_absolute() && key.is_absolute());
        let target = SshTarget {
            host: "127.0.0.1".into(),
            user: Some("mars".into()),
            port: Some(port),
            identity: Some(key),
            auth,
        };
        let control = Arc::new(Control::create().unwrap());
        let mut cmd = ssh_command(&target, &control, retry).unwrap();
        if no_mux {
            for arg in cmd.get_argv_mut() {
                if arg == "ControlMaster=yes" {
                    *arg = "ControlMaster=no".into();
                } else if arg == control.path.as_os_str() {
                    *arg = "none".into();
                }
            }
        }
        let known_hosts = format!("UserKnownHostsFile={hosts}");
        cmd.get_argv_mut().splice(
            1..1,
            [
                "-F",
                &config,
                "-o",
                known_hosts.as_str(),
                "-o",
                "GlobalKnownHostsFile=/dev/null",
                "-o",
                "StrictHostKeyChecking=yes",
                "-o",
                "IdentityAgent=none",
                "-o",
                "IdentitiesOnly=yes",
                "-o",
                "UpdateHostKeys=no",
            ]
            .map(std::ffi::OsString::from),
        );
        Session::spawn(cmd, Some(control), 80, 24, || {}).unwrap()
    }

    #[test]
    #[ignore = "requires an explicitly provisioned loopback password fixture"]
    fn real_loopback_gui_password() {
        use crate::askpass::PromptKind;
        use zeroize::Zeroizing;
        let port = std::env::var("MARS_TEST_PASSWORD_PORT")
            .unwrap()
            .parse()
            .unwrap();
        let hosts = std::env::var("MARS_TEST_PASSWORD_HOSTS").unwrap();
        let other_hosts = std::env::var("MARS_TEST_PASSWORD_CANCEL_HOSTS").unwrap();
        let helper = PathBuf::from(std::env::var_os("MARS_TEST_PASSWORD_EXE").unwrap());
        use crate::credentials::{Login, Scope, TestRing};
        let ring = TestRing::default();
        let mut p = crate::profiles::Profile {
            host: "127.0.0.1".into(),
            user: Some("mars".into()),
            port: Some(port),
            auth: AuthMethod::Password,
            ..Default::default()
        };
        p.renew_credential().unwrap();
        let scope = Scope::from_profile(&p).unwrap();
        for phase in [
            "initial",
            "retry",
            "changed",
            "changed_direct",
            "cancel",
            "mfa",
        ] {
            let mut vault = ring.open();
            if phase == "initial" || phase == "retry" {
                let value = if phase == "initial" {
                    "wrong synthetic"
                } else {
                    "fresh synthetic"
                };
                vault.store(&scope, Zeroizing::new(value.into()));
            }
            let mut login = Login::default();
            login.scope = Some(scope.clone());
            let retry = matches!(phase, "retry" | "changed");
            let control = Arc::new(Control::create().unwrap());
            let target = SshTarget {
                host: "127.0.0.1".into(),
                user: Some("mars".into()),
                port: Some(port),
                identity: None,
                auth: AuthMethod::Password,
            };
            let mut command = ssh_command(&target, &control, retry).unwrap();
            for arg in command.get_argv_mut() {
                if arg == "ControlMaster=yes" {
                    *arg = "ControlMaster=no".into();
                } else if arg == control.path.as_os_str() {
                    *arg = "none".into();
                }
            }
            let hosts = format!(
                "UserKnownHostsFile={}",
                if phase == "cancel" {
                    &other_hosts
                } else {
                    &hosts
                }
            );
            command.get_argv_mut().splice(
                1..1,
                [
                    "-o",
                    &hosts,
                    "-o",
                    "GlobalKnownHostsFile=/dev/null",
                    "-o",
                    "UpdateHostKeys=no",
                ]
                .map(std::ffi::OsString::from),
            );
            let broker = askpass::Broker::configure_with_helper(
                &mut command,
                control.path.parent().unwrap(),
                &helper,
            )
            .unwrap();
            let ticket = control.path.with_file_name("askpass");
            assert_eq!(
                fs::metadata(&ticket).unwrap().permissions().mode() & 0o777,
                0o600
            );
            let mut session =
                Session::spawn(command, Some(control.clone()), 80, 24, || {}).unwrap();
            session.askpass = Some(broker);
            let deadline = Instant::now() + Duration::from_secs(12);
            let mut prompts = vec![];
            let mut output = Vec::new();
            let mut answers = 0;
            loop {
                assert!(
                    Instant::now() < deadline,
                    "timed out in {phase}; prompts={prompts:?}"
                );
                assert!(login.poll().is_none(), "test keyring lookup failed");
                match session.poll() {
                    Some(SessionEvent::Output(bytes)) => output.extend(bytes),
                    Some(SessionEvent::AuthenticationPrompt(prompt)) => {
                        prompts.push(prompt.kind);
                        let Some(prompt) = login.request(prompt, &mut vault) else {
                            assert!(matches!(phase, "initial" | "retry"));
                            continue;
                        };
                        let answer = match prompt.kind {
                            PromptKind::HostKey => {
                                assert!(prompt.description.contains("SHA256:"));
                                if phase == "cancel" {
                                    drop(prompt);
                                    continue;
                                }
                                assert_eq!(phase, "initial");
                                "yes"
                            }
                            PromptKind::Secret => {
                                answers += 1;
                                match (phase, answers) {
                                    ("initial", 1) => {
                                        assert!(login.message.unwrap().contains("rejected"));
                                        "good ß password"
                                    }
                                    ("mfa", 1) => {
                                        assert!(!login.is_password(&prompt));
                                        "fixture code"
                                    }
                                    _ => panic!("unexpected password request in {phase}"),
                                }
                            }
                            PromptKind::Confirm => panic!("unexpected confirmation in {phase}"),
                        };
                        if prompt.kind == PromptKind::HostKey {
                            let reads = ring.reads.load(std::sync::atomic::Ordering::SeqCst);
                            assert_eq!(reads, 0, "queried keyring before host verification");
                        }
                        let answer = Zeroizing::new(answer.into());
                        login.entered(&prompt, &answer);
                        prompt.submit(answer);
                    }
                    Some(SessionEvent::Exited(code)) => {
                        assert_eq!(
                            code,
                            Some(if matches!(phase, "initial" | "retry" | "mfa") {
                                0
                            } else {
                                255
                            }),
                            "phase={phase}, output={}",
                            String::from_utf8_lossy(&output)
                        );
                        break;
                    }
                    Some(SessionEvent::Fault(e)) => panic!("{e}"),
                    Some(SessionEvent::Authenticated) => {
                        panic!("the test does not run SSH multiplexing")
                    }
                    None => thread::sleep(Duration::from_millis(5)),
                }
            }
            let output = String::from_utf8_lossy(&output);
            let expected: &[PromptKind] = match phase {
                "initial" => &[PromptKind::HostKey, PromptKind::Secret, PromptKind::Secret],
                "retry" | "mfa" => &[PromptKind::Secret],
                "changed" | "changed_direct" => &[],
                "cancel" => &[PromptKind::HostKey],
                _ => unreachable!(),
            };
            assert_eq!(prompts, expected, "{phase}: {output}");
            let reads = ring.reads.load(std::sync::atomic::Ordering::SeqCst);
            assert_eq!(
                reads,
                if phase == "initial" { 1 } else { 2 },
                "unexpected lookup in {phase}"
            );
            for secret in [
                "wrong synthetic",
                "good ß password",
                "fresh synthetic",
                "fixture code",
            ] {
                assert!(!output.contains(secret), "credential echoed in {phase}");
            }
            drop(session);
            assert!(!ticket.exists());
        }
    }

    #[test]
    #[ignore = "requires an explicitly provisioned loopback fixture"]
    fn real_loopback_ssh() {
        use crate::reconnect::Reconnect;

        let no_mux = std::env::var("MARS_TEST_ALLOW_NO_MUX").as_deref() == Ok("1");
        // The fixture only accepts the second IdentityFile from its config.
        // Auto must still be able to use it; explicit Key must fail closed.
        for method in [AuthMethod::Auto, AuthMethod::Key] {
            let mut session = loopback_session(false, no_mux, method);
            let deadline = Instant::now() + Duration::from_secs(12);
            let mut output = Vec::new();
            loop {
                assert!(Instant::now() < deadline, "timed out checking {method:?}");
                match session.poll() {
                    Some(SessionEvent::Output(bytes)) => output.extend(bytes),
                    Some(SessionEvent::Authenticated) => {
                        assert!(method == AuthMethod::Auto && !no_mux);
                    }
                    Some(SessionEvent::Exited(code)) => {
                        let auto = method == AuthMethod::Auto;
                        assert_eq!(code, Some(if auto { 0 } else { 255 }), "{method:?}");
                        assert_eq!(
                            String::from_utf8_lossy(&output).contains("MARS-OTHER"),
                            auto
                        );
                        break;
                    }
                    Some(SessionEvent::Fault(e)) => panic!("{e}"),
                    Some(SessionEvent::AuthenticationPrompt(_)) => {
                        panic!("Key auth shouldn't use the GUI password broker")
                    }
                    None => thread::sleep(Duration::from_millis(5)),
                }
            }
        }
        let mut policy = Reconnect::default();
        policy.set_enabled(true);
        let mut now = Instant::now();
        for retry in [false, true] {
            let marker = if retry {
                "MARS-READY-NEW"
            } else {
                "MARS-READY-OLD"
            };
            let mut session = loopback_session(retry, no_mux, AuthMethod::Key);
            let deadline = Instant::now() + Duration::from_secs(15);
            let mut output = Vec::new();
            let (mut auth, mut resized, mut sent) = (false, false, false);
            loop {
                let text = String::from_utf8_lossy(&output);
                assert!(Instant::now() < deadline, "timed out: {text}");
                if !resized && (auth || no_mux) && text.contains(marker) {
                    // In restricted CI the fixture's unique, pinned peer has
                    // provided evidence out of band. Do NOT synthesize a
                    // transport Authenticated event or accept banners in prod.
                    if no_mux {
                        policy.connected();
                    }
                    session.resize(117, 41).unwrap();
                    resized = true;
                }
                if resized && !sent && text.contains("MARS-RESIZED") {
                    let bytes: &[u8] = if retry {
                        b"exit\r"
                    } else {
                        b"unfinished-before-loss"
                    };
                    session.send(bytes).unwrap();
                    sent = true;
                }
                match session.poll() {
                    Some(SessionEvent::Output(bytes)) => output.extend(bytes),
                    Some(SessionEvent::Authenticated) => {
                        assert!(!auth && !no_mux);
                        auth = true;
                        policy.connected();
                    }
                    Some(SessionEvent::Exited(code)) => {
                        assert_eq!(code, Some(if retry { 0 } else { 255 }), "{text}");
                        assert!(sent);
                        assert_eq!(auth, !no_mux);
                        assert_eq!(text.contains("MARS-BYE"), retry, "{text}");
                        assert!(session.send(b"stale").is_err());
                        drop(session);
                        policy.disconnected(code == Some(255), now);
                        break;
                    }
                    Some(SessionEvent::Fault(e)) => panic!("{e}"),
                    Some(SessionEvent::AuthenticationPrompt(_)) => {
                        panic!("Key auth shouldn't use the GUI password broker")
                    }
                    None => thread::sleep(Duration::from_millis(5)),
                }
            }
            if !retry {
                assert!(!policy.take_due(now + Duration::from_millis(999)));
                now += Duration::from_secs(1);
                assert!(policy.take_due(now));
                assert!(!policy.take_due(now));
            }
        }
        assert!(policy.remaining(now).is_none());
    }

    #[test]
    fn ctrl_c_reaches_the_child_even_when_output_is_backpressured() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let count = Arc::new(AtomicUsize::new(0));
        let observed = count.clone();
        let session = Session::spawn(CommandBuilder::new("yes"), None, 80, 24, move || {
            observed.fetch_add(1, Ordering::Relaxed);
        })
        .unwrap();
        // Intentionally don't call Session::poll: the UI's bounded output
        // queue is full. Input still needs to reach the PTY line discipline.
        let deadline = Instant::now() + Duration::from_secs(3);
        while count.load(Ordering::Relaxed) < EVENT_CAPACITY {
            assert!(Instant::now() < deadline, "failed to saturate output");
            thread::sleep(Duration::from_millis(5));
        }
        session.send(b"\x03").unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while session.child.lock().unwrap().try_wait().unwrap().is_none() {
            assert!(
                Instant::now() < deadline,
                "Ctrl+C blocked behind GUI output"
            );
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(count.load(Ordering::Relaxed), EVENT_CAPACITY);
    }

    #[test]
    fn a_stalled_gui_receives_all_output_before_exit() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        const BYTES: usize = OUTPUT_CHUNK * (EVENT_CAPACITY + 20);
        let mut command = CommandBuilder::new("head");
        command.args(["-c", &BYTES.to_string(), "/dev/zero"]);
        let count = Arc::new(AtomicUsize::new(0));
        let observed = count.clone();
        let mut session = Session::spawn(command, None, 80, 24, move || {
            observed.fetch_add(1, Ordering::Relaxed);
        })
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while count.load(Ordering::Relaxed) < EVENT_CAPACITY {
            assert!(Instant::now() < deadline, "output did not saturate");
            thread::sleep(Duration::from_millis(5));
        }
        let mut received = 0;
        loop {
            assert!(
                Instant::now() < deadline,
                "worker stalled after {received} bytes"
            );
            match session.poll() {
                Some(SessionEvent::Output(bytes)) => {
                    assert!(bytes.iter().all(|b| *b == 0));
                    received += bytes.len();
                }
                Some(SessionEvent::Exited(Some(0))) => break,
                None => thread::sleep(Duration::from_millis(1)),
                event => panic!("unexpected event: {event:?}"),
            }
        }
        assert_eq!(received, BYTES);
        assert!(session.poll().is_none());
    }

    #[test]
    fn closing_a_busy_session_reaps_without_draining_gui_queue() {
        let session = Session::demo(80, 24, || {}).unwrap();
        session.send(b"while :; do echo busy; done\r").unwrap();
        assert!(session.send(&vec![0; MAX_INPUT + 1]).is_err());
        std::thread::sleep(Duration::from_millis(60));
        let now = Instant::now();
        drop(session);
        assert!(now.elapsed() < Duration::from_secs(2));
    }
}
