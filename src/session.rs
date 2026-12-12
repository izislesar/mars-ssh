//! Linux PTY transport. OpenSSH owns authentication, tty modes, host keys and config.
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

#[derive(Clone, Debug)]
pub struct SshTarget {
    pub host: String,
    pub user: Option<String>,
    pub port: Option<u16>,
    pub identity: Option<PathBuf>,
}

#[derive(Debug)]
pub enum SessionEvent {
    Output(Vec<u8>),
    Authenticated,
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
    if retry {
        cmd.args(["-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=yes"]);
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
        if identity.as_os_str().is_empty()
            || identity.to_string_lossy().chars().any(char::is_control)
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
    child: Arc<Mutex<Box<dyn Child + Send + Sync>>>,
    _control: Option<Arc<Control>>,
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
        let command = ssh_command(target, &control, retry)?;
        Self::spawn(command, Some(Arc::new(control)), cols, rows, wake)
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
        let (tx, events) = mpsc::sync_channel(64);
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
            child: child.clone(),
            _control: control.clone(),
        };
        thread::Builder::new()
            .name("mars-pty".into())
            .spawn(move || {
                let emit = |event| {
                    tx.send(event).map_err(|_| io::ErrorKind::BrokenPipe)?;
                    wake();
                    Ok(())
                };
                let event = match pump(fd.into(), incoming, &child, control.as_deref(), &emit) {
                    Ok(code) => SessionEvent::Exited(code),
                    Err(e) => SessionEvent::Fault(format!("PTY: {e}")),
                };
                let _ = emit(event);
            })
            .map_err(|e| format!("Cannot start PTY worker: {e}"))?;
        Ok(session)
    }

    pub fn send(&self, bytes: &[u8]) -> Result<(), String> {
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
        self.events.try_recv().ok()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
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
    emit: &impl Fn(SessionEvent) -> io::Result<()>,
) -> io::Result<Option<u32>> {
    let mut input = vec![0; MAX_INPUT];
    let mut pending = 0..0;
    let mut output = [0; OUTPUT_CHUNK];
    let timeout = Timespec {
        tv_sec: 0,
        tv_nsec: 100_000_000,
    };
    loop {
        if control.is_some_and(Control::ready) {
            control = None;
            emit(SessionEvent::Authenticated)?;
        }
        let busy = !pending.is_empty();
        let mut fds = [
            PollFd::new(
                &pty,
                if busy {
                    PollFlags::IN | PollFlags::OUT
                } else {
                    PollFlags::IN
                },
            ),
            PollFd::new(
                &incoming,
                if busy {
                    PollFlags::empty()
                } else {
                    PollFlags::IN
                },
            ),
        ];
        match poll(&mut fds, Some(&timeout)) {
            Err(rustix::io::Errno::INTR) => continue,
            Err(e) => return Err(e.into()),
            Ok(_) => {}
        }
        let ready = fds[0].revents();
        let has_input = fds[1].revents().contains(PollFlags::IN);
        let status = child.lock().unwrap_or_else(|e| e.into_inner()).try_wait()?;
        // Drain queued output before reporting exit. Limit each pass so a
        // continuously printing command cannot starve the input side.
        if status.is_some() || ready.intersects(PollFlags::IN | PollFlags::HUP | PollFlags::ERR) {
            for _ in 0..16 {
                match pty.read(&mut output) {
                    Ok(0) => break,
                    Ok(n) => emit(SessionEvent::Output(output[..n].to_vec()))?,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e)
                        if e.kind() == io::ErrorKind::WouldBlock || e.raw_os_error() == Some(5) =>
                    {
                        break;
                    }
                    Err(e) => return Err(e),
                }
            }
        }
        if let Some(status) = status {
            return Ok(status.signal().is_none().then(|| status.exit_code()));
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
                Ok(n) => pending.start += n,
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
                Some(SessionEvent::Authenticated) => panic!("a demo shell isn't SSH"),
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        }
        let text = String::from_utf8_lossy(&output);
        assert!(text.contains("41 117"), "{text}");
        assert!(text.contains("last-line"), "{text}");
    }

    /// Requires a disposable localhost SSH server with an isolated key and a
    /// pinned host key. Server prints MARS-OK and exits zero upon receiving exit.
    #[test]
    #[ignore = "requires an explicitly provisioned loopback fixture"]
    fn real_loopback_ssh() {
        let port = std::env::var("MARS_TEST_PORT")
            .unwrap()
            .parse::<u16>()
            .unwrap();
        let hosts = std::env::var("MARS_TEST_KNOWN_HOSTS").unwrap();
        let key = PathBuf::from(std::env::var_os("MARS_TEST_IDENTITY").unwrap());
        assert!(std::path::Path::new(&hosts).is_absolute() && key.is_absolute());
        let target = SshTarget {
            host: "127.0.0.1".into(),
            user: Some("mars".into()),
            port: Some(port),
            identity: Some(key),
        };
        let control = Arc::new(Control::create().unwrap());
        let mut cmd = ssh_command(&target, &control, true).unwrap();
        let no_mux = std::env::var("MARS_TEST_ALLOW_NO_MUX").as_deref() == Ok("1");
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
                "/dev/null",
                "-o",
                known_hosts.as_str(),
                "-o",
                "GlobalKnownHostsFile=/dev/null",
                "-o",
                "IdentityAgent=none",
                "-o",
                "IdentitiesOnly=yes",
                "-o",
                "UpdateHostKeys=no",
            ]
            .map(std::ffi::OsString::from),
        );
        let mut session = Session::spawn(cmd, Some(control), 80, 24, || {}).unwrap();
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut output = Vec::new();
        let mut sent = false;
        let mut auth = false;
        loop {
            let text = String::from_utf8_lossy(&output);
            assert!(Instant::now() < deadline, "timed out: {text}");
            if !sent && (auth || no_mux) && text.contains("MARS-OK") {
                session.resize(117, 41).unwrap();
                session.send(b"exit\r").unwrap();
                sent = true;
            }
            match session.poll() {
                Some(SessionEvent::Output(bytes)) => output.extend(bytes),
                Some(SessionEvent::Authenticated) => {
                    assert!(!auth && !no_mux);
                    auth = true;
                }
                Some(SessionEvent::Exited(code)) => {
                    assert_eq!(code, Some(0), "{text}");
                    assert!(sent);
                    assert_eq!(auth, !no_mux);
                    break;
                }
                Some(SessionEvent::Fault(e)) => panic!("{e}"),
                None => thread::sleep(Duration::from_millis(5)),
            }
        }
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
