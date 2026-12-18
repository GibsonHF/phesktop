use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result};
use sha2::{Digest, Sha256};

/// Cross-platform directory layout for Phencord user data.
#[derive(Clone, Debug)]
pub struct PhencordPaths {
    pub root: PathBuf,
    pub config_file: PathBuf,
    pub cache_dir: PathBuf,
    pub shadow_dir: PathBuf,
    pub themes_dir: PathBuf,
    pub backgrounds_dir: PathBuf,
    pub plugins_dir: PathBuf,
    pub logs_dir: PathBuf,
    pub log_file: PathBuf,
}

impl PhencordPaths {
    /// Resolves the Phencord home directory from `PHENCORD_HOME` or OS defaults.
    pub fn resolve() -> Result<Self> {
        let root = if let Ok(custom) = env::var("PHENCORD_HOME") {
            if !custom.trim().is_empty() {
                PathBuf::from(custom)
            } else {
                Self::default_root()?
            }
        } else {
            Self::default_root()?
        };
        Ok(Self::from_root(root))
    }

    pub fn from_root(root: PathBuf) -> Self {
        let logs_dir = root.join("logs");
        let log_file = logs_dir.join("phencord.log");
        Self {
            config_file: root.join("config.json"),
            cache_dir: root.join("cache"),
            shadow_dir: root.join("shadow"),
            themes_dir: root.join("themes"),
            backgrounds_dir: root.join("backgrounds"),
            plugins_dir: root.join("plugins"),
            logs_dir,
            log_file,
            root,
        }
    }

    fn default_root() -> Result<PathBuf> {
        #[cfg(target_os = "macos")]
        {
            let home = env::var_os("HOME").context("HOME environment variable is not set")?;
            Ok(PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("Phencord"))
        }
        #[cfg(target_os = "windows")]
        {
            if let Some(local) = env::var_os("LOCALAPPDATA") {
                return Ok(PathBuf::from(local).join("Phencord"));
            }
            let profile = env::var_os("USERPROFILE")
                .context("LOCALAPPDATA and USERPROFILE are not set")?;
            Ok(PathBuf::from(profile)
                .join("AppData")
                .join("Local")
                .join("Phencord"))
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            if let Some(xdg) = env::var_os("XDG_DATA_HOME") {
                if !xdg.is_empty() {
                    return Ok(PathBuf::from(xdg).join("phencord"));
                }
            }
            let home = env::var_os("HOME").context("HOME environment variable is not set")?;
            Ok(PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("phencord"))
        }
    }

