//! OpenSSH askpass prompts reach the owning pane without using the terminal.
//! Only a random IPC ticket is written, in the existing private 0700 SSH
//! directory. The credential itself stays in process memory or IPC buffers.
use portable_pty::CommandBuilder;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use std::{
    env, fs,
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener, TcpStream},
    os::unix::{ffi::OsStrExt, fs::OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError},
    },
    thread,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

const TICKET_VAR: &str = "MARS_SSH_ASKPASS_TICKET";
const COOKIE_SIZE: usize = 32;
const MAX_PROMPT: usize = 4096;
// OpenSSH's askpass output buffer is 1024 bytes including a terminator.
pub const MAX_ANSWER: usize = 900;
const WAIT: Duration = Duration::from_secs(120);
const CHECK: Duration = Duration::from_millis(40);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptKind {
    Secret,
    HostKey,
    Confirm,
}

fn classify(hint: &str, description: &str) -> PromptKind {
    if hint == "confirm" {
        PromptKind::Confirm
    } else if description.contains("Are you sure you want to continue connecting (yes/no/")
        || description.contains("Are you sure you want to continue connecting (yes/no)?")
        || description.contains("Are you sure you want\nto continue connecting (yes/no)?")
    {
        PromptKind::HostKey
    } else {
        PromptKind::Secret
    }
}

pub fn valid_answer(value: &str) -> bool {
    value.len() <= MAX_ANSWER
        && !value
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
}

pub struct Prompt {
    pub kind: PromptKind,
    pub description: String,
    answer: mpsc::SyncSender<Zeroizing<String>>,
}

impl std::fmt::Debug for Prompt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenSshPrompt")
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

impl Prompt {
    /// Build a single-answer prompt for the session UI.
    pub fn channel(
        kind: PromptKind,
        description: String,
    ) -> (Self, mpsc::Receiver<Zeroizing<String>>) {
        let (answer, response) = mpsc::sync_channel(1);
        (
            Self {
                kind,
                description,
                answer,
            },
            response,
        )
    }

    /// Each request has exactly one answer; closing a request without answering
    /// rejects it. A negative decision is never represented by an empty reply.
    pub fn submit(self, value: Zeroizing<String>) {
        if valid_answer(&value) {
            let _ = self.answer.try_send(value);
        }
    }
}

pub struct Broker {
    ticket: PathBuf,
    running: Arc<AtomicBool>,
    requests: mpsc::Receiver<Prompt>,
}

impl Broker {
    pub fn configure(command: &mut CommandBuilder, private_dir: &Path) -> io::Result<Self> {
        Self::configure_with_helper(command, private_dir, &env::current_exe()?)
    }

    pub(crate) fn configure_with_helper(
        command: &mut CommandBuilder,
        private_dir: &Path,
        helper: &Path,
    ) -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let mut cookie = Zeroizing::new([0u8; COOKIE_SIZE]);
        File::open("/dev/urandom")?.read_exact(&mut *cookie)?;
        let ticket = private_dir.join("askpass");
        let (sender, requests) = mpsc::sync_channel(1);
        let running = Arc::new(AtomicBool::new(true));
        let result = Self {
            ticket,
            running,
            requests,
        };
        // This is a local IPC credential, NOT the SSH password. It never
        // appears in argv/env, which avoids leaking it via SSH SendEnv rules.
        {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&result.ticket)?;
            file.write_all(&port.to_be_bytes())?;
            file.write_all(cookie.as_slice())?;
        }
        let active = result.running.clone();
        thread::Builder::new()
            .name("mars-askpass".into())
            .spawn(move || {
                let wait = Timespec {
                    tv_sec: 0,
                    tv_nsec: 400_000_000,
                };
                let mut fd = [PollFd::new(&listener, PollFlags::IN)];
                while active.load(Ordering::Acquire) {
                    match poll(&mut fd, Some(&wait)) {
                        Ok(0) | Err(rustix::io::Errno::INTR) => continue,
                        Ok(_) => {}
                        Err(_) => break,
                    }
                    if !active.load(Ordering::Acquire) {
                        break;
                    }
                    match listener.accept() {
                        Ok((socket, _)) => {
                            let _ = serve_one(socket, &cookie, &sender, &active);
                        }
                        Err(e)
                            if matches!(
                                e.kind(),
                                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                            ) =>
                        {
                            continue;
                        }
                        Err(_) => break,
                    }
                }
            })?;
        command.env("SSH_ASKPASS", helper);
        command.env("SSH_ASKPASS_REQUIRE", "force");
        command.env_remove("SSH_ASKPASS_PROMPT");
        command.env(TICKET_VAR, &result.ticket);
        Ok(result)
    }

    pub fn poll(&self) -> Option<Prompt> {
        self.requests.try_recv().ok()
    }
}

impl Drop for Broker {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Release);
        let _ = fs::remove_file(&self.ticket);
    }
}

fn rejected() -> io::Error {
    io::Error::other("SSH authentication request ended")
}

