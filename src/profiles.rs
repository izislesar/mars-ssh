//! User-saved connection metadata. Credentials remain with the system SSH client.
use serde::{Deserialize, Serialize};
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub label: String,
    pub host: String,
    pub user: Option<String>,
    pub port: Option<u16>,
    /// Path only. Never open the key while reading or writing this config.
    pub identity: Option<PathBuf>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    profiles: Vec<Profile>,
}

fn config_dir(xdg: Option<&Path>, home: Option<&Path>) -> Result<PathBuf, String> {
    let base = xdg
        .filter(|p| p.is_absolute())
        .map(Path::to_owned)
        .or_else(|| home.filter(|p| p.is_absolute()).map(|p| p.join(".config")))
        .ok_or("Set XDG_CONFIG_HOME or HOME to an absolute path.")?;
    Ok(base.join("mars-ssh"))
}

fn directory() -> Result<PathBuf, String> {
    config_dir(
        env::var_os("XDG_CONFIG_HOME").as_deref().map(Path::new),
        env::var_os("HOME").as_deref().map(Path::new),
    )
}

pub fn load() -> Result<Vec<Profile>, String> {
    read_profiles(&directory()?)
}

pub fn save(profiles: &[Profile]) -> Result<(), String> {
    write_profiles(&directory()?, profiles)
}

fn validate(profiles: &[Profile]) -> Result<(), String> {
    for profile in profiles {
        if profile.host.trim().is_empty()
            || profile.host.starts_with('-')
            || profile.host.contains(['@', '/'])
            || profile
                .user
                .as_deref()
                .is_some_and(|s| s.contains([':', '@', '/']))
            || profile.port == Some(0)
            || profile.label.chars().any(char::is_control)
            || profile.identity.as_deref().is_some_and(|p| {
                let s = p.to_string_lossy();
                s.contains("-----BEGIN ") || s.contains("://") || s.chars().any(char::is_control)
            })
        {
            return Err(
                "Invalid SSH profile. Use a host or alias, not a URL or credentials.".into(),
            );
        }
    }
    Ok(())
}

fn read_profiles(dir: &Path) -> Result<Vec<Profile>, String> {
    if dir.is_symlink() {
        return Err("The mars-ssh profile directory cannot be a symbolic link.".into());
    }
    let path = dir.join("profiles.toml");
    match path.symlink_metadata() {
        Ok(meta) if !meta.is_file() => {
            return Err("Expected profiles.toml to be a regular file.".into());
        }
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("Cannot inspect profiles.toml: {e}")),
    }
    let text = fs::read_to_string(path).map_err(|e| format!("Cannot read profiles.toml: {e}"))?;
    // TOML diagnostics can echo arbitrary input, including accidentally pasted secrets.
    let stored: Stored = toml::from_str(&text)
        .map_err(|_| "Invalid profiles.toml. Check the [[profiles]] entries and field names.")?;
    validate(&stored.profiles)?;
    Ok(stored.profiles)
}

fn write_profiles(dir: &Path, profiles: &[Profile]) -> Result<(), String> {
    validate(profiles)?;
    // A previous load error must not turn a later save into silent data loss.
    read_profiles(dir)?;
    let bytes = toml::to_string_pretty(&Stored {
        profiles: profiles.to_vec(),
    })
    .map_err(|_| "Cannot encode profiles.toml. Check the key file paths.")?;
    atomic_write(dir, bytes.as_bytes()).map_err(|e| format!("Cannot save profiles.toml: {e}"))
}

