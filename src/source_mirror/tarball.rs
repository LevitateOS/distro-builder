//! The deterministic tar the source bundles are written as: members sorted by
//! path, every parent folder a member of its own, mtime 0, uid and gid 0, no
//! owner names. The same members always give the same bytes, so a bundle's
//! SHA-256 is stable and a rebuilt bundle lands on the same store file.

use anyhow::{bail, Context, Result};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// What a member holds.
pub(super) enum Body {
    Bytes(Vec<u8>),
    /// A file on disk, streamed (a distfile can be hundreds of MB).
    File(PathBuf),
    /// A symbolic link to this target.
    Link(String),
}

pub(super) struct Member {
    /// Relative, `/`-separated, no `.` or `..` parts.
    pub path: String,
    pub mode: u32,
    pub body: Body,
}

impl Member {
    pub fn bytes(path: impl Into<String>, mode: u32, bytes: Vec<u8>) -> Self {
        Self { path: path.into(), mode, body: Body::Bytes(bytes) }
    }
}

/// The members of a tar stream (as `git archive` writes one) with `prefix`
/// before each path: regular files with their bytes and executable bit,
/// symbolic links with their target. Folders are left out (the writer makes
/// them), and so are the pax headers git adds.
pub(super) fn read_members(stream: impl Read, prefix: &str) -> Result<Vec<Member>> {
    let mut archive = tar::Archive::new(stream);
    let mut members = Vec::new();
    for entry in archive.entries().context("reading a tar stream")? {
        let mut entry = entry.context("reading a tar member")?;
        let path = entry.path().context("reading a tar member's path")?.to_string_lossy().into_owned();
        let path = path.trim_start_matches("./").trim_end_matches('/').to_string();
        if path.is_empty() {
            continue;
        }
        let kind = entry.header().entry_type();
        let full = format!("{prefix}{path}");
        if kind.is_file() {
            let executable = entry.header().mode().unwrap_or(0o644) & 0o111 != 0;
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).with_context(|| format!("reading {path} from a tar stream"))?;
            members.push(Member::bytes(full, if executable { 0o755 } else { 0o644 }, bytes));
        } else if kind.is_symlink() {
            let target = entry
                .link_name()
                .context("reading a link target")?
                .with_context(|| format!("the link {path} has no target"))?
                .to_string_lossy()
                .into_owned();
            members.push(Member { path: full, mode: 0o777, body: Body::Link(target) });
        }
    }
    Ok(members)
}

fn checked(path: &str) -> Result<()> {
    if path.is_empty() || path.starts_with('/') || path.split('/').any(|part| part.is_empty() || part == "." || part == "..") {
        bail!("'{path}' cannot be a member of a source bundle");
    }
    Ok(())
}

/// Writes `members` and their parent folders to `out` in sorted order.
pub(super) fn write(members: Vec<Member>, out: impl Write) -> Result<()> {
    let mut folders: BTreeSet<String> = BTreeSet::new();
    let mut files: BTreeMap<String, Member> = BTreeMap::new();
    for member in members {
        checked(&member.path)?;
        let mut parent = Path::new(&member.path).parent();
        while let Some(dir) = parent.filter(|dir| !dir.as_os_str().is_empty()) {
            folders.insert(dir.to_string_lossy().into_owned());
            parent = dir.parent();
        }
        let path = member.path.clone();
        if files.insert(path.clone(), member).is_some() {
            bail!("a source bundle names '{path}' twice");
        }
    }
    if let Some(both) = folders.iter().find(|dir| files.contains_key(*dir)) {
        bail!("'{both}' is both a file and a folder in a source bundle");
    }
    let mut sorted: BTreeMap<String, Option<Member>> = folders.into_iter().map(|dir| (dir, None)).collect();
    sorted.extend(files.into_iter().map(|(path, member)| (path, Some(member))));
    let mut builder = tar::Builder::new(out);
    for (path, member) in sorted {
        let mut header = tar::Header::new_gnu();
        header.set_mtime(0);
        header.set_uid(0);
        header.set_gid(0);
        let Some(member) = member else {
            header.set_entry_type(tar::EntryType::Directory);
            header.set_mode(0o755);
            header.set_size(0);
            builder.append_data(&mut header, format!("{path}/"), std::io::empty())?;
            continue;
        };
        match member.body {
            Body::Bytes(bytes) => {
                header.set_entry_type(tar::EntryType::Regular);
                header.set_mode(member.mode);
                header.set_size(bytes.len() as u64);
                builder.append_data(&mut header, &path, bytes.as_slice())?;
            }
            Body::File(file) => {
                let handle = std::fs::File::open(&file).with_context(|| format!("opening {}", file.display()))?;
                let size = handle.metadata()?.len();
                header.set_entry_type(tar::EntryType::Regular);
                header.set_mode(member.mode);
                header.set_size(size);
                builder
                    .append_data(&mut header, &path, std::io::BufReader::new(handle).take(size))
                    .with_context(|| format!("adding {} to a source bundle", file.display()))?;
            }
            Body::Link(target) => {
                header.set_entry_type(tar::EntryType::Symlink);
                header.set_mode(0o777);
                header.set_size(0);
                builder.append_link(&mut header, &path, &target)?;
            }
        }
    }
    builder.into_inner()?.flush()?;
    Ok(())
}
