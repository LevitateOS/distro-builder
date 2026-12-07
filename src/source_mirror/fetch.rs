//! Downloads (with the host's `curl`, which the build already needs) and the
//! content-addressed store they land in.

use anyhow::{Context, Result};
use sha2::{Digest, Sha256, Sha512};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The builder's download store, `.artifacts/store/sha256/<sha256>`
/// (`rootfs_source::store_dir`): files appear there only by an atomic rename
/// of a checked temporary file, and nothing is ever deleted.
pub(super) struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn new(repo: &Path) -> Result<Self> {
        let dir = crate::recipe::rootfs_source::store_dir(repo);
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        Ok(Self { dir })
    }

    pub fn path(&self, sha256: &str) -> PathBuf {
        self.dir.join(sha256)
    }

    /// Whether the store holds `sha256` (with `size` bytes, when given).
    pub fn has(&self, sha256: &str, size: Option<u64>) -> bool {
        std::fs::metadata(self.path(sha256)).is_ok_and(|m| m.is_file() && size.is_none_or(|size| m.len() == size))
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// A temporary file in the store's folder, so adding it is a rename.
    pub fn temp(&self) -> Result<tempfile::NamedTempFile> {
        tempfile::Builder::new()
            .prefix(".tmp-source-")
            .tempfile_in(&self.dir)
            .with_context(|| format!("creating a temporary file in {}", self.dir.display()))
    }

    /// Adds a finished temporary file under its SHA-256, readable by everyone
    /// (Recipe reads the store as its offline cache under other identities).
    pub fn add(&self, temp: tempfile::NamedTempFile) -> Result<(String, u64)> {
        let (sha256, size) = crate::parts::file_sha256(temp.path())?;
        let target = self.path(&sha256);
        if target.is_file() {
            return Ok((sha256, size));
        }
        temp.as_file().set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o644))?;
        temp.as_file().sync_all()?;
        temp.persist(&target).with_context(|| format!("adding {} to the store", target.display()))?;
        Ok((sha256, size))
    }
}

/// Downloads `url` into `dest` over HTTPS, following redirects. `Err` is the
/// reason in a few words ("HTTP 404", "curl: ..."), for the failure line.
pub(super) fn download(url: &str, dest: &Path) -> std::result::Result<(), String> {
    if !url.starts_with("https://") {
        return Err(format!("{url} is not an HTTPS URL"));
    }
    let output = Command::new("curl")
        .args(["-sS", "-L", "--proto", "=https", "--retry", "3", "--retry-delay", "2", "--connect-timeout", "30"])
        .args(["--speed-limit", "1024", "--speed-time", "120", "-w", "%{http_code}", "-o"])
        .arg(dest)
        .arg(url)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("curl did not start: {error}"))?;
    let code = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if error.is_empty() { format!("curl failed ({})", output.status) } else { error });
    }
    match code.as_str() {
        "200" => Ok(()),
        code => Err(format!("HTTP {code}")),
    }
}

/// A small text file (an index, a `.sha256`): `None` on HTTP 404.
pub(super) fn fetch_text(url: &str) -> Result<Option<String>> {
    let temp = tempfile::NamedTempFile::new()?;
    match download(url, temp.path()) {
        Ok(()) => Ok(Some(std::fs::read_to_string(temp.path()).with_context(|| format!("reading {url}"))?)),
        Err(reason) if reason == "HTTP 404" => Ok(None),
        Err(reason) => anyhow::bail!("{url}: {reason}"),
    }
}

/// The size a HEAD request reports for `url` after redirects, when it answers 200.
pub(super) fn head_size(url: &str) -> Option<u64> {
    let output = Command::new("curl")
        .args(["-sS", "-I", "-L", "--proto", "=https", "--connect-timeout", "20", "--max-time", "60", url])
        .stdin(Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let mut status = None;
    let mut length = None;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with("HTTP/") {
            status = line.split_whitespace().nth(1).map(str::to_string);
            length = None;
        } else if let Some((key, value)) = line.split_once(':') {
            if key.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().ok();
            }
        }
    }
    (status.as_deref() == Some("200")).then_some(length).flatten()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The SHA-512 of a file, lowercase hex.
pub(super) fn sha512_file(path: &Path) -> Result<String> {
    let mut file = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut hasher = Sha512::new();
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex(&hasher.finalize()))
}

/// The SHA-256 of bytes, lowercase hex.
pub(super) fn sha256_bytes(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

/// Runs `git` with `args` in `dir`; its standard output.
pub(super) fn git(dir: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .context("running git")?;
    anyhow::ensure!(
        output.status.success(),
        "git {} in {} failed: {}",
        args.join(" "),
        dir.display(),
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(output.stdout)
}

/// `git` like [`git`], its output as trimmed text.
pub(super) fn git_text(dir: &Path, args: &[&str]) -> Result<String> {
    Ok(String::from_utf8_lossy(&git(dir, args)?).trim().to_string())
}

/// A bare cache clone at `dir` that holds `commits`, fetched from `url` by
/// commit (`--depth 1`); a server that refuses that is fetched whole. Returns
/// the commits it still lacks afterwards, each with the reason.
pub(super) fn ensure_commits(dir: &Path, url: &str, commits: &[String]) -> Result<Vec<(String, String)>> {
    if !dir.join("HEAD").is_file() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        git(dir, &["init", "--bare", "-q"])?;
    }
    let has = |commit: &str| git(dir, &["cat-file", "-e", &format!("{commit}^{{commit}}")]).is_ok();
    let wanted: Vec<&String> = commits.iter().filter(|c| !has(c)).collect();
    let mut errors = std::collections::BTreeMap::new();
    for chunk in wanted.chunks(32) {
        let mut args = vec!["fetch", "-q", "--no-tags", "--depth", "1", url];
        args.extend(chunk.iter().map(|c| c.as_str()));
        if let Err(error) = git(dir, &args) {
            for commit in chunk {
                errors.insert(commit.to_string(), format!("{error:#}"));
            }
        }
    }
    if wanted.iter().any(|c| !has(c)) {
        // Some servers refuse fetching a commit by its hash: fetch every branch and tag.
        if let Err(error) = git(dir, &["fetch", "-q", url, "+refs/heads/*:refs/heads/*", "+refs/tags/*:refs/tags/*"]) {
            for commit in wanted.iter().filter(|c| !has(c)) {
                errors.entry(commit.to_string()).or_insert_with(|| format!("{error:#}"));
            }
        }
    }
    Ok(wanted
        .into_iter()
        .filter(|c| !has(c))
        .map(|c| {
            let reason = errors.get(c.as_str()).cloned().unwrap_or_else(|| format!("{url} does not have it"));
            (c.clone(), reason)
        })
        .collect())
}