fn atomic_write(dir: &Path, data: &[u8]) -> io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let (tmp, mut file) = loop {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let tmp = dir.join(format!(".profiles.{}.{n}.tmp", std::process::id()));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)
        {
            Ok(f) => break (tmp, f),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };
    let result = file
        .write_all(data)
        .and_then(|_| file.sync_all())
        .and_then(|_| fs::rename(&tmp, dir.join("profiles.toml")));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result?;
    File::open(dir)?.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::time::{SystemTime, UNIX_EPOCH};

    struct Temp(PathBuf);

    impl Temp {
        fn new() -> Self {
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = env::temp_dir().join(format!("mars-test-{}-{stamp}", std::process::id()));
            fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn sample() -> Profile {
        Profile {
            label: "Тест".into(),
            host: "db-lab".into(),
            user: Some("deploy".into()),
            port: Some(2222),
            identity: Some("/path with spaces/id_ed25519".into()),
        }
    }

    #[test]
    fn only_absolute_xdg_paths_are_valid() {
        let home = Path::new("/home/test");
        assert_eq!(
            config_dir(Some(Path::new("/cfg")), None).unwrap(),
            Path::new("/cfg/mars-ssh")
        );
        for xdg in [None, Some(Path::new("")), Some(Path::new("tmp"))] {
            assert_eq!(
                config_dir(xdg, Some(home)).unwrap(),
                home.join(".config/mars-ssh")
            );
        }
        assert!(config_dir(None, None).is_err());
    }

    #[test]
    fn first_load_is_read_only_and_roundtrip_is_private() {
        let scratch = Temp::new();
        let dir = scratch.0.join("mars-ssh");
        assert!(read_profiles(&dir).unwrap().is_empty());
        assert!(!dir.exists());
        let profiles = [
            sample(),
            Profile {
                host: "prod".into(),
                ..Profile::default()
            },
        ];
        write_profiles(&dir, &profiles).unwrap();
        let path = dir.join("profiles.toml");
        assert_eq!(dir.metadata().unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(read_profiles(&dir).unwrap(), profiles);
        assert!(!fs::read_to_string(path).unwrap().contains("password"));
    }

    #[test]
    fn replacement_is_atomic_and_invalid_input_preserves_previous_data() {
        use std::io::Read;
        let scratch = Temp::new();
        write_profiles(&scratch.0, &[sample()]).unwrap();
        let path = scratch.0.join("profiles.toml");
        let mut old = File::open(&path).unwrap();
        let mut invalid = sample();
        invalid.host = "ssh://user:secret@server".into();
        assert!(
            !write_profiles(&scratch.0, &[invalid])
                .unwrap_err()
                .contains("secret")
        );
        assert_eq!(read_profiles(&scratch.0).unwrap(), [sample()]);
        write_profiles(&scratch.0, &[]).unwrap();
        let mut old_data = String::new();
        old.read_to_string(&mut old_data).unwrap();
        assert!(old_data.contains("db-lab"));
        assert!(read_profiles(&scratch.0).unwrap().is_empty());
        assert_eq!(fs::read_dir(&scratch.0).unwrap().count(), 1);
    }

    #[test]
    fn unknown_fields_and_malformed_text_do_not_leak_in_errors() {
        let scratch = Temp::new();
        for text in [
            "[[profiles]]\nlabel='a'\nhost='b'\npassword='secret'",
            "[[profiles]]\nhost='secret",
        ] {
            fs::write(scratch.0.join("profiles.toml"), text).unwrap();
            assert!(!read_profiles(&scratch.0).unwrap_err().contains("secret"));
            assert!(write_profiles(&scratch.0, &[sample()]).is_err());
            assert_eq!(
                fs::read_to_string(scratch.0.join("profiles.toml")).unwrap(),
                text
            );
        }
    }

    #[test]
    fn refuse_file_or_app_directory_symlinks() {
        let scratch = Temp::new();
        let file = scratch.0.join("original");
        fs::write(&file, "profiles=[]").unwrap();
        symlink(&file, scratch.0.join("profiles.toml")).unwrap();
        assert!(read_profiles(&scratch.0).is_err());
        assert!(write_profiles(&scratch.0, &[]).is_err());
        let link = scratch.0.join("app");
        symlink(&scratch.0, &link).unwrap();
        assert!(read_profiles(&link).is_err());
        assert!(write_profiles(&link, &[]).is_err());
        assert_eq!(fs::read_to_string(file).unwrap(), "profiles=[]");
    }
}
