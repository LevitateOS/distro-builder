//! The recab app's and the Updater app's programs and polkit policies in every
//! system's base ([`BASE_DESKTOP_APP_FILES`]), on both install modes.
//!
//! The two apps are packages (`crate::own_programs::APPS`), and the installer
//! puts the one that fits the install on a system. The base has these files for
//! the systems that come from 1.3 alone: there they were files of the base, and
//! 1.3's Recipe deletes what a new base does not have. The list of the system's
//! own programs marks them so (`for_1_3`). They go with the first release after
//! 2027-07-01 (docs/own-programs-as-packages.md, section 8).
//!
//! The files come from the same desktop apps' tree as everything else of
//! `tools/gui/`: the prebuilt (local cache, else a download), else compiled in
//! the variant's apps-build root and stored.

use anyhow::{Context, Result};
use distro_contract::{Variant, BASE_DESKTOP_APP_FILES};
use std::fs;
use std::path::{Path, PathBuf};

/// Copies [`BASE_DESKTOP_APP_FILES`] from the desktop apps' tree into the
/// system tree `rootfs`, with the metadata the compiled tree records for them,
/// so `record-base` gives them to the base.
pub(crate) fn add_to_system(variant: &Variant, rootfs: &Path) -> Result<()> {
    let tree = desktop_apps_tree(variant)?;
    let incoming = levitate_recipe::target::load(&tree)?;
    let mut manifest = levitate_recipe::target::load(rootfs)?;
    for file in BASE_DESKTOP_APP_FILES {
        let source = tree.join(file);
        anyhow::ensure!(
            source.is_file(),
            "the desktop apps' tree '{}' lacks /{file}; every system's base carries it \
             (distro/contract BASE_DESKTOP_APP_FILES): build the desktop apps again \
             (cargo xtask prebuilt build desktop-apps {})",
            tree.display(),
            variant.id
        );
        let dest = rootfs.join(file);
        fs::create_dir_all(dest.parent().context("an app file has a parent")?)?;
        fs::copy(&source, &dest).with_context(|| format!("copying /{file} into the {} system", variant.id))?;
        let entry = incoming
            .entries
            .get(*file)
            .cloned()
            .with_context(|| format!("the desktop apps' tree records no metadata for /{file}"))?;
        manifest.entries.insert((*file).to_string(), entry);
    }
    levitate_recipe::target::save(rootfs, &manifest)
}

/// The desktop apps' tree: the prebuilt (local cache or a download), else compiled in
/// the apps-build root and stored in the local cache (in an exact build, used as it is).
fn desktop_apps_tree(variant: &Variant) -> Result<PathBuf> {
    let repo = &variant.repo_root;
    let step = crate::timeline::Step::begin("prebuilt", &format!("desktop-apps {} (base)", variant.id));
    let tree = match crate::prebuilt::lookup_desktop_apps(repo, variant)? {
        Some(tree) => tree,
        None => {
            let work = repo.join(".artifacts/work/desktop-apps").join(&variant.id);
            fs::create_dir_all(&work).with_context(|| format!("creating '{}'", work.display()))?;
            let source = crate::desktop_apps::source_snapshot(repo, &work)?;
            let compiled = crate::desktop_apps::compile_in_build_root(
                variant,
                &repo.join(crate::desktop_apps::recipe_path(variant)),
                &work,
                &[("source", source.path())],
                &[],
            )
            .context("compiling the desktop apps through Recipe for the system's base")?;
            crate::prebuilt::store_desktop_apps(repo, variant, &compiled)?
        }
    };
    step.finish();
    Ok(tree)
}
