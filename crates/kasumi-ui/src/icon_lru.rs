use std::fs::File;
use std::io::Read;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};

use iced::widget::image;
use lru::LruCache;

/// Default maximum number of decoded icon handles kept in memory.
pub const DEFAULT_ICON_CACHE_CAPACITY: usize = 64;

/// Default maximum icon file size in bytes (2 MiB) allowed to be loaded into memory.
pub const DEFAULT_MAX_ICON_BYTES: u64 = 2 * 1024 * 1024;

/// Bounded LRU cache for application icons rendered in the launcher list.
pub struct IconLruCache {
    cache: LruCache<PathBuf, image::Handle>,
    max_file_bytes: u64,
}

impl Default for IconLruCache {
    fn default() -> Self {
        Self::new(DEFAULT_ICON_CACHE_CAPACITY)
    }
}

impl IconLruCache {
    /// Creates a new icon cache with the given maximum entry count (minimum 1)
    /// and the default file size limit ([`DEFAULT_MAX_ICON_BYTES`]).
    pub fn new(capacity: usize) -> Self {
        Self::with_max_file_bytes(capacity, DEFAULT_MAX_ICON_BYTES)
    }

    /// Creates a new icon cache with the given maximum entry count (minimum 1)
    /// and maximum allowed file size in bytes.
    pub fn with_max_file_bytes(capacity: usize, max_file_bytes: u64) -> Self {
        let cap = NonZeroUsize::new(capacity.max(1)).expect("capacity is at least 1");
        Self {
            cache: LruCache::new(cap),
            max_file_bytes,
        }
    }

    /// Returns a cached [`image::Handle`] for `path`, or loads it from disk and
    /// inserts it into the LRU cache.
    ///
    /// Returns `None` if reading fails, the path is not a regular file, the file
    /// is empty, or its size exceeds the configured maximum byte limit.
    pub fn get_or_load(&mut self, path: &Path) -> Option<image::Handle> {
        if let Some(handle) = self.cache.get(path) {
            return Some(handle.clone());
        }

        let bytes = self.read_bounded_bytes(path)?;
        let handle = image::Handle::from_bytes(bytes);
        self.cache.put(path.to_path_buf(), handle.clone());
        Some(handle)
    }

    /// Reads `path` into memory while enforcing regular-file, non-empty, and
    /// maximum-size guards both before and during reading (to guard against
    /// TOCTOU file growth or special files).
    fn read_bounded_bytes(&self, path: &Path) -> Option<Vec<u8>> {
        if self.max_file_bytes == 0 {
            tracing::debug!("skipping icon '{}': max_file_bytes is 0", path.display());
            return None;
        }

        let file = match File::open(path) {
            Ok(f) => f,
            Err(err) => {
                tracing::debug!("failed to open icon '{}': {}", path.display(), err);
                return None;
            }
        };

        let metadata = match file.metadata() {
            Ok(m) => m,
            Err(err) => {
                tracing::debug!(
                    "failed to read metadata for icon '{}': {}",
                    path.display(),
                    err
                );
                return None;
            }
        };

        if !metadata.is_file() {
            tracing::debug!("skipping icon '{}': not a regular file", path.display());
            return None;
        }

        let advertised_len = metadata.len();
        if advertised_len == 0 {
            tracing::debug!("skipping empty icon '{}'", path.display());
            return None;
        }
        if advertised_len > self.max_file_bytes {
            tracing::warn!(
                "skipping oversized icon '{}' ({} bytes > limit {} bytes)",
                path.display(),
                advertised_len,
                self.max_file_bytes
            );
            return None;
        }

        let cap = usize::try_from(advertised_len).unwrap_or(0);
        let mut bytes = Vec::with_capacity(cap);
        let read_limit = self.max_file_bytes.saturating_add(1);
        if let Err(err) = file.take(read_limit).read_to_end(&mut bytes) {
            tracing::debug!("failed to read icon '{}': {}", path.display(), err);
            return None;
        }

        if bytes.is_empty() {
            tracing::debug!("skipping empty icon '{}'", path.display());
            return None;
        }
        if (bytes.len() as u64) > self.max_file_bytes {
            tracing::warn!(
                "skipping oversized icon '{}' (exceeded limit {} bytes while reading)",
                path.display(),
                self.max_file_bytes
            );
            return None;
        }

        Some(bytes)
    }

    /// Drops all cached icon handles to release memory while the window is hidden.
    pub fn clear(&mut self) {
        self.cache.clear();
    }