    /// Creates the standard directory hierarchy on disk.
    pub fn ensure_dirs(&self) -> Result<()> {
        for dir in [
            &self.root,
            &self.cache_dir,
            &self.shadow_dir,
            &self.themes_dir,
            &self.backgrounds_dir,
            &self.plugins_dir,
            &self.logs_dir,
        ] {
            fs::create_dir_all(dir)
                .with_context(|| format!("failed to create directory {}", dir.display()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
                    .with_context(|| format!("failed to set permissions on {}", dir.display()))?;
            }
        }
        Ok(())
    }

    /// Validates `binary_sha256` as ASCII hex (1..=128 chars) and returns the signature cache path.
    pub fn try_sig_cache_path(&self, binary_sha256: &str) -> Option<PathBuf> {
        if !is_valid_hex_digest(binary_sha256) {
            return None;
        }
        Some(
            self.cache_dir
                .join(format!("sigs-{}.json", binary_sha256.to_ascii_lowercase())),
        )
    }

    /// Returns the signature cache path for `binary_sha256`.
    /// Rejects non-hex/traversal inputs by hashing them into a strictly contained fallback filename
    /// inside `cache_dir` so path traversal is impossible.
    pub fn sig_cache_path(&self, binary_sha256: &str) -> PathBuf {
        if let Some(valid) = self.try_sig_cache_path(binary_sha256) {
            return valid;
        }
        let digest = Sha256::digest(binary_sha256.as_bytes());
        let mut hex = String::with_capacity(64);
        for b in digest {
            use std::fmt::Write as _;
            let _ = write!(hex, "{b:02x}");
        }
        self.cache_dir.join(format!("sigs-invalid-{hex}.json"))
    }

    /// Resolves a relative path safely inside `root` (preventing path traversal and symlink escapes).
    pub fn resolve_contained(&self, relative: &str) -> Option<PathBuf> {
        if relative.trim().is_empty() || relative.contains('\0') {
            return None;
        }
        let rel = Path::new(relative);
        if rel.is_absolute() {
            return None;
        }
        let mut normal_parts: Vec<&std::ffi::OsStr> = Vec::new();
        for comp in rel.components() {
            match comp {
                Component::Normal(part) => normal_parts.push(part),
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
            }
        }
        if normal_parts.is_empty() {
            return None;
        }

        let canon_root = canonicalize_existing_or_ancestor(&self.root)?;
        let mut cur = canon_root.clone();
        let mut hit_nonexistent = false;

        for part in normal_parts {
            cur.push(part);
            if !hit_nonexistent {
                match fs::symlink_metadata(&cur) {
                    Ok(_) => {
                        let resolved = fs::canonicalize(&cur).ok()?;
                        if !resolved.starts_with(&canon_root) {
                            return None;
                        }
                        cur = resolved;
                    }
                    Err(e) if e.kind() == ErrorKind::NotFound => {
                        hit_nonexistent = true;
                    }
                    Err(_) => return None,
                }
            }
        }

        if cur == canon_root || !cur.starts_with(&canon_root) {
            return None;
        }
        Some(cur)
    }
}

fn is_valid_hex_digest(s: &str) -> bool {
    (1..=128).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn canonicalize_existing_or_ancestor(path: &Path) -> Option<PathBuf> {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        env::current_dir().ok()?.join(path)
    };
    let mut cur = abs.as_path();
    let mut tail: Vec<OsString> = Vec::new();
    loop {
        match fs::symlink_metadata(cur) {
            Ok(_) => {
                let mut resolved = fs::canonicalize(cur).ok()?;
                for part in tail.into_iter().rev() {
                    resolved.push(part);
                }
                return Some(resolved);
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                let name = cur.file_name()?;
                tail.push(name.to_os_string());
                cur = cur.parent()?;
            }
            Err(_) => return None,
        }
    }
}

/// Computes the raw SHA-256 digest of a byte slice.
pub fn sha256_bytes(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

/// Computes the raw SHA-256 digest of a file using streaming reads.
pub fn file_sha256_bytes(path: &Path) -> Result<[u8; 32]> {
    let mut file =
        fs::File::open(path).with_context(|| format!("failed to open {}", path.display()))?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher)
        .with_context(|| format!("failed to hash {}", path.display()))?;
    Ok(hasher.finalize().into())
}

/// Computes the hex SHA-256 of a file using streaming reads.
pub fn file_sha256(path: &Path) -> Result<String> {
    let digest = file_sha256_bytes(path)?;
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{b:02x}");
    }
    Ok(hex)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(label: &str) -> PathBuf {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = env::temp_dir().join(format!(
            "phencord-paths-test-{label}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn resolve_contained_blocks_traversal_and_empty() {
        let root = temp_dir("basic");
        let p = PhencordPaths::from_root(root.clone());
        p.ensure_dirs().unwrap();
        let canon_root = fs::canonicalize(&root).unwrap();

        assert_eq!(
            p.resolve_contained("backgrounds/wall.png"),
            Some(canon_root.join("backgrounds/wall.png"))
        );
        assert_eq!(p.resolve_contained(""), None);
        assert_eq!(p.resolve_contained("   "), None);
        assert_eq!(p.resolve_contained("."), None);
        assert_eq!(p.resolve_contained("./"), None);
        assert_eq!(p.resolve_contained("./."), None);
        assert_eq!(p.resolve_contained("../etc/passwd"), None);
        assert_eq!(p.resolve_contained("themes/../../etc/passwd"), None);
        assert_eq!(p.resolve_contained("/etc/passwd"), None);
        assert_eq!(p.resolve_contained("themes/bad\0name"), None);

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn resolve_contained_blocks_symlink_escape() {
        use std::os::unix::fs::{symlink, PermissionsExt};

        let base = temp_dir("symlink");
        let root = base.join("root");
        let outside_dir = base.join("outside");
        fs::create_dir_all(&outside_dir).unwrap();
        let outside_file = outside_dir.join("secret.txt");
        fs::write(&outside_file, "secret").unwrap();

        let p = PhencordPaths::from_root(root.clone());
        p.ensure_dirs().unwrap();

        // Check 0o700 permissions set by ensure_dirs.
        let mode = fs::metadata(&p.root).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);

        // Symlink to outside file -> rejected.
        symlink(&outside_file, p.themes_dir.join("escape.css")).unwrap();
        assert_eq!(p.resolve_contained("themes/escape.css"), None);

        // Symlink directory to outside dir -> rejected for both existing & nonexistent children.
        symlink(&outside_dir, p.themes_dir.join("escape-dir")).unwrap();
        assert_eq!(p.resolve_contained("themes/escape-dir/secret.txt"), None);
        assert_eq!(p.resolve_contained("themes/escape-dir/new.txt"), None);

        // Dangling symlink pointing outside -> rejected.
        symlink(outside_dir.join("missing.txt"), p.themes_dir.join("dangling.css")).unwrap();
        assert_eq!(p.resolve_contained("themes/dangling.css"), None);

        // Symlink pointing back to root itself -> rejected (root-equal).
        symlink(&root, p.themes_dir.join("to-root")).unwrap();
        assert_eq!(p.resolve_contained("themes/to-root"), None);

        // Symlink staying inside root -> allowed.
        let inside_file = p.backgrounds_dir.join("ok.png");
        fs::write(&inside_file, "ok").unwrap();
        symlink(&inside_file, p.themes_dir.join("inside-link.png")).unwrap();
        assert_eq!(
            p.resolve_contained("themes/inside-link.png"),
            Some(fs::canonicalize(&inside_file).unwrap())
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn sig_cache_path_blocks_traversal() {
        let root = temp_dir("sigcache");
        let p = PhencordPaths::from_root(root.clone());

        let valid_sha = "a1b2c3d4".repeat(8);
        assert_eq!(
            p.try_sig_cache_path(&valid_sha),
            Some(p.cache_dir.join(format!("sigs-{valid_sha}.json")))
        );
        assert_eq!(
            p.sig_cache_path(&valid_sha),
            p.cache_dir.join(format!("sigs-{valid_sha}.json"))
        );

        for bad in [
            "",
            "../evil",
            "../../etc/passwd",
            "abc/def",
            "abc\\def",
            "not-hex!",
            &"a".repeat(129),
        ] {
            assert_eq!(p.try_sig_cache_path(bad), None, "expected None for {bad:?}");
            let safe = p.sig_cache_path(bad);
            assert_eq!(safe.parent(), Some(p.cache_dir.as_path()));
            let fname = safe.file_name().unwrap().to_string_lossy();
            assert!(fname.starts_with("sigs-invalid-"));
            assert!(!fname.contains(".."));
            assert!(!fname.contains('/'));
            assert!(!fname.contains('\\'));
        }

        let _ = fs::remove_dir_all(&root);
    }
}
