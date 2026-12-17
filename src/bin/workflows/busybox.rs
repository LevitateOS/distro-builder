//! Build busybox-static as root through Recipe in Ginux, and hand the work
//! files back to the invoking user (the test harness compares and removes them).

use anyhow::{Context, Result};
use std::path::Path;

pub(crate) fn build_cmd(
    repo: &Path,
    tree: &Path,
    work: &Path,
    output: &Path,
    cache: Option<&Path>,
    log: Option<&Path>,
) -> Result<()> {
    if let Some(parent) = output.parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    let built = distro_builder::release::busybox_build(repo, tree, work, cache, log)?;
    std::fs::copy(&built, output)
        .with_context(|| format!("copying {} to {}", built.display(), output.display()))?;
    hand_back(&[Some(work), Some(output), log, cache])?;
    Ok(())
}

fn hand_back(paths: &[Option<&Path>]) -> Result<()> {
    use std::os::unix::fs::lchown;

    if unsafe { libc::geteuid() } != 0 {
        return Ok(());
    }
    let id = |name: &str| std::env::var(name).ok().and_then(|v| v.parse::<u32>().ok());
    let (Some(uid), Some(gid)) = (id("SUDO_UID"), id("SUDO_GID")) else {
        return Ok(());
    };
    for path in paths.iter().flatten() {
        if std::fs::symlink_metadata(path).is_err() {
            continue;
        }
        if path.is_dir() {
            for entry in walkdir::WalkDir::new(path) {
                let entry = entry.with_context(|| format!("walking {}", path.display()))?;
                lchown(entry.path(), Some(uid), Some(gid))
                    .with_context(|| format!("handing {} back to uid {uid}", entry.path().display()))?;
            }
        } else {
            lchown(path, Some(uid), Some(gid))
                .with_context(|| format!("handing {} back to uid {uid}", path.display()))?;
        }
    }
    Ok(())
}
