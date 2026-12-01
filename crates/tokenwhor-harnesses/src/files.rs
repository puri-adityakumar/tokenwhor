//! Ported 1:1 from the TS repo's `packages/harnesses/src/files.ts`.

use std::io;
use std::path::{Path, PathBuf};

/// Recursively yield files whose name matches `match_name`, depth-first.
/// Does not follow symlinks and does not hide permission failures as empty
/// data (TS `walkFiles`, files.ts:5) — errors propagate to the collector,
/// which turns them into that harness's `error` field.
///
/// Unlike the TS async generator (which yields in readdir order), this
/// returns the walk in a deterministic order: directory entries sorted by
/// name. The TS order was unspecified, so this is a strict improvement —
/// identical inputs now produce identical `--json` output.
pub fn walk_files<F>(dir: &Path, match_name: F) -> io::Result<Vec<PathBuf>>
where
    F: Fn(&str) -> bool,
{
    fn recurse<F>(dir: &Path, match_name: &F, out: &mut Vec<PathBuf>) -> io::Result<()>
    where
        F: Fn(&str) -> bool,
    {
        let mut entries: Vec<_> = std::fs::read_dir(dir)?.collect::<Result<_, _>>()?;
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let path = dir.join(entry.file_name());
            // symlink metadata is never followed: a link to a directory is
            // not a directory here, exactly like `withFileTypes`
            let file_type = entry.file_type()?;
            if file_type.is_dir() {
                recurse(&path, match_name, out)?;
            } else if file_type.is_file() {
                let name = entry.file_name();
                if let Some(name) = name.to_str()
                    && match_name(name)
                {
                    out.push(path);
                }
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    recurse(dir, &match_name, &mut out)?;
    Ok(out)
}

/// Parse every file with bounded parallelism (default 8), preserving the
/// input order (TS `mapFiles`, files.ts:13). Results land in the slot of
/// their file — the TS version pushed in completion order, which made
/// session order nondeterministic; deterministic order is the "or better"
/// half of the port. A panicking `parse` aborts the whole call, like the TS
/// promise rejection.
pub fn map_files<T, F>(files: Vec<PathBuf>, parse: F, concurrency: usize) -> Vec<T>
where
    F: Fn(&Path) -> T + Sync,
    T: Send,
{
    if files.is_empty() {
        return Vec::new();
    }
    let concurrency = concurrency.clamp(1, files.len());
    let results: std::sync::Mutex<Vec<Option<T>>> =
        std::sync::Mutex::new((0..files.len()).map(|_| None).collect());
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..concurrency {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if i >= files.len() {
                        break;
                    }
                    if let Ok(mut slots) = results.lock() {
                        slots[i] = Some(parse(&files[i]));
                    }
                }
            });
        }
    });
    results
        .into_inner()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .into_iter()
        .map(|r| r.expect("every slot filled"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("tokenwhor-files-test-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn walk_matches_by_name_recursively_and_reports_missing_roots() {
        let dir = TempDir::new("walk");
        fs::create_dir_all(dir.0.join("a/b")).unwrap();
        fs::write(dir.0.join("root.jsonl"), b"1").unwrap();
        fs::write(dir.0.join("a/mid.json"), b"2").unwrap();
        fs::write(dir.0.join("a/b/leaf.jsonl"), b"3").unwrap();
        fs::write(dir.0.join("a/b/notes.txt"), b"4").unwrap();

        let jsonl = walk_files(&dir.0, |n| n.ends_with(".jsonl")).unwrap();
        assert_eq!(jsonl.len(), 2);
        assert!(jsonl.contains(&dir.0.join("root.jsonl")));
        assert!(jsonl.contains(&dir.0.join("a/b/leaf.jsonl")));

        let both = walk_files(&dir.0, |n| n.ends_with(".jsonl") || n.ends_with(".json")).unwrap();
        assert_eq!(both.len(), 3);

        assert!(walk_files(&dir.0.join("nope"), |n| n.ends_with(".jsonl")).is_err());
    }

    #[test]
    fn walk_does_not_follow_symlinked_directories() {
        let dir = TempDir::new("symlink");
        fs::create_dir_all(dir.0.join("real")).unwrap();
        fs::write(dir.0.join("real/inside.jsonl"), b"x").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.0.join("real"), dir.0.join("link")).unwrap();
        let found = walk_files(&dir.0, |n| n.ends_with(".jsonl")).unwrap();
        assert_eq!(
            found,
            vec![dir.0.join("real/inside.jsonl")],
            "the symlinked directory must not be traversed"
        );
    }

    #[test]
    fn map_files_preserves_input_order_under_parallelism() {
        let files: Vec<PathBuf> = (0..50)
            .map(|i| PathBuf::from(format!("/tmp/f{i}")))
            .collect();
        let out = map_files(files.clone(), |p| p.to_string_lossy().len(), 8);
        assert_eq!(out.len(), files.len());
        for (i, n) in out.iter().enumerate() {
            assert_eq!(*n, files[i].to_string_lossy().len());
        }
        assert!(map_files(Vec::<PathBuf>::new(), |_: &Path| 0, 8).is_empty());
    }
}
