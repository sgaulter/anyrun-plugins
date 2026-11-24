//! Shared persistence around fre's scoring implementation. Queries never record visits.
use fre::store::{read_store, write_store};
use std::{
    collections::HashMap,
    fs::{self, OpenOptions},
    hash::{DefaultHasher, Hash, Hasher},
    io,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::PathBuf,
};

pub fn match_id(key: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    key.hash(&mut hasher);
    hasher.finish()
}

pub fn expand_home(path: &std::path::Path) -> PathBuf {
    match path.strip_prefix("~") {
        Ok(relative) => std::env::var_os("HOME")
            .map(|home| PathBuf::from(home).join(relative))
            .unwrap_or_else(|| path.to_owned()),
        Err(_) => path.to_owned(),
    }
}

pub struct History {
    path: Option<PathBuf>,
}

impl History {
    pub fn new(plugin: &str) -> Self {
        let base = std::env::var_os("XDG_STATE_HOME")
            .filter(|value| !value.is_empty() && PathBuf::from(value).is_absolute())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")));
        Self {
            path: base.map(|p| p.join("anyrun-plugins").join(format!("{plugin}.json"))),
        }
    }

    pub fn scores(&self) -> HashMap<String, f64> {
        let Some(path) = &self.path else {
            return HashMap::new();
        };
        match read_store(path) {
            Ok(store) => {
                let now = fre::current_time_secs();
                store
                    .items
                    .iter()
                    .map(|item| {
                        let score = item.get_frecency(now);
                        (
                            item.item.clone(),
                            if score.is_finite() { score } else { 0.0 },
                        )
                    })
                    .collect()
            }
            Err(error) => {
                eprintln!("[history] {}: {error}", path.display());
                HashMap::new()
            }
        }
    }

    pub fn record(&self, key: &str) {
        if let Err(error) = self.try_record(key) {
            eprintln!("[history] Could not save selection: {error}");
        }
    }

    fn try_record(&self, key: &str) -> io::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let parent = path.parent().expect("history path has a parent");
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)?;
        // Lock a separate inode: atomic replacement must not invalidate the lock.
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(path.with_extension("lock"))?;
        lock.lock()?;
        let mut store = read_store(path)?;
        // Rebase through fre before adding, avoiding overflow in long-lived stores.
        store.reset_time();
        store.add(key);
        let pending = tempfile::NamedTempFile::new_in(parent)?;
        write_store(store, &pending.path().to_owned())?;
        pending.persist(path).map_err(|error| error.error)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queries_do_not_record_and_selections_survive_reload() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.json");
        let history = History {
            path: Some(path.clone()),
        };
        assert!(history.scores().is_empty());
        assert!(!path.exists());
        history.try_record("url:a").unwrap();
        history.try_record("url:a").unwrap();
        history.try_record("url:b").unwrap();
        let scores = History { path: Some(path) }.scores();
        assert!(scores["url:a"] > scores["url:b"]);
        assert!(!scores.contains_key("unseen"));
    }

    #[test]
    fn concurrent_writers_preserve_visits_and_corrupt_store_is_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.json");
        std::thread::scope(|scope| {
            for _ in 0..8 {
                let path = path.clone();
                scope.spawn(move || History { path: Some(path) }.try_record("same").unwrap());
            }
        });
        assert_eq!(read_store(&path).unwrap().items[0].num_accesses, 8);
        fs::write(&path, "broken").unwrap();
        assert!(
            History {
                path: Some(path.clone())
            }
            .try_record("new")
            .is_err()
        );
        assert_eq!(fs::read_to_string(path).unwrap(), "broken");
    }
}
