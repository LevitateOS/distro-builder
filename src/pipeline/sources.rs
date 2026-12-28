//! The sources a system rootfs is built from, as one digest: the checkout's
//! builder (its recipes and locks), contract, profile, variant, TUI and GUI
//! apps, the recipes repository, the release public keys and the rootfs tools' crates, the five
//! Ginux tools the system ships, and the declared behaviour versions of the
//! Recipe and Ginux that run every recipe step. The digest
//! is one input of the system part's key (`crate::parts`), and the system part
//! records it as `system-sources.sha256`, which the release manifest carries
//! as its provenance and every release directory keeps.

use anyhow::{Context, Result};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::pipeline::live_tools::{ToolLayer, LIVE_TOOLS};
use crate::process::Cmd;

/// The file in a system part's, release run's or prepared product's directory
/// that holds the digest of the sources its rootfs was built from.
pub const SOURCES_FILE: &str = "system-sources.sha256";

/// The digest of the sources `distro_id`'s system rootfs is built from, as the
/// checkout has them now: every file git lists (tracked, or new and not
/// ignored, as the tools' source closures take them) under each source, with
/// its path and content; the five Ginux tools the checkout builds (the CLI,
/// helper, image tool, runtime and allocator), by content, because the system
/// ships them (`usr/libexec/recipe/ginux`, `usr/libexec/ginux/*`, put there by
/// `install-tools.rhai` for Recipe); and the declared behaviour versions of
/// the Recipe and Ginux that execute the recipes
/// (`levitate_recipe::identity`), not their bytes. A changed Ginux tool still
/// builds the system part again, but Recipe reuses the saved state of every
/// step whose inputs did not change, so only the steps that take the tools
/// as an input run again. The exact tools' bytes are added to the part key in
/// exact mode only (`crate::parts`).
pub fn system_sources_digest(repo: &Path, distro_id: &str) -> Result<String> {
    let repo = repo.canonicalize()?;
    let mut roots: BTreeSet<PathBuf> = [
        "distro/builder",
        "distro/contract",
        "distro/profile",
        "tools/tui",
        "tools/gui",
        "recipes",
    ]
    .iter()
    .map(PathBuf::from)
    .collect();
    roots.insert(PathBuf::from("distro/variants").join(distro_id));
    // The release public keys every system carries (with recupdate's tree).
    if repo.join(crate::recipe::tools::RELEASE_KEYS_DIR).is_dir() {
        roots.insert(PathBuf::from(crate::recipe::tools::RELEASE_KEYS_DIR));
    }
    let variant = distro_contract::load(&repo, distro_id)?;
    for tool in LIVE_TOOLS
        .iter()
        .filter(|tool| tool.layer == ToolLayer::Rootfs && tool.carried_by(&variant))
    {
        roots.extend(crate::recipe::tools::tool_crate_dirs(&repo, tool.package)?);
    }
    let mut hasher = Sha256::new();
    // Shipped content: the system carries these Ginux tools for its own Recipe.
    hasher.update(b"shipped ginux tools\0");
    for (name, path) in crate::recipe::ginux::tools(&repo)?.files() {
        hasher.update(name.as_bytes());
        hasher.update([0]);
        hasher.update(fs::read(path).with_context(|| format!("reading '{}'", path.display()))?);
        hasher.update([0]);
    }
    // What executes the recipe steps, by declared behaviour.
    hasher.update(b"recipe execution behaviour\0");
    hasher.update(levitate_recipe::identity::declared().as_bytes());
    hasher.update([0]);
    // This pinned image layout ships with Recipe in the installed system; its
    // reference names it by manifest digest, which the import verifies.
    hasher.update(b"recipe runtime image\0");
    hasher.update(crate::recipe::compiler_image_reference(&repo)?.as_bytes());
    hasher.update([0]);
    // So does the minimal image.
    hasher.update(b"recipe minimal runtime image\0");
    hasher.update(crate::recipe::minimal_image_reference(&repo)?.as_bytes());
    hasher.update([0]);
    // The workspace's manifest and locks pick the tools' and TUI's dependencies.
    for file in ["Cargo.toml", "Cargo.lock", "package.json", "bun.lock"] {
        hash_file(&mut hasher, &repo, Path::new(file))?;
    }
    hash_roots(&mut hasher, &repo, &roots)?;
    Ok(format!("{:x}", hasher.finalize()))
}

