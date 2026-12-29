//! The BLOODLOSS Plasma 6 look (`blood/desktop/`), its fontconfig rules, and the
//! `Inter` and `JetBrains Mono` fonts it uses (from `blood/login/assets/bloodloss/fonts/`).
//!
//! Installed only into variants with `blood_tools = true`. The files live under
//! `/usr/share` and `/etc/xdg/fontconfig/conf.d/`; Plasma's default selection is
//! applied by `recipes/plasma.rhai` when `HOST_OS_ID == "bloodloss"`.

use anyhow::{bail, Context, Result};
use distro_contract::Variant;
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

/// Mapping of `(source dir under blood/desktop/, dest prefix in rootfs)`.
const DESKTOP_TREES: &[(&str, &str)] = &[
    ("look-and-feel", "usr/share/plasma/look-and-feel"),
    ("desktoptheme", "usr/share/plasma/desktoptheme"),
    ("plasmoids", "usr/share/plasma/plasmoids"),
    ("shell", "usr/share/plasma/shells"),
    ("color-schemes", "usr/share/color-schemes"),
    ("aurorae", "usr/share/aurorae"),
    ("wallpapers", "usr/share/wallpapers"),
    ("konsole", "usr/share/konsole"),
    ("icons", "usr/share/icons"),
];

/// Fonts and licences copied from `blood/login/assets/bloodloss/fonts/` into
/// `usr/share/fonts/bloodloss/`.
const DESKTOP_FONTS: &[&str] = &[
    "Inter-Regular.ttf",
    "JetBrainsMono.ttf",
    "OFL-Inter.txt",
    "OFL-JetBrainsMono.txt",
];

/// Copies `blood/desktop/` and the desktop font files into `rootfs`, recording
/// their metadata in Recipe's target manifest.
pub(crate) fn add_to_system(variant: &Variant, rootfs: &Path) -> Result<()> {
    if !variant.contract.blood_tools {
        return Ok(());
    }
    let repo = &variant.repo_root;
    let desktop = repo.join("blood/desktop");
    if !desktop.is_dir() {
        bail!(
            "blood/desktop is missing at '{}' (run `git submodule update --init blood`)",
            desktop.display()
        );
    }
    let mut manifest = levitate_recipe::target::load(rootfs)?;
    for (src_name, dest_prefix) in DESKTOP_TREES {
        copy_tree(&desktop.join(src_name), rootfs, dest_prefix, &mut manifest)?;
    }
    copy_file(
        &desktop.join("fontconfig/75-blood.conf"),
        rootfs,
        "etc/xdg/fontconfig/conf.d/75-blood.conf",
        0o644,
        &mut manifest,
    )?;
    let fonts_dir = repo.join("blood/login/assets/bloodloss/fonts");
    for font in DESKTOP_FONTS {
        copy_file(
            &fonts_dir.join(font),
            rootfs,
            &format!("usr/share/fonts/bloodloss/{font}"),
            0o644,
            &mut manifest,
        )?;
    }
    levitate_recipe::target::save(rootfs, &manifest)
}

fn copy_file(
    src: &Path,
    rootfs: &Path,
    rel: &str,
    mode: u32,
    manifest: &mut levitate_recipe::target::Manifest,
) -> Result<()> {
    let dest = rootfs.join(rel);
    fs::create_dir_all(dest.parent().context("destination has a parent")?)?;
    fs::copy(src, &dest).with_context(|| format!("copying '{}'", src.display()))?;
    fs::set_permissions(&dest, fs::Permissions::from_mode(mode))?;
    manifest.entries.insert(
        rel.to_string(),
        levitate_recipe::target::Entry {
            kind: "file".to_string(),
            mode,
            uid: 0,
            gid: 0,
            user: None,
            group: None,
            xattrs: BTreeMap::new(),
            link: None,
            sha256: None,
        },
    );
    Ok(())
}

fn copy_tree(
    src: &Path,
    rootfs: &Path,
    dest_prefix: &str,
    manifest: &mut levitate_recipe::target::Manifest,
) -> Result<()> {
    if !src.is_dir() {
        bail!("blood/desktop lacks expected directory '{}'", src.display());
    }
    for entry in walkdir::WalkDir::new(src)
        .follow_links(false)
        .min_depth(1)
        .into_iter()
        .filter_entry(|entry| {
            let name = entry.file_name().to_string_lossy();
            !name.starts_with('.') && name != "__pycache__"
        })
    {
        let entry = entry?;
        let rel_sub = entry.path().strip_prefix(src)?.to_string_lossy();
        let rel = format!("{dest_prefix}/{rel_sub}");
        let meta = fs::symlink_metadata(entry.path())?;
        let ft = meta.file_type();
        let dest = rootfs.join(&rel);
        if ft.is_dir() {
            fs::create_dir_all(&dest)?;
        } else if ft.is_symlink() {
            fs::create_dir_all(dest.parent().context("symlink has a parent")?)?;
            let target = fs::read_link(entry.path())?;
            let _ = fs::remove_file(&dest);
            std::os::unix::fs::symlink(&target, &dest)?;
            manifest.entries.insert(
                rel,
                levitate_recipe::target::Entry {
                    kind: "symlink".to_string(),
                    mode: 0o777,
                    uid: 0,
                    gid: 0,
                    user: None,
                    group: None,
                    xattrs: BTreeMap::new(),
                    link: Some(target.to_string_lossy().into_owned()),
                    sha256: None,
                },
            );
        } else if ft.is_file() {
            let mode = if meta.permissions().mode() & 0o111 != 0 {
                0o755
            } else {
                0o644
            };
            copy_file(entry.path(), rootfs, &rel, mode, manifest)?;
        } else {
            bail!("unsupported entry '{}' in blood/desktop", entry.path().display());
        }
    }
    Ok(())
}
