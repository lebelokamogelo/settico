//! Folders and files, for choosing one of them.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::{Error, Result, config_dir, home, op};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub folder: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
}

impl Entry {
    pub fn hidden(&self) -> bool {
        self.name.starts_with('.')
    }
}

/// A folder worth a shortcut.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub label: String,
    pub path: PathBuf,
}

/// Turns what a user types into a path. `~` stands for the home folder.
pub fn expand(text: &str) -> PathBuf {
    let text = text.trim();
    match text.strip_prefix('~') {
        Some("") => home(),
        Some(rest) if rest.starts_with('/') => home().join(rest.trim_start_matches('/')),
        _ => PathBuf::from(text),
    }
}

/// Finds a folder such as `DOWNLOAD` in `user-dirs.dirs`. A folder that is
/// switched off points at the home folder, and is left out.
fn user_dir(text: &str, key: &str, home: &Path) -> Option<PathBuf> {
    let value = super::lookup(text, &format!("XDG_{key}_DIR"))?;
    let path = match value.strip_prefix("$HOME") {
        Some(rest) => home.join(rest.trim_start_matches('/')),
        None => PathBuf::from(value),
    };
    (path != home && path.is_absolute()).then_some(path)
}

fn known(key: &str, fallback: &str) -> Option<PathBuf> {
    let text = std::fs::read_to_string(config_dir().join("user-dirs.dirs")).unwrap_or_default();
    user_dir(&text, key, &home())
        .or_else(|| Some(home().join(fallback)))
        .filter(|path| path.is_dir())
}

/// Where downloads end up, or the home folder.
pub fn downloads() -> PathBuf {
    known("DOWNLOAD", "Downloads").unwrap_or_else(home)
}

/// Where pictures are kept, or the home folder.
pub fn pictures() -> PathBuf {
    known("PICTURES", "Pictures").unwrap_or_else(home)
}

/// Shortcuts to the usual folders and to the drives that are plugged in.
pub fn places() -> Vec<Place> {
    let place = |label: &str, path| Place { label: label.to_owned(), path };
    let mut places = vec![place("Home", home())];
    let usual = [
        ("Downloads", "DOWNLOAD"),
        ("Documents", "DOCUMENTS"),
        ("Pictures", "PICTURES"),
        ("Desktop", "DESKTOP"),
    ];
    places.extend(
        usual.into_iter().filter_map(|(label, key)| Some(place(label, known(key, label)?))),
    );
    let user = home().file_name().map(PathBuf::from).unwrap_or_default();
    let drives = std::fs::read_dir(Path::new("/run/media").join(user)).into_iter().flatten();
    places.extend(
        drives.flatten().map(|drive| place(&drive.file_name().to_string_lossy(), drive.path())),
    );
    places.push(place("Computer", "/".into()));
    places
}

/// Lists a folder: folders first, then files, both by name.
///
/// This runs on a thread that may block, since a folder can be on a slow drive
/// or on the network.
pub async fn list(dir: PathBuf) -> Result<Vec<Entry>> {
    tokio::task::spawn_blocking(move || read(&dir))
        .await
        .unwrap_or_else(|error| Err(Error::new(error.to_string())))
}

fn read(dir: &Path) -> Result<Vec<Entry>> {
    let entries = std::fs::read_dir(dir)
        .map_err(|e| Error::new(format!("Could not open {}: {e}", op::tilde(dir))))?;
    let mut entries: Vec<Entry> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            // Follows links. A link that leads nowhere is of no use here.
            let metadata = std::fs::metadata(&path).ok()?;
            Some(Entry {
                name: entry.file_name().to_string_lossy().into_owned(),
                folder: metadata.is_dir(),
                size: metadata.len(),
                modified: metadata.modified().ok(),
                path,
            })
        })
        .collect();
    entries.sort_by_cached_key(|entry| (!entry.folder, entry.name.to_lowercase()));
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_only_the_users_own_home() {
        assert_eq!(expand(" ~/a b.conf "), home().join("a b.conf"));
        assert_eq!(expand("~"), home());
        assert_eq!(expand("~root/x"), PathBuf::from("~root/x"));
        assert_eq!(expand("/etc"), PathBuf::from("/etc"));
    }

    #[test]
    fn reads_user_folders() {
        let text = "# comment\nXDG_DOWNLOAD_DIR=\"$HOME/Stuff\"\nXDG_MUSIC_DIR=\"$HOME/\"\n\
            XDG_PICTURES_DIR=\"/data/pictures\"\n";
        let home = Path::new("/home/ada");
        assert_eq!(user_dir(text, "DOWNLOAD", home), Some("/home/ada/Stuff".into()));
        assert_eq!(user_dir(text, "PICTURES", home), Some("/data/pictures".into()));
        assert_eq!(user_dir(text, "MUSIC", home), None);
        assert_eq!(user_dir(text, "VIDEOS", home), None);
    }

    #[test]
    fn folders_come_first_and_broken_links_are_left_out() {
        let dir = std::env::temp_dir().join(format!("settico-files-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("zoo")).unwrap();
        std::fs::write(dir.join("b.conf"), "12345").unwrap();
        std::fs::write(dir.join("A.conf"), "").unwrap();
        std::os::unix::fs::symlink(dir.join("nothing"), dir.join("broken")).unwrap();
        let entries = read(&dir).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        let names: Vec<_> = entries.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(names, ["zoo", "A.conf", "b.conf"]);
        assert_eq!(entries[2].size, 5);
        assert!(read(&dir).unwrap_err().to_string().contains("Could not open"));
    }
}
