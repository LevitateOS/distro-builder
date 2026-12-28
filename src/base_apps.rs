//! The recab app's and the Updater app's programs and polkit policies in every
//! system's base ([`BASE_DESKTOP_APP_FILES`]), on both install modes.
//!
//! The base is the one thing every update replaces as a whole
//! (`recipe --system apply-release`), so a file in it changes with every
//! release. The Recab app and the Updater are therefore in the base of every
//! system, the way recab itself is (a rootfs tool,
//! `pipeline::live_tools`). What decides which app a person sees is the
//! launcher and the icon: recsetup's boot step of each install mode copies only
//! that mode's tree from the release medium (`desktop_apps::install_mode_only`),
//! so an A/B system shows the Recab app and a mutable system the Updater.
//!
//! The files come from the same desktop apps' tree as everything else of
//! `tools/gui/`: the prebuilt (local cache, else a download), else compiled in
//! the variant's apps-build root and stored, as `desktop_apps` does for the
//! release medium.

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
                &repo.join("distro/builder/os-recipes/desktop-apps.rhai"),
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