    /// Trims the cache down to at most `max_entries` items by evicting least-recently-used icons.
    pub fn trim_to(&mut self, max_entries: usize) {
        while self.cache.len() > max_entries {
            self.cache.pop_lru();
        }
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

    /// Returns the maximum number of entries this cache can hold.
    pub fn capacity(&self) -> usize {
        self.cache.cap().get()
    }

    /// Returns the maximum file size in bytes allowed for a single icon.
    pub fn max_file_bytes(&self) -> u64 {
        self.max_file_bytes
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
        assert_eq!(cache.capacity(), DEFAULT_ICON_CACHE_CAPACITY);
        assert_eq!(cache.max_file_bytes(), DEFAULT_MAX_ICON_BYTES);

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

    #[test]
    fn rejects_oversized_files_and_allows_exact_limit() {
        let dir = temp_dir_for_test("size-guard");

        // Verify default 2 MiB guard boundary.
        let mut default_cache = IconLruCache::default();
        let exact_default = dir.join("exact_2mb.png");
        fs::write(&exact_default, vec![0xAB; DEFAULT_MAX_ICON_BYTES as usize]).unwrap();
        assert!(default_cache.get_or_load(&exact_default).is_some());
        assert!(default_cache.contains(&exact_default));

        let over_default = dir.join("over_2mb.png");
        fs::write(
            &over_default,
            vec![0xCD; (DEFAULT_MAX_ICON_BYTES as usize) + 1],
        )
        .unwrap();
        assert!(default_cache.get_or_load(&over_default).is_none());
        assert!(!default_cache.contains(&over_default));
        assert_eq!(default_cache.len(), 1);

        // Verify custom limit boundary.
        let mut custom_cache = IconLruCache::with_max_file_bytes(4, 16);
        let at_limit = dir.join("at_limit.png");
        let over_limit = dir.join("over_limit.png");
        fs::write(&at_limit, vec![1u8; 16]).unwrap();
        fs::write(&over_limit, vec![1u8; 17]).unwrap();

        assert!(custom_cache.get_or_load(&at_limit).is_some());
        assert!(custom_cache.get_or_load(&over_limit).is_none());
        assert!(custom_cache.contains(&at_limit));
        assert!(!custom_cache.contains(&over_limit));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_non_regular_file_paths() {
        let dir = temp_dir_for_test("non-regular");
        let mut cache = IconLruCache::new(4);

        assert!(cache.get_or_load(&dir).is_none());
        assert!(cache.is_empty());
        assert!(!cache.contains(&dir));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_miss_does_not_evict_existing_entries_or_negative_cache() {
        let dir = temp_dir_for_test("miss-behavior");
        let mut cache = IconLruCache::with_max_file_bytes(2, 32);

        let a = dir.join("a.png");
        let b = dir.join("b.png");
        let missing = dir.join("later.png");
        let empty = dir.join("empty.png");
        let oversized = dir.join("oversized.png");

        fs::write(&a, b"icon-a").unwrap();
        fs::write(&b, b"icon-b").unwrap();
        fs::write(&empty, b"").unwrap();
        fs::write(&oversized, vec![0xFF; 64]).unwrap();

        assert!(cache.get_or_load(&a).is_some());
        assert!(cache.get_or_load(&b).is_some());
        assert_eq!(cache.len(), 2);

        // Failed loads must not evict existing valid entries.
        assert!(cache.get_or_load(&missing).is_none());
        assert!(cache.get_or_load(&empty).is_none());
        assert!(cache.get_or_load(&oversized).is_none());
        assert_eq!(cache.len(), 2);
        assert!(cache.contains(&a));
        assert!(cache.contains(&b));

        // Creating the previously missing file should succeed on the next lookup.
        fs::write(&missing, b"icon-later").unwrap();
        assert!(cache.get_or_load(&missing).is_some());
        assert!(cache.contains(&missing));
        assert_eq!(cache.len(), 2);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn clear_releases_all_entries_and_forces_reload_from_disk() {
        let dir = temp_dir_for_test("clear-behavior");
        let mut cache = IconLruCache::new(4);

        // Clearing an already-empty cache is a safe no-op.
        cache.clear();
        assert!(cache.is_empty());

        let persisted = dir.join("persisted.png");
        let ephemeral = dir.join("ephemeral.png");
        fs::write(&persisted, b"persisted-bytes").unwrap();
        fs::write(&ephemeral, b"ephemeral-bytes").unwrap();

        assert!(cache.get_or_load(&persisted).is_some());
        assert!(cache.get_or_load(&ephemeral).is_some());
        assert_eq!(cache.len(), 2);

        fs::remove_file(&ephemeral).unwrap();
        // Before clear, removed file is still served from cache.
        assert!(cache.get_or_load(&ephemeral).is_some());

        cache.clear();
        assert!(cache.is_empty());
        assert_eq!(cache.len(), 0);
        assert!(!cache.contains(&persisted));
        assert!(!cache.contains(&ephemeral));

        // After clear, removed file misses and remaining file reloads from disk.
        assert!(cache.get_or_load(&ephemeral).is_none());
        assert!(!cache.contains(&ephemeral));
        assert!(cache.get_or_load(&persisted).is_some());
        assert!(cache.contains(&persisted));
        assert_eq!(cache.len(), 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn zero_capacity_clamps_to_one() {
        let dir = temp_dir_for_test("zero-cap");
        let mut cache = IconLruCache::new(0);
        assert_eq!(cache.capacity(), 1);

        let a = dir.join("a.png");
        let b = dir.join("b.png");
        fs::write(&a, b"a").unwrap();
        fs::write(&b, b"b").unwrap();

        assert!(cache.get_or_load(&a).is_some());
        assert!(cache.get_or_load(&b).is_some());
        assert_eq!(cache.len(), 1);
        assert!(!cache.contains(&a));
        assert!(cache.contains(&b));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn trim_to_retains_hot_icons_and_evicts_oldest() {
        let dir = temp_dir_for_test("trim-to");
        let mut cache = IconLruCache::default();

        let mut paths = Vec::new();
        for i in 0..24 {
            let p = dir.join(format!("hot_{i}.png"));
            fs::write(&p, format!("icon-data-{i}")).unwrap();
            assert!(cache.get_or_load(&p).is_some());
            paths.push(p);
        }
        assert_eq!(cache.len(), 24);

        // Promote `hot_0` so it survives trimming to 16 entries.
        assert!(cache.get_or_load(&paths[0]).is_some());

        cache.trim_to(16);
        assert_eq!(cache.len(), 16);
        assert!(cache.contains(&paths[0]));
        for evicted in &paths[1..=8] {
            assert!(!cache.contains(evicted));
        }
        for retained in &paths[9..24] {
            assert!(cache.contains(retained));
        }

        // Trimming above current length is a no-op; trimming to 0 clears everything.
        cache.trim_to(32);
        assert_eq!(cache.len(), 16);
        cache.trim_to(0);
        assert!(cache.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }
}
