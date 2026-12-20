use crate::config::base::write_secrets_file;
use crate::config::paths::Paths;
use fs2::FileExt;
use std::path::Path;
use uuid::Uuid;

static INSTANCE_IDS_BY_STATE_PATH: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, String>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

pub fn get_instance_id() -> String {
    let state_dir = Paths::state_dir();
    let mut instance_ids = INSTANCE_IDS_BY_STATE_PATH
        .lock()
        .expect("instance ID path map lock poisoned");

    if let Some(instance_id) = instance_ids.get(&state_dir) {
        return instance_id.clone();
    }

    let instance_id = load_or_create_instance_id(&state_dir).unwrap_or_else(|error| {
        tracing::warn!(%error, "Could not persist the instance ID. Using a process-local ID.");
        Uuid::new_v4().to_string()
    });

    instance_ids.insert(state_dir, instance_id.clone());
    instance_id
}

fn load_or_create_instance_id(state_dir: &Path) -> std::io::Result<String> {
    let path = state_dir.join("instance_id");
    let read_id = || match std::fs::read_to_string(&path) {
        Ok(value) if value.trim().is_empty() => Ok(None),
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    };
    if let Some(id) = read_id()? {
        return Ok(id);
    }

    std::fs::create_dir_all(state_dir)?;
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(state_dir.join("instance_id.lock"))?;
    lock.lock_exclusive()?;
    if let Some(id) = read_id()? {
        return Ok(id);
    }
    let id = Uuid::new_v4().to_string();
    write_secrets_file(&path, &id)?;
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_initialization_recovers_an_empty_file_with_one_id() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("instance_id");
        std::fs::write(&path, "").unwrap();
        let barrier = std::sync::Barrier::new(2);
        let load = || {
            barrier.wait();
            load_or_create_instance_id(dir.path()).unwrap()
        };
        let id = std::thread::scope(|scope| {
            let other = scope.spawn(load);
            let id = load();
            assert_eq!(id, other.join().unwrap());
            id
        });
        assert!(Uuid::parse_str(&id).is_ok());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), id);
        assert_eq!(load_or_create_instance_id(dir.path()).unwrap(), id);
    }

    #[test]
    fn test_instance_id_is_stable() {
        let id1 = get_instance_id();
        let id2 = get_instance_id();
        assert_eq!(id1, id2);
        assert!(!id1.is_empty());
    }
}
