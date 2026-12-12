//! Suggest paths only. Neither candidate private files nor their public
//! siblings are opened. OpenSSH decides if an explicitly chosen key is valid.
use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags, open, openat, statat};
use std::collections::BTreeSet;
use std::fs::File;
use std::io::Read;
use std::os::fd::OwnedFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

const DEFAULT_NAMES: &[&str] = &[
    "id_ed25519",
    "id_ed25519_sk",
    "id_rsa",
    "id_ecdsa",
    "id_ecdsa_sk",
    "id_mldsa44_ed25519",
    "id_xmss",
    "id_dsa",
];
const MAX_CONFIG: u64 = 256 * 1024;

/// Non-recursive, best effort. Missing/unreadable directories are not errors:
/// users can always choose a path manually or use Auto for ssh-agent/config.
pub fn discover() -> Vec<PathBuf> {
    std::env::var_os("HOME")
        .map(|h| discover_in(Path::new(&h)))
        .unwrap_or_default()
}

fn discover_in(home: &Path) -> Vec<PathBuf> {
    if !home.is_absolute() {
        return Vec::new();
    }
    let dir = home.join(".ssh");
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let Ok(fd) = open(&dir, flags, Mode::empty()) else {
        return Vec::new();
    };
    let Ok(entries) = Dir::read_from(&fd) else {
        return Vec::new();
    };

    // Work relative to the opened directory, never paths from the config.
    // Cap the scan and ignore links, sockets, subdirectories and special files.
    let mut files = BTreeSet::new();
    for entry in entries.take(4096).flatten() {
        let Ok(name) = entry.file_name().to_str() else {
            continue;
        };
        if name.starts_with('.') || name.chars().any(char::is_control) {
            continue;
        }
        if statat(&fd, name, AtFlags::SYMLINK_NOFOLLOW)
            .is_ok_and(|s| FileType::from_raw_mode(s.st_mode) == FileType::RegularFile)
        {
            files.insert(name.to_owned());
        }
    }
    let config = if files.contains("config") {
        read_config(&fd).unwrap_or_default()
    } else {
        String::new()
    };
    let configured: BTreeSet<_> = config
        .lines()
        .filter_map(|line| identity_name(line, &dir))
        .collect();
    files
        .iter()
        .filter(|name| {
            let name = name.as_str();
            !name.ends_with(".pub")
                && !name.ends_with('~')
                && !matches!(
                    name,
                    "config"
                        | "known_hosts"
                        | "known_hosts.old"
                        | "authorized_keys"
                        | "authorized_keys2"
                        | "environment"
                        | "rc"
                )
                && (DEFAULT_NAMES.contains(&name)
                    || files.contains(&format!("{name}.pub"))
                    || configured.contains(name))
        })
        .map(|name| dir.join(name))
        .collect()
}

fn read_config(dir: &OwnedFd) -> Option<String> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let f = File::from(openat(dir, "config", flags, Mode::empty()).ok()?);
    let meta = f.metadata().ok()?;
    if !meta.is_file() || meta.nlink() != 1 || meta.len() > MAX_CONFIG {
        return None;
    }
    let mut text = String::new();
    f.take(MAX_CONFIG + 1).read_to_string(&mut text).ok()?;
    (text.len() as u64 <= MAX_CONFIG).then_some(text)
}

