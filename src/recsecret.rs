//! The password store, recsecret (`tools/recsecret`): the program and `pam_recsecret.so`.
//!
//! The PAM module is a shared library that the login programs load, so both are compiled
//! like the login screen (`crate::login_screen`): in the OS's own apps-build root, with its
//! Rust toolchain and libpam, from an offline source closure. The tree is the prebuilt
//! family `recsecret`; it reaches a system only through the recipe `recipes/recsecret.rhai`,
//! which pins the published release of each OS.

use anyhow::{Context, Result};
use distro_contract::Variant;
use std::path::{Path, PathBuf};

/// The crate, relative to the repository.
pub(crate) const CRATE_DIR: &str = "tools/recsecret";
/// The crate of its PAM module, compiled from the same source.
const PAM_CRATE_DIR: &str = "tools/recsecret/pam";
/// The OS recipe that compiles both in the apps-build root and lays out the tree.
pub(crate) const RECIPE: &str = "distro/builder/os-recipes/recsecret.rhai";

/// `prebuilt build recsecret <distro>`: compiles recsecret for `variant` into the local cache.
pub(crate) fn build_cache(variant: &Variant) -> Result<()> {
    crate::desktop_apps::refuse_exact_cache_fill(variant)?;
    let source = prepare_source(&variant.repo_root, variant)?;
    let compiled = compile_tree(variant, source.path())?;
    crate::prebuilt::store_recsecret(&variant.repo_root, variant, &compiled).map(|_| ())
}

/// The offline source closure of both crates, with the service files the recipe lays out.
pub(crate) fn prepare_source(repo: &Path, variant: &Variant) -> Result<tempfile::TempDir> {
    let notice = crate::recipe::tools::NoticeSpec {
        title: "recsecret (recsecret, pam_recsecret.so)".into(),
        static_musl: false,
        preface: vec![
            format!(
                "recsecret and pam_recsecret.so are compiled with {}'s own Rust toolchain and link its C library;",
                variant.contract.identity.os_name
            ),
            "the Rust standard library they link is listed below as the project's pinned Rust gives it.".into(),
        ],
        components: Vec::new(),
    };
    let mut files = vec!["dist/org.freedesktop.secrets.service".to_string()];
    if variant.contract.profile.init.as_str() == "systemd" {
        files.push("dist/recsecret.service".into());
    }
    crate::recipe::tools::prepare_crate_source(repo, Path::new(CRATE_DIR), &[PAM_CRATE_DIR], &files, &notice)
}

/// The facts the recipe takes per OS: its C library and its init system.
pub(crate) fn defines(variant: &Variant) -> [(&'static str, String); 2] {
    [
        ("LIBC", variant.contract.profile.libc.as_str().to_string()),
        ("INIT", variant.contract.profile.init.as_str().to_string()),
    ]
}

fn compile_tree(variant: &Variant, source: &Path) -> Result<PathBuf> {
    let repo = &variant.repo_root;
    let work = repo.join(".artifacts/work/recsecret").join(&variant.id);
    let defines = defines(variant);
    let defines: Vec<(&str, &str)> = defines.iter().map(|(k, v)| (*k, v.as_str())).collect();
    crate::desktop_apps::compile_in_build_root(variant, &repo.join(RECIPE), &work, &[("source", source)], &defines)
        .with_context(|| format!("compiling recsecret for {} through '{RECIPE}'", variant.id))
}