fn length(socket: &mut TcpStream, max: usize) -> io::Result<usize> {
    let mut size = [0u8; 2];
    socket.read_exact(&mut size)?;
    let size = usize::from(u16::from_be_bytes(size));
    if size > max {
        return Err(rejected());
    }
    Ok(size)
}

fn send(socket: &mut TcpStream, data: &[u8]) -> io::Result<()> {
    socket.write_all(&(data.len() as u16).to_be_bytes())?;
    socket.write_all(data)
}

fn serve_one(
    mut socket: TcpStream,
    cookie: &[u8; COOKIE_SIZE],
    requests: &mpsc::SyncSender<Prompt>,
    active: &AtomicBool,
) -> io::Result<()> {
    socket.set_read_timeout(Some(Duration::from_secs(1)))?;
    socket.set_write_timeout(Some(Duration::from_secs(1)))?;
    let mut offered = Zeroizing::new([0u8; COOKIE_SIZE]);
    socket.read_exact(&mut *offered)?;
    let mismatch = offered
        .iter()
        .zip(cookie)
        .fold(0, |diff, (a, b)| diff | (a ^ b));
    if mismatch != 0 {
        return Err(rejected());
    }
    let mut kind = [0u8; 1];
    socket.read_exact(&mut kind)?;
    let mut bytes = vec![0; length(&mut socket, MAX_PROMPT)?];
    socket.read_exact(&mut bytes)?;
    let description: String = String::from_utf8_lossy(&bytes)
        .chars()
        .filter(|&c| !c.is_control() || c == '\n')
        .collect();
    let kind = match kind[0] {
        0 => PromptKind::Secret,
        1 => PromptKind::HostKey,
        2 => PromptKind::Confirm,
        _ => return Err(rejected()),
    };
    let (prompt, response) = Prompt::channel(kind, description);
    requests.try_send(prompt).map_err(|_| rejected())?;
    let deadline = Instant::now() + WAIT;
    while active.load(Ordering::Acquire) && Instant::now() < deadline {
        match response.recv_timeout(CHECK) {
            Ok(answer) if active.load(Ordering::Acquire) => {
                return send(&mut socket, answer.as_bytes());
            }
            Err(RecvTimeoutError::Timeout) => continue,
            _ => break,
        }
    }
    Err(rejected())
}

/// The app itself doubles as the OpenSSH helper. No shell is run and no
/// credential is ever written to terminal stdout: OpenSSH pipes helper stdout.
pub fn run_if_requested() -> Option<bool> {
    let ticket = env::var_os(TICKET_VAR)?;
    Some(reply_to_openssh(Path::new(&ticket)).is_ok())
}

fn reply_to_openssh(ticket: &Path) -> io::Result<()> {
    let prompt = env::args_os().nth(1).ok_or_else(rejected)?;
    let hint = env::var("SSH_ASKPASS_PROMPT").unwrap_or_default();
    if hint == "none" {
        return Ok(());
    }
    let kind = match classify(&hint, &prompt.to_string_lossy()) {
        PromptKind::Secret => 0,
        PromptKind::HostKey => 1,
        PromptKind::Confirm => 2,
    };
    let mut metadata = Zeroizing::new([0u8; COOKIE_SIZE + 2]);
    File::open(ticket)?.read_exact(&mut *metadata)?;
    let port = u16::from_be_bytes([metadata[0], metadata[1]]);
    let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port));
    let mut socket = TcpStream::connect_timeout(&addr, Duration::from_secs(1))?;
    socket.set_read_timeout(Some(WAIT + Duration::from_secs(3)))?;
    socket.set_write_timeout(Some(Duration::from_secs(1)))?;
    socket.write_all(&metadata[2..])?;
    socket.write_all(&[kind])?;
    let bytes = prompt.as_os_str().as_bytes();
    send(&mut socket, &bytes[..bytes.len().min(MAX_PROMPT)])?;
    let mut answer = Zeroizing::new(vec![0u8; length(&mut socket, MAX_ANSWER)?]);
    socket.read_exact(&mut answer)?;
    let stdout = io::stdout();
    let mut output = stdout.lock();
    output.write_all(&answer)?;
    output.write_all(b"\n")?;
    output.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_single_bounded_line_can_be_sent_to_openssh() {
        assert!(valid_answer("пароль with spaces"));
        assert!(valid_answer(""));
        for invalid in ["a\nb", "a\rb", "a\0b", "a\t", "a\u{2028}b"] {
            assert!(!valid_answer(invalid));
        }
        assert!(!valid_answer(&"p".repeat(MAX_ANSWER + 1)));
    }

    #[test]
    fn openssh_host_trust_and_password_get_distinct_prompts() {
        assert_eq!(
            classify(
                "",
                "Are you sure you want to continue connecting (yes/no/[fingerprint])? "
            ),
            PromptKind::HostKey,
        );
        assert_eq!(classify("confirm", "Share a key?"), PromptKind::Confirm);
        assert_eq!(classify("", "user@host's password: "), PromptKind::Secret);
    }
}