// This is not a config evaluator. Collect literal single-file hints from any
// Host block, without expanding tokens, running Match exec or following Include.
fn identity_name<'a>(line: &'a str, dir: &Path) -> Option<&'a str> {
    let (key, value) = line.trim_start().split_once([' ', '\t', '='])?;
    if !key.eq_ignore_ascii_case("IdentityFile") {
        return None;
    }
    let value = value.trim_start().trim_start_matches('=').trim_start();
    let value = if let Some(quoted) = value.strip_prefix('"') {
        let (value, rest) = quoted.split_once('"')?;
        if !rest.trim().is_empty() && !rest.trim_start().starts_with('#') {
            return None;
        }
        value
    } else {
        value.split_ascii_whitespace().next()?
    };
    let name = value
        .strip_prefix("~/.ssh/")
        .or_else(|| value.strip_prefix(dir.to_str()?)?.strip_prefix('/'))?;
    if name.is_empty() || name.contains(['/', '\\', '%', '$', '*', '?']) {
        return None;
    }
    Some(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::fs::{DirBuilderExt, symlink},
        time::{SystemTime, UNIX_EPOCH},
    };

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let root =
                std::env::temp_dir().join(format!("mars-picker-{}-{nonce}", std::process::id()));
            fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
            fs::create_dir(root.join(".ssh")).unwrap();
            Self(root)
        }
        fn dir(&self) -> PathBuf {
            self.0.join(".ssh")
        }
        fn touch(&self, names: &[&str]) {
            for name in names {
                fs::File::create(self.dir().join(name)).unwrap();
            }
        }
        fn list(&self) -> Vec<PathBuf> {
            discover_in(&self.0)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn returns_sorted_distinct_local_candidates_by_metadata() {
        let f = Fixture::new();
        f.touch(&[
            "id_rsa",
            "id_rsa.pub",
            "id_ed25519",
            "dev.project",
            "dev.project.pub",
            "orphan.pub",
            "other",
        ]);
        assert_eq!(
            f.list(),
            [
                f.dir().join("dev.project"),
                f.dir().join("id_ed25519"),
                f.dir().join("id_rsa")
            ]
        );
    }

    #[test]
    fn config_is_literal_bounded_and_only_for_direct_local_children() {
        let f = Fixture::new();
        f.touch(&["work key", "prod", "team", "unlisted", "ignored"]);
        fs::write(f.dir().join("config"), format!(
            "Host *\nIdentityFile \"~/.ssh/work key\" # comment\nIdentityFile={}\nidentityfile = ~/.ssh/team\nIdentityFile ~/.ssh/team\nInclude ~/.ssh/other\nIdentityFile ~/.ssh/../.ssh/ignored\nIdentityFile none\nMatch exec true\n",
            f.dir().join("prod").display()
        )).unwrap();
        fs::write(f.dir().join("other"), "IdentityFile ~/.ssh/unlisted\n").unwrap();
        assert_eq!(
            f.list(),
            [
                f.dir().join("prod"),
                f.dir().join("team"),
                f.dir().join("work key")
            ]
        );
        fs::write(
            f.dir().join("config"),
            format!("IdentityFile ~/.ssh/unlisted\n{}", "#".repeat(300_000)),
        )
        .unwrap();
        assert!(f.list().is_empty());
    }

    #[test]
    fn never_follows_links_or_walks_directories_or_lists_config() {
        let f = Fixture::new();
        f.touch(&[
            "outside",
            "key.pub",
            "x",
            "config.pub",
            "known_hosts",
            "known_hosts.pub",
            "authorized_keys",
            "authorized_keys.pub",
            "temp\nname",
            "temp\nname.pub",
        ]);
        let d = f.dir();
        fs::create_dir(d.join("nested")).unwrap();
        fs::File::create(d.join("nested/id_ed25519")).unwrap();
        symlink(d.join("outside"), d.join("key")).unwrap();
        symlink(d.join("outside"), d.join("x.pub")).unwrap();
        fs::write(d.join("outside"), "IdentityFile ~/.ssh/x").unwrap();
        symlink(d.join("outside"), d.join("config")).unwrap();
        assert!(f.list().is_empty());
        fs::rename(&d, f.0.join("other")).unwrap();
        fs::File::create(f.0.join("other/id_ed25519")).unwrap();
        symlink(f.0.join("other"), &d).unwrap();
        assert!(f.list().is_empty());
        assert!(discover_in(Path::new("relative/home")).is_empty());
    }
}