/// The digest of every file git lists under each of `roots` (paths relative
/// to the repository), with its path and content, as `system_sources_digest`
/// takes them.
pub(crate) fn roots_digest(repo: &Path, roots: &BTreeSet<PathBuf>) -> Result<String> {
    let repo = repo.canonicalize()?;
    let mut hasher = Sha256::new();
    hash_roots(&mut hasher, &repo, roots)?;
    Ok(format!("{:x}", hasher.finalize()))
}

fn hash_roots(hasher: &mut Sha256, repo: &Path, roots: &BTreeSet<PathBuf>) -> Result<()> {
    for root in roots {
        let path = repo.join(root);
        if path.is_file() || path.is_symlink() {
            // A single file: list it from the checkout that holds it (it may
            // live inside a submodule), then hash it under its repository path.
            let mut checkout = path.parent().map(Path::to_path_buf).unwrap_or_else(|| repo.to_path_buf());
            while !checkout.join(".git").exists() && checkout != repo {
                match checkout.parent() {
                    Some(parent) => checkout = parent.to_path_buf(),
                    None => break,
                }
            }
            if !checkout.join(".git").exists() {
                hash_file(hasher, repo, root)?;
                continue;
            }
            let relative = path.strip_prefix(&checkout).unwrap_or(&path);
            let listing = Cmd::new("git")
                .arg("-C")
                .arg(&checkout)
                .args(["ls-files", "-z", "--cached", "--others", "--exclude-standard", "--"])
                .arg(relative)
                .error_msg(format!("listing the files of '{}' (it must be in a git checkout)", root.display()))
                .run()?;
            if !listing.stdout.is_empty() {
                hash_file(hasher, repo, root)?;
            }
            continue;
        }
        // A directory (including a submodule): list from inside it so its own
        // files are hashed, not just the superproject's gitlink.
        let listing = Cmd::new("git")
            .arg("-C")
            .arg(&path)
            .args(["ls-files", "-z", "--cached", "--others", "--exclude-standard"])
            .error_msg(format!("listing the files of '{}' (it must be in a git checkout)", root.display()))
            .run()?;
        let mut names: Vec<&str> = listing.stdout.split('\0').filter(|name| !name.is_empty()).collect();
        names.sort_unstable();
        for name in names {
            hash_file(hasher, repo, &root.join(name))?;
        }
    }
    Ok(())
}

/// `relative`'s path and content (a link's target) into `hasher`; a tracked
/// file deleted in the working tree is skipped, as the source closures skip it.
fn hash_file(hasher: &mut Sha256, repo: &Path, relative: &Path) -> Result<()> {
    let path = repo.join(relative);
    let metadata = match fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error).with_context(|| format!("reading '{}'", path.display())),
    };
    hasher.update(relative.to_string_lossy().as_bytes());
    hasher.update([0]);
    if metadata.file_type().is_symlink() {
        hasher.update(b"link:");
        hasher.update(fs::read_link(&path)?.to_string_lossy().as_bytes());
    } else if metadata.is_file() {
        hasher.update(fs::read(&path).with_context(|| format!("reading '{}'", path.display()))?);
    }
    // A directory listed by git is a submodule's gitlink; its own files are
    // listed under its own root where it is a source.
    hasher.update([0]);
    Ok(())
}

/// The digest recorded in `dir` (a system part's, release run's or prepared
/// product's directory), if any.
pub fn recorded(dir: &Path) -> Option<String> {
    fs::read_to_string(dir.join(SOURCES_FILE)).ok().map(|text| text.trim().to_string())
}

/// Records `digest` in `dir`.
pub fn record(dir: &Path, digest: &str) -> Result<()> {
    let path = dir.join(SOURCES_FILE);
    fs::write(&path, format!("{digest}\n")).with_context(|| format!("writing {}", path.display()))
}
