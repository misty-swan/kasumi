use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};

use iced::widget::image;
use lru::LruCache;

/// Default maximum number of decoded icon handles kept in memory.
pub const DEFAULT_ICON_CACHE_CAPACITY: usize = 64;

/// Bounded LRU cache for application icons rendered in the launcher list.
pub struct IconLruCache {
    cache: LruCache<PathBuf, image::Handle>,
}

impl Default for IconLruCache {
    fn default() -> Self {
        Self::new(DEFAULT_ICON_CACHE_CAPACITY)
    }
}

impl IconLruCache {
    /// Creates a new icon cache with the given maximum entry count (minimum 1).
    pub fn new(capacity: usize) -> Self {
        let cap = NonZeroUsize::new(capacity.max(1)).expect("capacity is at least 1");
        Self {
            cache: LruCache::new(cap),
        }
    }

    /// Returns a cached [`image::Handle`] for `path`, or loads it from disk and
    /// inserts it into the LRU cache. Returns `None` if reading fails or the file is empty.
    pub fn get_or_load(&mut self, path: &Path) -> Option<image::Handle> {
        if let Some(handle) = self.cache.get(path) {
            return Some(handle.clone());
        }

        let bytes = match std::fs::read(path) {
            Ok(b) if !b.is_empty() => b,
            Ok(_) => return None,
            Err(err) => {
                tracing::debug!("failed to read icon '{}': {}", path.display(), err);
                return None;
            }
        };

        let handle = image::Handle::from_bytes(bytes);
        self.cache.put(path.to_path_buf(), handle.clone());
        Some(handle)
    }

    /// Drops all cached icon handles to release memory while the window is hidden.
    pub fn clear(&mut self) {
        self.cache.clear();
    }

    /// Returns the number of currently cached icons.
    pub fn len(&self) -> usize {
        self.cache.len()
    }

    /// Returns `true` if the cache contains no icons.
    pub fn is_empty(&self) -> bool {
        self.cache.is_empty()
    }

    /// Returns `true` if `path` is currently present in the cache without promoting it.
    pub fn contains(&self, path: &Path) -> bool {
        self.cache.contains(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_dir_for_test(name: &str) -> PathBuf {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "kasumi-icon-lru-{}-{}-{}",
            name,
            std::process::id(),
            id
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn default_capacity_is_64_and_evicts_oldest() {
        let dir = temp_dir_for_test("cap64");
        let mut cache = IconLruCache::default();
        assert!(cache.is_empty());

        let mut paths = Vec::new();
        for i in 0..70 {
            let p = dir.join(format!("icon_{i}.png"));
            fs::write(&p, format!("png-bytes-{i}")).expect("write dummy icon");
            assert!(cache.get_or_load(&p).is_some());
            paths.push(p);
        }

        assert_eq!(cache.len(), DEFAULT_ICON_CACHE_CAPACITY);
        assert!(!cache.contains(&paths[0]));
        assert!(!cache.contains(&paths[5]));
        assert!(cache.contains(&paths[6]));
        assert!(cache.contains(&paths[69]));

        cache.clear();
        assert!(cache.is_empty());
        assert_eq!(cache.len(), 0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn caches_hit_and_handles_missing_or_empty_files() {
        let dir = temp_dir_for_test("hit-miss");
        let mut cache = IconLruCache::new(4);

        let missing = dir.join("missing.png");
        assert!(cache.get_or_load(&missing).is_none());
        assert!(cache.is_empty());

        let empty = dir.join("empty.png");
        fs::write(&empty, b"").expect("write empty file");
        assert!(cache.get_or_load(&empty).is_none());
        assert!(cache.is_empty());

        let valid = dir.join("valid.png");
        fs::write(&valid, b"\x89PNG\r\n\x1a\nfake").expect("write valid file");
        let first = cache.get_or_load(&valid);
        assert!(first.is_some());
        assert_eq!(cache.len(), 1);

        // Removing the file on disk should still return the cached handle.
        fs::remove_file(&valid).expect("remove file");
        let second = cache.get_or_load(&valid);
        assert!(second.is_some());
        assert_eq!(cache.len(), 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn promotes_recently_used_entry_before_eviction() {
        let dir = temp_dir_for_test("lru-order");
        let mut cache = IconLruCache::new(2);

        let a = dir.join("a.png");
        let b = dir.join("b.png");
        let c = dir.join("c.png");
        fs::write(&a, b"aaa").unwrap();
        fs::write(&b, b"bbb").unwrap();
        fs::write(&c, b"ccc").unwrap();

        assert!(cache.get_or_load(&a).is_some());
        assert!(cache.get_or_load(&b).is_some());
        // Touch `a` so `b` becomes least-recently used.
        assert!(cache.get_or_load(&a).is_some());
        assert!(cache.get_or_load(&c).is_some());

        assert!(cache.contains(&a));
        assert!(!cache.contains(&b));
        assert!(cache.contains(&c));

        let _ = fs::remove_dir_all(&dir);
    }
}
