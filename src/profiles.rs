//! User-saved connection metadata. Credentials remain with the system SSH client.
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AuthMethod {
    /// Let OpenSSH choose, including existing aliases and agent configuration.
    #[default]
    Auto,
    Key,
    Password,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub alias: String,
    pub host: String,
    pub user: Option<String>,
    pub port: Option<u16>,
    /// Path only. Never open the key while reading or writing this config.
    pub identity: Option<PathBuf>,
    #[serde(default)]
    pub auth: AuthMethod,
    pub group: Option<String>,
    #[serde(default)]
    pub starred: bool,
    /// Unix seconds at successful SSH authentication, not at launch.
    pub last_connected: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Profiles {
    /// Independent of membership: an empty group survives restarts.
    #[serde(default)]
    pub groups: Vec<String>,
    pub profiles: Vec<Profile>,
}

impl Profile {
    fn validate(&self, groups: &[String]) -> Result<(), String> {
        if self.alias.trim().is_empty()
            || self.alias != self.alias.trim()
            || self.alias.chars().any(char::is_control)
        {
            return Err("Enter a host alias.".into());
        }
        if self
            .group
            .as_ref()
            .is_some_and(|group| !groups.contains(group))
        {
            return Err("Select an existing group.".into());
        }
        if self.host.trim().is_empty()
            || self.host.starts_with('-')
            || self.host.contains(['@', '/'])
            || self
                .user
                .as_deref()
                .is_some_and(|s| s.contains([':', '@', '/']))
            || self.port == Some(0)
            || self.identity.as_deref().is_some_and(|p| {
                let s = p.to_string_lossy();
                s.trim().is_empty()
                    || s.contains("-----BEGIN ")
                    || s.contains("://")
                    || s.chars().any(char::is_control)
            })
        {
            return Err(
                "Invalid SSH profile. Use a host or alias, not a URL or credentials.".into(),
            );
        }
        match self.auth {
            AuthMethod::Key if self.identity.is_none() => Err("Choose a private key file.".into()),
            AuthMethod::Password if self.identity.is_some() => {
                Err("Password sign-in cannot specify a key file.".into())
            }
            _ => Ok(()),
        }
    }
}

fn validate_group(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name.trim() != name
        || name.contains(['/', '\\'])
        || name.chars().any(char::is_control)
    {
        return Err("Enter a group name without path separators.".into());
    }
    Ok(())
}

impl Profiles {
    pub fn get(&self, alias: &str) -> Option<&Profile> {
        self.profiles.iter().find(|p| p.alias == alias)
    }

    fn get_mut(&mut self, alias: &str) -> Option<&mut Profile> {
        self.profiles.iter_mut().find(|p| p.alias == alias)
    }

    /// None means insert only. An edit never overwrites a different host.
    pub fn upsert(
        &mut self,
        original_alias: Option<&str>,
        mut profile: Profile,
    ) -> Result<(), String> {
        profile.alias = profile.alias.trim().to_owned();
        profile.validate(&self.groups)?;
        if original_alias != Some(profile.alias.as_str()) && self.get(&profile.alias).is_some() {
            return Err("This alias is already in use.".into());
        }
        if let Some(old_alias) = original_alias {
            let old = self.get_mut(old_alias).ok_or("Host no longer exists.")?;
            // Edits can race star/authentication events while a form is open.
            profile.starred = old.starred;
            profile.last_connected = old.last_connected;
            *old = profile;
        } else {
            self.profiles.push(profile);
        }
        Ok(())
    }

    pub fn remove(&mut self, alias: &str) -> bool {
        let Some(index) = self.profiles.iter().position(|p| p.alias == alias) else {
            return false;
        };
        self.profiles.remove(index);
        true
    }

    pub fn toggle_star(&mut self, alias: &str) -> bool {
        let Some(profile) = self.get_mut(alias) else {
            return false;
        };
        profile.starred = !profile.starred;
        true
    }

    pub fn mark_connected(&mut self, alias: &str) -> bool {
        let Some(profile) = self.get_mut(alias) else {
            return false;
        };
        let Ok(now) = SystemTime::now().duration_since(UNIX_EPOCH) else {
            return false;
        };
        profile.last_connected = Some(now.as_secs());
        true
    }

    pub fn add_group(&mut self, name: &str) -> Result<(), String> {
        let name = name.trim();
        validate_group(name)?;
        if self.groups.iter().any(|g| g == name) {
            return Err("This group already exists.".into());
        }
        self.groups.push(name.into());
        Ok(())
    }

    fn group_index(&self, name: &str) -> Result<usize, String> {
        self.groups
            .iter()
            .position(|g| g == name)
            .ok_or_else(|| "Group no longer exists.".into())
    }

    pub fn rename_group(&mut self, old: &str, new: &str) -> Result<(), String> {
        let index = self.group_index(old)?;
        let new = new.trim();
        validate_group(new)?;
        if old != new && self.groups.iter().any(|g| g == new) {
            return Err("This group already exists.".into());
        }
        self.groups[index] = new.into();
        self.reassign(old, Some(new));
        Ok(())
    }

    pub fn remove_group(&mut self, name: &str) -> Result<(), String> {
        let index = self.group_index(name)?;
        self.groups.remove(index);
        self.reassign(name, None);
        Ok(())
    }

    fn reassign(&mut self, old: &str, new: Option<&str>) {
        for p in &mut self.profiles {
            if p.group.as_deref() == Some(old) {
                p.group = new.map(str::to_owned);
            }
        }
    }

    fn validate(&self) -> Result<(), String> {
        let mut names = HashSet::new();
        for group in &self.groups {
            validate_group(group)?;
            if !names.insert(group) {
                return Err("Duplicate group names in profiles.toml.".into());
            }
        }
        names.clear();
        for profile in &self.profiles {
            profile.validate(&self.groups)?;
            if !names.insert(&profile.alias) {
                return Err("Duplicate host aliases in profiles.toml.".into());
            }
        }
        Ok(())
    }
}

// Decode 0.1 independently: an empty or repeated legacy label is recoverable,
// but accepting the same in a new file would make edits ambiguous.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyFile {
    profiles: Vec<LegacyProfile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyProfile {
    label: String,
    host: String,
    user: Option<String>,
    port: Option<u16>,
    identity: Option<PathBuf>,
}

impl LegacyFile {
    fn migrate(self) -> Profiles {
        let mut aliases = HashSet::new();
        let mut book = Profiles::default();
        for old in self.profiles {
            let mut base = old.label.trim();
            if base.is_empty() {
                base = old.host.trim();
            }
            let mut alias = base.to_owned();
            let mut n = 2;
            while !aliases.insert(alias.clone()) {
                alias = format!("{base} ({n})");
                n += 1;
            }
            book.profiles.push(Profile {
                alias,
                host: old.host,
                user: old.user,
                port: old.port,
                identity: old
                    .identity
                    .filter(|key| !key.to_string_lossy().trim().is_empty()),
                ..Profile::default()
            });
        }
        book
    }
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

pub fn load() -> Result<Profiles, String> {
    read_profiles(&directory()?)
}

pub fn save(profiles: &Profiles) -> Result<(), String> {
    write_profiles(&directory()?, profiles)
}

fn read_profiles(dir: &Path) -> Result<Profiles, String> {
    if dir.is_symlink() {
        return Err("The mars-ssh profile directory cannot be a symbolic link.".into());
    }
    let path = dir.join("profiles.toml");
    match path.symlink_metadata() {
        Ok(meta) if !meta.is_file() => {
            return Err("Expected profiles.toml to be a regular file.".into());
        }
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Profiles::default()),
        Err(e) => return Err(format!("Cannot inspect profiles.toml: {e}")),
    }
    let text = fs::read_to_string(path).map_err(|e| format!("Cannot read profiles.toml: {e}"))?;
    // TOML diagnostics can echo arbitrary input, including accidentally pasted secrets.
    let book: Profiles = toml::from_str(&text)
        .or_else(|_| toml::from_str::<LegacyFile>(&text).map(LegacyFile::migrate))
        .map_err(|_| "Invalid profiles.toml. Check the [[profiles]] entries and field names.")?;
    book.validate()?;
    Ok(book)
}

fn write_profiles(dir: &Path, profiles: &Profiles) -> Result<(), String> {
    profiles.validate()?;
    // A previous load error must not turn a later save into silent data loss.
    read_profiles(dir)?;
    let bytes = toml::to_string_pretty(profiles)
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
            alias: "Тест".into(),
            host: "db-lab".into(),
            user: Some("deploy".into()),
            port: Some(2222),
            identity: Some("/path with spaces/id_ed25519".into()),
            ..Profile::default()
        }
    }

    fn book() -> Profiles {
        Profiles {
            profiles: vec![sample()],
            ..Profiles::default()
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
        assert_eq!(read_profiles(&dir).unwrap(), Profiles::default());
        assert!(!dir.exists());
        let mut profiles = book();
        profiles
            .upsert(
                None,
                Profile {
                    alias: "prod".into(),
                    host: "prod".into(),
                    ..Profile::default()
                },
            )
            .unwrap();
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
        write_profiles(&scratch.0, &book()).unwrap();
        let path = scratch.0.join("profiles.toml");
        let mut old = File::open(&path).unwrap();
        let mut invalid = book();
        invalid.profiles[0].host = "ssh://user:secret@server".into();
        assert!(
            !write_profiles(&scratch.0, &invalid)
                .unwrap_err()
                .contains("secret")
        );
        assert_eq!(read_profiles(&scratch.0).unwrap(), book());
        write_profiles(&scratch.0, &Profiles::default()).unwrap();
        let mut old_data = String::new();
        old.read_to_string(&mut old_data).unwrap();
        assert!(old_data.contains("db-lab"));
        assert!(read_profiles(&scratch.0).unwrap().profiles.is_empty());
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
            assert!(write_profiles(&scratch.0, &book()).is_err());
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
        assert!(write_profiles(&scratch.0, &Profiles::default()).is_err());
        let link = scratch.0.join("app");
        symlink(&scratch.0, &link).unwrap();
        assert!(read_profiles(&link).is_err());
        assert!(write_profiles(&link, &Profiles::default()).is_err());
        assert_eq!(fs::read_to_string(file).unwrap(), "profiles=[]");
    }

    #[test]
    fn legacy_migration_is_read_only_until_saved_and_never_drops_entries() {
        let scratch = Temp::new();
        let file = scratch.0.join("profiles.toml");
        let text = r#"
[[profiles]]
label = "db"
host = "db-dev"
user = "admin"
port = 2223
identity = "/fake/opaque path"

[[profiles]]
label = "db"
host = "db-prod"

[[profiles]]
label = ""
host = "db"
identity = ""
"#;
        fs::write(&file, text).unwrap();
        let loaded = read_profiles(&scratch.0).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), text);
        assert!(loaded.groups.is_empty());
        assert_eq!(loaded.profiles.len(), 3);
        let db = loaded.get("db").unwrap();
        assert_eq!(db.host, "db-dev");
        assert_eq!(db.user.as_deref(), Some("admin"));
        assert_eq!(db.port, Some(2223));
        assert_eq!(db.identity.as_deref(), Some(Path::new("/fake/opaque path")));
        assert_eq!(db.auth, AuthMethod::Auto);
        assert!(!db.starred);
        assert_eq!(db.last_connected, None);
        assert_eq!(loaded.get("db (2)").unwrap().host, "db-prod");
        assert_eq!(loaded.get("db (3)").unwrap().host, "db");
        assert_eq!(loaded.get("db (3)").unwrap().identity, None);
        write_profiles(&scratch.0, &loaded).unwrap();
        assert!(!fs::read_to_string(file).unwrap().contains("label ="));
        assert_eq!(read_profiles(&scratch.0).unwrap(), loaded);
    }

    #[test]
    fn empty_groups_roundtrip_and_group_removal_keeps_its_hosts() {
        let scratch = Temp::new();
        let mut hosts = Profiles::default();
        hosts.add_group("Lab").unwrap();
        hosts.add_group(" Empty ").unwrap();
        for bad in ["Lab", "", "Lab/node", "Lab\\node"] {
            assert!(hosts.add_group(bad).is_err());
        }
        write_profiles(&scratch.0, &hosts).unwrap();
        let mut hosts = read_profiles(&scratch.0).unwrap();
        assert_eq!(hosts.groups, ["Lab", "Empty"]);
        let profile = Profile {
            group: Some("Lab".into()),
            ..sample()
        };
        hosts.upsert(None, profile).unwrap();
        let before = hosts.clone();
        assert!(hosts.rename_group("Lab", "Empty").is_err());
        assert_eq!(before, hosts);
        hosts.rename_group("Lab", "Servers").unwrap();
        assert_eq!(hosts.get("Тест").unwrap().group.as_deref(), Some("Servers"));
        hosts.remove_group("Servers").unwrap();
        assert_eq!(hosts.get("Тест").unwrap().group, None);
        assert_eq!(hosts.groups, ["Empty"]);
        write_profiles(&scratch.0, &hosts).unwrap();
        assert_eq!(read_profiles(&scratch.0).unwrap(), hosts);
    }

    #[test]
    fn edit_keeps_history_and_star_but_never_overwrites_another_host() {
        let mut hosts = book();
        assert!(!hosts.mark_connected("absent"));
        assert!(!hosts.toggle_star("absent"));
        assert!(hosts.toggle_star("Тест"));
        assert!(hosts.mark_connected("Тест"));
        let timestamp = hosts.get("Тест").unwrap().last_connected.unwrap();
        assert!(timestamp > 0);
        let update = Profile {
            alias: "Renamed".into(),
            ..sample()
        };
        hosts.upsert(Some("Тест"), update.clone()).unwrap();
        assert!(hosts.get("Тест").is_none());
        let saved = hosts.get("Renamed").unwrap();
        assert_eq!(saved.last_connected, Some(timestamp));
        assert!(saved.starred);
        hosts.upsert(None, sample()).unwrap();
        let before = hosts.clone();
        assert!(hosts.upsert(Some("Тест"), update.clone()).is_err());
        assert!(hosts.upsert(None, update).is_err());
        assert!(hosts.upsert(Some("absent"), sample()).is_err());
        assert_eq!(hosts, before);
        assert!(hosts.remove("Renamed"));
        assert!(!hosts.remove("Renamed"));
        assert_eq!(hosts, book());
    }

    #[test]
    fn aliases_auth_and_membership_are_validated_without_storing_credentials() {
        let scratch = Temp::new();
        let mut hosts = Profiles::default();
        for p in [
            Profile {
                alias: " ".into(),
                ..sample()
            },
            Profile {
                group: Some("missing".into()),
                ..sample()
            },
            Profile {
                auth: AuthMethod::Key,
                identity: None,
                ..sample()
            },
            Profile {
                auth: AuthMethod::Password,
                ..sample()
            },
        ] {
            assert!(hosts.upsert(None, p).is_err());
        }
        assert!(hosts.profiles.is_empty());
        hosts
            .upsert(
                None,
                Profile {
                    auth: AuthMethod::Key,
                    ..sample()
                },
            )
            .unwrap();
        hosts
            .upsert(
                None,
                Profile {
                    alias: "pwd".into(),
                    auth: AuthMethod::Password,
                    identity: None,
                    ..sample()
                },
            )
            .unwrap();
        assert!(hosts.toggle_star("pwd"));
        assert!(hosts.mark_connected("pwd"));
        write_profiles(&scratch.0, &hosts).unwrap();
        let text = fs::read_to_string(scratch.0.join("profiles.toml")).unwrap();
        assert!(text.contains("auth = \"password\""));
        assert!(!text.contains("password ="));
        assert_eq!(read_profiles(&scratch.0).unwrap(), hosts);
    }
}
