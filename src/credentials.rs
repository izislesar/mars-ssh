//! Password-mode credentials. The keyring is only queried after OpenSSH
//! has verified the server key and requested its normal password method.
use crate::{
    askpass::{MAX_ANSWER, Prompt, PromptKind, valid_answer},
    profiles::{AuthMethod, Profile},
};
use nix::unistd::{Uid, User};
use std::{
    io::{Read, Write},
    net::IpAddr,
    process::{Command, Stdio},
    sync::{
        Arc, OnceLock,
        mpsc::{self, Receiver, SyncSender, TryRecvError},
    },
    thread,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

type Secret = Zeroizing<String>;

fn normalize(host: &str) -> String {
    host.parse::<IpAddr>()
        .map(|ip| ip.to_string())
        .unwrap_or_else(|_| host.to_ascii_lowercase())
}

#[derive(Clone, PartialEq, Eq)]
pub struct Scope {
    id: Option<String>,
    user: String,
    host: String,
    port: u16,
}

impl Scope {
    pub fn from_profile(p: &Profile) -> Option<Self> {
        if p.auth != AuthMethod::Password {
            return None;
        }
        let user = match &p.user {
            Some(user) => user.clone(),
            // Same source as OpenSSH, not a mutable $USER environment variable.
            None => User::from_uid(Uid::current()).ok()??.name,
        };
        if user.is_empty()
            || user.starts_with('-')
            || p.host.starts_with('-')
            || user.chars().chain(p.host.chars()).any(char::is_control)
        {
            return None;
        }
        Some(Self {
            id: p.credential_id.clone(),
            user,
            host: normalize(&p.host),
            port: p.port.unwrap_or(22),
        })
    }

    pub fn is_password(&self, prompt: &Prompt) -> bool {
        // OpenSSH prefixes keyboard-interactive questions with "(user@host) ".
        // Never guess from "password" appearing somewhere in a challenge.
        prompt.kind == PromptKind::Secret
            && prompt
                .description
                .strip_suffix("'s password: ")
                .and_then(|s| s.split_once('@'))
                .is_some_and(|(user, host)| user == self.user && normalize(host) == self.host)
    }

    pub fn same_endpoint(&self, other: &Self) -> bool {
        self.user == other.user && self.host == other.host && self.port == other.port
    }
}

enum Operation {
    Read,
    Store(Secret),
    Clear,
}

const EXIT_GRACE: Duration = Duration::from_millis(650);

struct Job {
    scope: Scope,
    op: Operation,
    deadline: Instant,
    closing: Arc<OnceLock<Instant>>,
    reply: SyncSender<Secret>,
}

impl Job {
    fn expired(&self) -> bool {
        Instant::now() >= self.deadline
            || self.closing.get().is_some_and(|start| {
                matches!(self.op, Operation::Read) || start.elapsed() >= EXIT_GRACE
            })
    }
}

// Each invocation has a fixed executable and bounded IO. The only secret
// channels are stdin on store and stdout on lookup. In particular no terminal,
// shell interpolation, PATH search, stderr diagnostics or file fallback.
fn secret_tool(job: &Job) -> Option<Secret> {
    let mut command = Command::new("/usr/bin/secret-tool");
    command.env_clear();
    for key in [
        "DBUS_SESSION_BUS_ADDRESS",
        "XDG_RUNTIME_DIR",
        "HOME",
        "LANG",
        "LC_CTYPE",
    ] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    command.env("SECRET_BACKEND", "service");
    invoke(command, job)
}

fn invoke(mut command: Command, job: &Job) -> Option<Secret> {
    let scope = &job.scope;
    let id = scope.id.as_deref()?;
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    match &job.op {
        Operation::Read => {
            command.arg("lookup").stdout(Stdio::piped());
        }
        Operation::Store(secret) => {
            if secret.is_empty() || !valid_answer(secret) {
                return None;
            }
            command
                .args(["store", "--label=Mars SSH password"])
                .stdin(Stdio::piped());
        }
        Operation::Clear => {
            command.arg("clear");
        }
    }
    command.args([
        "application",
        "io.github.mars-ssh",
        "profile",
        id,
        "user",
        &scope.user,
        "host",
        &scope.host,
        "port",
        &scope.port.to_string(),
    ]);
    if job.expired() {
        return None;
    }
    let mut child = command.spawn().ok()?;
    // MAX_ANSWER fits atomically in one empty Linux pipe. Don't add a newline:
    // libsecret reads a redirected password up to EOF, including whitespace.
    if let Operation::Store(secret) = &job.op
        && !child
            .stdin
            .take()
            .is_some_and(|mut pipe| pipe.write_all(secret.as_bytes()).is_ok())
    {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    }
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) => return None,
            Ok(None) if !job.expired() => thread::sleep(Duration::from_millis(15)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let mut value = Zeroizing::new(String::with_capacity(MAX_ANSWER + 1));
    if let Some(output) = child.stdout {
        // Never block on an inherited descriptor if a bus helper survived
        // the CLI. The expected writer has already exited.
        rustix::fs::fcntl_setfl(&output, rustix::fs::OFlags::NONBLOCK).ok()?;
        output
            .take(MAX_ANSWER as u64 + 1)
            .read_to_string(&mut value)
            .ok()?;
        if value.is_empty() || !valid_answer(&value) {
            return None;
        }
    }
    Some(value)
}

const NOT_SAVED: &str = "Password not saved. Unlock your keyring or install secret-tool.";
const NOT_CLEARED: &str = "Could not remove the previous keyring item. Check Secret Service.";

/// A single FIFO makes Save followed immediately by Connect deterministic.
/// The queue deadline includes waiting for a locked desktop keyring.
pub struct Vault {
    sender: Option<SyncSender<Job>>,
    closing: Arc<OnceLock<Instant>>,
    worker: Option<thread::JoinHandle<()>>,
    writes: Vec<(Receiver<Secret>, &'static str)>,
}

impl Default for Vault {
    fn default() -> Self {
        Self::with_backend(secret_tool)
    }
}

impl Vault {
    fn with_backend(backend: impl Fn(&Job) -> Option<Secret> + Send + 'static) -> Self {
        let (sender, jobs) = mpsc::sync_channel::<Job>(8);
        let worker = thread::Builder::new()
            .name("mars-keyring".into())
            .spawn(move || {
                for job in jobs {
                    if let Some(answer) = backend(&job) {
                        let _ = job.reply.try_send(answer);
                    }
                }
            })
            .ok();
        Self {
            sender: Some(sender),
            closing: Arc::default(),
            worker,
            writes: vec![],
        }
    }

    fn queue(&self, scope: &Scope, op: Operation) -> Receiver<Secret> {
        let (reply, response) = mpsc::sync_channel(1);
        if let Some(sender) = &self.sender {
            let _ = sender.try_send(Job {
                scope: scope.clone(),
                op,
                deadline: Instant::now() + Duration::from_secs(8),
                closing: self.closing.clone(),
                reply,
            });
        }
        response
    }

    pub fn store(&mut self, scope: &Scope, value: Secret) {
        self.writes
            .push((self.queue(scope, Operation::Store(value)), NOT_SAVED));
    }

    pub fn clear(&mut self, scope: &Scope) {
        if scope.id.is_some() {
            self.writes
                .push((self.queue(scope, Operation::Clear), NOT_CLEARED));
        }
    }

    pub fn writing(&self) -> bool {
        !self.writes.is_empty()
    }

    pub fn poll_error(&mut self) -> Option<&'static str> {
        let mut warning = None;
        self.writes.retain(|(rx, message)| match rx.try_recv() {
            Ok(_) => false,
            Err(TryRecvError::Disconnected) => {
                warning.get_or_insert(*message);
                false
            }
            Err(TryRecvError::Empty) => true,
        });
        warning
    }
}

impl Drop for Vault {
    fn drop(&mut self) {
        // Let normal saves finish if the window closes immediately. Cancel
        // reads and give all outstanding writes ONE shared, short deadline;
        // never wait for the full interactive unlock timeout on shutdown.
        let now = Instant::now();
        let _ = self.closing.set(now);
        self.sender.take();
        if let Some(worker) = self.worker.take() {
            let limit = EXIT_GRACE + Duration::from_millis(100);
            while !worker.is_finished() && now.elapsed() < limit {
                thread::sleep(Duration::from_millis(5));
            }
            if worker.is_finished() {
                let _ = worker.join();
            }
        }
    }
}

/// One attempt per SSH process. This state is never serialized or formatted.
#[derive(Default)]
pub struct Login {
    pub scope: Option<Scope>,
    pending: Option<(Prompt, Receiver<Secret>)>,
    attempted: bool,
    sent_saved: bool,
    rejected: Option<Scope>,
    pub message: Option<&'static str>,
    manual: Option<Secret>,
}

impl Login {
    pub fn reset(&mut self) {
        *self = Self {
            scope: self.scope.take(),
            ..Self::default()
        };
    }

    pub fn is_password(&self, prompt: &Prompt) -> bool {
        self.scope
            .as_ref()
            .is_some_and(|scope| scope.is_password(prompt))
    }

    pub fn request(&mut self, prompt: Prompt, vault: &mut Vault) -> Option<Prompt> {
        self.message = None;
        // Preserve the primary password across a second factor, but never
        // cache the challenge response itself or a password-change answer.
        if prompt.kind != PromptKind::Secret || !prompt.description.starts_with('(') {
            self.manual = None;
        }
        if let Some(scope) = &self.scope
            && scope.is_password(&prompt)
        {
            if self.sent_saved {
                self.sent_saved = false;
                vault.clear(scope);
                self.rejected = Some(scope.clone());
                self.message = Some("Saved password rejected. Enter the correct password.");
            }
            if !self.attempted && scope.id.is_some() {
                self.attempted = true;
                self.pending = Some((prompt, vault.queue(scope, Operation::Read)));
                return None;
            }
        }
        Some(prompt)
    }

    pub fn take_rejection(&mut self) -> Option<Scope> {
        self.rejected.take()
    }

    pub fn revoke(&mut self, rejected: &Scope) {
        if let Some(scope) = &mut self.scope
            && scope == rejected
        {
            scope.id = None;
        }
    }

    pub fn poll(&mut self) -> Option<Prompt> {
        let (prompt, rx) = self.pending.take()?;
        match rx.try_recv() {
            Ok(value) if self.scope.as_ref().is_some_and(|s| s.id.is_some()) => {
                self.sent_saved = true;
                prompt.submit(value);
            }
            Err(TryRecvError::Empty) => self.pending = Some((prompt, rx)),
            Ok(_) | Err(TryRecvError::Disconnected) => {
                self.message =
                    Some("Saved password unavailable. Unlock your keyring or sign in manually.");
                return Some(prompt);
            }
        }
        None
    }

    pub fn entered(&mut self, prompt: &Prompt, value: &Secret) {
        if self.is_password(prompt) && !value.is_empty() && valid_answer(value) {
            self.manual = Some(value.clone());
        }
    }

    /// Call only upon the trusted post-authentication mux event.
    pub fn authenticated(&mut self) -> Option<(Scope, Secret)> {
        Some((self.scope.clone()?, self.manual.take()?))
    }
}

#[cfg(test)]
#[derive(Clone, Default)]
pub(crate) struct TestRing {
    items: std::sync::Arc<std::sync::Mutex<Vec<(Scope, Secret)>>>,
    pub(crate) reads: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

#[cfg(test)]
impl TestRing {
    pub(crate) fn open(&self) -> Vault {
        let ring = self.clone();
        Vault::with_backend(move |job| {
            let mut items = ring.items.lock().unwrap();
            match &job.op {
                Operation::Read => {
                    ring.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    return items
                        .iter()
                        .find(|(scope, _)| scope == &job.scope)
                        .map(|(_, v)| v.clone());
                }
                Operation::Store(value) => {
                    items.retain(|(scope, _)| scope != &job.scope);
                    items.push((job.scope.clone(), value.clone()));
                }
                Operation::Clear => items.retain(|(scope, _)| scope != &job.scope),
            }
            Some(Zeroizing::default())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profiles::Profiles;
    use std::sync::atomic::Ordering;

    fn profile() -> Profile {
        let mut p = Profile {
            host: "Lab.Example".into(),
            user: Some("Alice".into()),
            auth: AuthMethod::Password,
            alias: "A".into(),
            ..Default::default()
        };
        p.renew_credential().unwrap();
        p
    }

    fn password() -> (Prompt, Receiver<Secret>) {
        Prompt::channel(PromptKind::Secret, "Alice@lab.example's password: ".into())
    }

    fn wait(login: &mut Login, answer: &Receiver<Secret>) -> Result<Secret, Prompt> {
        let end = Instant::now() + Duration::from_secs(2);
        while Instant::now() < end {
            if let Some(prompt) = login.poll() {
                return Err(prompt);
            }
            if let Ok(value) = answer.try_recv() {
                return Ok(value);
            }
            thread::sleep(Duration::from_millis(2));
        }
        panic!("no askpass outcome");
    }

    #[test]
    fn password_scope_survives_restart_and_rename_not_endpoint_or_profile_change() {
        let mut p = profile();
        let ring = TestRing::default();
        let key = Scope::from_profile(&p).unwrap();
        let mut vault = ring.open();
        vault.store(&key, Zeroizing::new("one".into()));
        let mut other = profile();
        other.alias = "B".into();
        let key2 = Scope::from_profile(&other).unwrap();
        vault.store(&key2, Zeroizing::new("two".into()));
        drop(vault); // Closing immediately must not discard queued saves.
        let mut book = Profiles::default();
        book.upsert(None, p.clone()).unwrap();
        book.upsert(None, other).unwrap();
        p.credential_id = None;
        p.alias = "A renamed".into();
        p.host = "LAB.EXAMPLE".into();
        p.port = Some(22);
        book.upsert(Some("A"), p.clone()).unwrap();
        let encoded = toml::to_string(&book).unwrap();
        let reloaded: Profiles = toml::from_str(&encoded).unwrap();
        let mut vault = ring.open();
        let mut panes = Vec::new();
        for p in &reloaded.profiles {
            let mut login = Login {
                scope: Scope::from_profile(p),
                ..Default::default()
            };
            let (prompt, rx) = password();
            assert!(login.request(prompt, &mut vault).is_none());
            panes.push((login, rx));
        }
        for ((login, rx), expected) in panes.iter_mut().zip(["one", "two"]) {
            assert!(wait(login, rx).is_ok_and(|s| *s == expected));
        }
        assert_eq!(ring.reads.load(Ordering::SeqCst), 2);
        for edited in [
            Profile {
                host: "other.example".into(),
                ..p.clone()
            },
            Profile {
                user: Some("alice".into()),
                ..p.clone()
            },
            Profile {
                port: Some(2222),
                ..p.clone()
            },
            Profile {
                auth: AuthMethod::Auto,
                ..p.clone()
            },
        ] {
            let mut next = reloaded.clone();
            next.upsert(Some("A renamed"), edited).unwrap();
            assert!(next.get("A renamed").unwrap().credential_id.is_none());
        }
        assert_eq!(normalize("2001:0DB8:0::1"), "2001:db8::1");
        vault.clear(&key);
        drop(vault);
        let items = ring.items.lock().unwrap();
        assert_eq!(items.len(), 1);
        assert!(items[0].0 == key2);
    }

    #[test]
    fn password_prompt_only_never_mfa_fingerprints_or_remote_challenges() {
        let ring = TestRing::default();
        let mut vault = ring.open();
        let mut login = Login {
            scope: Scope::from_profile(&profile()),
            ..Default::default()
        };
        for (kind, label) in [
            (PromptKind::HostKey, "Alice@lab.example's password: "),
            (PromptKind::Confirm, "Alice@lab.example's password: "),
            (PromptKind::Secret, "OTP: "),
            (
                PromptKind::Secret,
                "(Alice@lab.example) Alice@lab.example's password: ",
            ),
            (PromptKind::Secret, "alice@lab.example's password: "),
            (PromptKind::Secret, "Alice@other.example's password: "),
            (
                PromptKind::Secret,
                "Enter Alice@lab.example's new password: ",
            ),
            (PromptKind::Secret, "Alice@lab.example's password: \n"),
        ] {
            let (prompt, rx) = Prompt::channel(kind, label.into());
            let prompt = login.request(prompt, &mut vault).unwrap();
            assert!(rx.try_recv().is_err());
            login.entered(&prompt, &Zeroizing::new("code".into()));
            assert!(login.authenticated().is_none());
        }
        assert_eq!(ring.reads.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn password_manual_login_with_a_second_factor_preserves_only_the_primary_password() {
        let ring = TestRing::default();
        let mut vault = ring.open();
        let mut legacy = profile();
        legacy.credential_id = None;
        let mut login = Login {
            scope: Scope::from_profile(&legacy),
            ..Default::default()
        };
        let (prompt, _) = password();
        let first = login.request(prompt, &mut vault).unwrap();
        login.entered(&first, &Zeroizing::new("primary".into()));
        let (second, rx) = Prompt::channel(PromptKind::Secret, "(Alice@lab.example) OTP: ".into());
        let second = login.request(second, &mut vault).unwrap();
        assert!(rx.try_recv().is_err());
        login.entered(&second, &Zeroizing::new("second factor".into()));
        let (_, candidate) = login.authenticated().unwrap();
        assert!(*candidate == "primary");
        assert_eq!(ring.reads.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn password_rejection_requires_manual_input_without_replaying() {
        let ring = TestRing::default();
        let mut vault = ring.open();
        let key = Scope::from_profile(&profile()).unwrap();
        vault.store(&key, Zeroizing::new("old".into()));
        let mut login = Login {
            scope: Some(key),
            ..Default::default()
        };
        let (prompt, rx) = password();
        assert!(login.request(prompt, &mut vault).is_none());
        assert!(wait(&mut login, &rx).is_ok_and(|s| *s == "old"));
        let (prompt, rx) = password();
        let prompt = login.request(prompt, &mut vault).unwrap();
        assert!(login.message.unwrap().contains("rejected"));
        assert!(login.take_rejection().is_some());
        assert!(rx.try_recv().is_err());
        login.entered(&prompt, &Zeroizing::new("retry".into()));
        let (next, _) = password();
        let next = login.request(next, &mut vault).unwrap();
        assert!(login.authenticated().is_none());
        login.entered(&next, &Zeroizing::new("replacement".into()));
        let (scope, value) = login.authenticated().unwrap();
        assert!(*value == "replacement");
        assert!(login.authenticated().is_none());
        vault.store(&scope, value);
        login.reset();
        let (prompt, rx) = password();
        assert!(login.request(prompt, &mut vault).is_none());
        assert!(wait(&mut login, &rx).is_ok_and(|s| *s == "replacement"));
        assert_eq!(ring.reads.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn password_locked_or_unavailable_keyring_falls_back_without_replay() {
        let mut vault = Vault::with_backend(|_| None);
        let scope = Scope::from_profile(&profile()).unwrap();
        vault.store(&scope, Zeroizing::new("not stored".into()));
        let mut login = Login {
            scope: Some(scope),
            ..Default::default()
        };
        let (prompt, rx) = password();
        assert!(login.request(prompt, &mut vault).is_none());
        let manual = wait(&mut login, &rx).err().unwrap();
        assert!(login.message.unwrap().contains("unavailable"));
        assert_eq!(vault.poll_error(), Some(NOT_SAVED));
        login.entered(&manual, &Zeroizing::new("temporary".into()));
        login.reset();
        assert!(login.authenticated().is_none());
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn password_tool_only_uses_pipes_and_rejects_malformed_results_or_hangs() {
        let scope = Scope::from_profile(&profile()).unwrap();
        let run = |op, script: &str, ms| {
            let mut command = Command::new("/bin/sh");
            command.env_clear().args(["-c", script, "fake-tool"]);
            invoke(
                command,
                &Job {
                    scope: scope.clone(),
                    op,
                    deadline: Instant::now() + Duration::from_millis(ms),
                    closing: Arc::default(),
                    reply: mpsc::sync_channel(1).0,
                },
            )
        };
        let value: Secret = Zeroizing::new("  ⛵ spaces  ".into());
        let script = r#"
          test "$1" = store && test "$2" = "--label=Mars SSH password" || exit 1
          shift 2
          test "$#" -eq 10 && test "$1 $2 $3" = "application io.github.mars-ssh profile" &&
          test "$5 $6 $7 $8 $9 ${10}" = "user Alice host lab.example port 22" || exit 1
          IFS= read -r value && exit 1
          test "$value" = "  ⛵ spaces  "
        "#;
        assert!(run(Operation::Store(value.clone()), script, 2000).is_some());
        assert!(run(Operation::Read, "printf '  ⛵ spaces  '", 2000).is_some_and(|s| *s == *value));
        for script in [
            "exit 1",
            "printf 'a\\nb'",
            "printf '\\000'",
            "printf '%01000d' 1",
            "printf '\\377'",
        ] {
            assert!(run(Operation::Read, script, 2000).is_none());
        }
        let start = Instant::now();
        assert!(run(Operation::Read, "exec /bin/sleep 5", 30).is_none());
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn password_shutdown_cancels_locked_read_and_limits_total_write_grace() {
        let scope = Scope::from_profile(&profile()).unwrap();
        for reading in [true, false] {
            let (entered, ready) = mpsc::sync_channel(1);
            let mut vault = Vault::with_backend(move |job| {
                let _ = entered.try_send(());
                while !job.expired() {
                    thread::sleep(Duration::from_millis(5));
                }
                None
            });
            if reading {
                let _result = vault.queue(&scope, Operation::Read);
            } else {
                for _ in 0..3 {
                    vault.store(&scope, Zeroizing::new("temporary".into()));
                }
            }
            ready.recv_timeout(Duration::from_secs(2)).unwrap();
            let start = Instant::now();
            drop(vault);
            let limit = if reading { 400 } else { 1100 };
            assert!(start.elapsed() < Duration::from_millis(limit));
        }
    }

    #[test]
    fn password_close_or_revoke_during_lookup_cannot_send_a_late_answer() {
        let key = Scope::from_profile(&profile()).unwrap();
        let ring = TestRing::default();
        let mut vault = ring.open();
        vault.store(&key, Zeroizing::new("temporary".into()));
        let mut login = Login {
            scope: Some(key.clone()),
            ..Default::default()
        };
        let (prompt, rx) = password();
        assert!(login.request(prompt, &mut vault).is_none());
        login.reset();
        assert!(matches!(rx.try_recv(), Err(TryRecvError::Disconnected)));
        let (prompt, rx) = password();
        assert!(login.request(prompt, &mut vault).is_none());
        login.revoke(&key);
        let manual = wait(&mut login, &rx).err().unwrap();
        assert!(rx.try_recv().is_err());
        assert!(login.is_password(&manual));
    }
}
