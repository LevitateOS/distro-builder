//! The login screen, reclogin (`tools/reclogin`): `reclogind` and `reclogin-greeter`.
//!
//! Unlike the static tools (`crate::recipe::tools`), reclogin links C libraries of
//! the system it runs on: libpam (`reclogind`), libinput and libxkbcommon (the
//! greeter). So it is compiled for each OS the way the desktop apps and the display
//! server are (`crate::desktop_apps::compile_in_build_root`): in that OS's apps-build
//! root, with that OS's own Rust toolchain and the development files of those
//! libraries (`desktop.apps_build_packages`), as dynamically linked programs of the
//! OS's C library. Its tree is stored as the prebuilt family `login-screen`
//! (`prebuilt build` / `prebuilt publish login-screen <distro>`). No image carries
//! it: it reaches a system only through the `login-screen` group recipe on
//! LevitateOS and AcornOS (`recipes/login-screen.rhai`) and
//! `login-screen-bloodloss` on BLOODLOSS (`recipes/login-screen-bloodloss.rhai`),
//! which pin the published release of each OS.
//!
//! The source goes in as an offline closure (`tools::prepare_crate_source`): the
//! crate's compile sources and the `dist/` and `assets/` files the recipe lays out
//! for this OS and init (nothing of the other OS or init), a one-member workspace that
//! inherits the root's package fields and workspace dependencies, the root
//! `Cargo.lock` pruned to the crate, every crates.io dependency vendored, and
//! `notice/` (the third-party notice of the two programs, `crate::notices`, with the
//! project's licence files), which the recipe installs under
//! `usr/share/licenses/reclogin/`, so the notice is in the tree and its key. The
//! recipe (`os-recipes/reclogin.rhai`) compiles it with `cargo build --locked
//! --offline` and declares no network, so a compile reads nothing that is not in
//! the key.

use anyhow::{Context, Result};
use distro_contract::Variant;
use std::path::{Path, PathBuf};

/// The crate, relative to the repository.
pub(crate) const CRATE_DIR: &str = "tools/reclogin";
/// The OS recipe that compiles it in the apps-build root and lays out its tree.
pub(crate) const RECIPE: &str = "distro/builder/os-recipes/reclogin.rhai";

/// `prebuilt build login-screen <distro>`: compiles reclogin for `variant` into the
/// local cache, with no download and no ISO; its build root acquires the locks it is
/// made of.
pub(crate) fn build_cache(variant: &Variant) -> Result<()> {
    crate::desktop_apps::refuse_exact_cache_fill(variant)?;
    let tree = if variant.contract.blood_tools {
        assemble_blood_tree(variant)?
    } else {
        let source = prepare_source(&variant.repo_root, variant)?;
        let compiled = compile_tree(variant, source.path())?;
        return crate::prebuilt::store_login_screen(&variant.repo_root, variant, &compiled)
            .map(|_| ());
    };
    let result = crate::prebuilt::store_login_screen(&variant.repo_root, variant, tree.path());
    drop(tree);
    result.map(|_| ())
}

/// The `blood/login` assets, PAM files, guest files, and systemd unit installed
/// when `variant.contract.blood_tools` is true (BLOODLOSS). Reuses
/// `tools/reclogin/dist/` read-only for PAM/systemd/guest files (using the
/// Fedora 45 systemd PAM files `*.levitateos` because `tools/reclogin` is not
/// modified here) and `blood/login/assets/bloodloss/` for brand, page,
/// backgrounds, and fonts.
const BLOOD_LOGIN_ASSETS: &str = "blood/login/assets/bloodloss";
const BLOOD_LOGIN_FILES: &[(&str, &str, u32)] = &[
    // (source relative to repo root, dest relative to tree, mode)
    ("tools/reclogin/dist/pam/reclogin.levitateos", "etc/pam.d/reclogin", 0o644),
    ("tools/reclogin/dist/pam/reclogin-autologin.levitateos", "etc/pam.d/reclogin-autologin", 0o644),
    ("tools/reclogin/dist/pam/reclogin-guest.levitateos", "etc/pam.d/reclogin-guest", 0o644),
    ("tools/reclogin/dist/reclogin.conf", "etc/reclogin.conf", 0o644),
    ("tools/reclogin/dist/sysusers/reclogin.conf", "usr/lib/sysusers.d/reclogin.conf", 0o644),
    ("tools/reclogin/dist/guest/50-reclogin-guest.limits.conf", "etc/security/limits.d/50-reclogin-guest.conf", 0o644),
    ("tools/reclogin/dist/guest/50-reclogin-guest.sshd.conf", "etc/ssh/sshd_config.d/50-reclogin-guest.conf", 0o644),
    ("tools/reclogin/dist/guest/00-reclogin-guest.rules", "usr/share/polkit-1/rules.d/00-reclogin-guest.rules", 0o644),
    ("tools/reclogin/dist/guest/reclogin-guest-notice", "usr/libexec/reclogin/reclogin-guest-notice", 0o755),
    (
        "tools/reclogin/dist/guest/guest-home/.config/autostart/reclogin-guest-notice.desktop",
        "usr/share/reclogin/guest-home/.config/autostart/reclogin-guest-notice.desktop",
        0o644,
    ),
    ("tools/reclogin/dist/systemd/reclogin.service", "usr/lib/systemd/system/reclogin.service", 0o644),
    (
        "tools/reclogin/dist/guest/user@60600.service.d/50-reclogin-guest.conf",
        "usr/lib/systemd/system/user@60600.service.d/50-reclogin-guest.conf",
        0o644,
    ),
    ("LICENSE-MIT", "usr/share/licenses/reclogin/LICENSE-MIT", 0o644),
    ("LICENSE-APACHE", "usr/share/licenses/reclogin/LICENSE-APACHE", 0o644),
];

const BLOOD_LOGIN_BINS: &[&str] = &["reclogind", "reclogin-greeter", "reclogin-page"];

/// Digest of all non-binary inputs of the Blood login-screen tree
/// (`blood/login/assets/bloodloss/` + `BLOOD_LOGIN_FILES`), for `prebuilt::login_screen_key`.
pub(crate) fn blood_assets_digest(repo: &Path) -> Result<String> {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    let assets_digest = crate::prebuilt::dir_digest(&repo.join(BLOOD_LOGIN_ASSETS))?;
    hash.update(format!("assets\0{assets_digest}\n"));
    for (src, dest, mode) in BLOOD_LOGIN_FILES {
        let digest = crate::prebuilt::file_digest(&repo.join(src))?;
        hash.update(format!("file\0{src}\0{dest}\0{mode:o}\0{digest}\n"));
    }
    Ok(crate::prebuilt::hex(&hash.finalize()))
}

fn copy_file_mode(src: &Path, dst: &Path, mode: u32) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(dst.parent().context("destination has a parent")?)?;
    std::fs::copy(src, dst).with_context(|| format!("copying '{}'", src.display()))?;
    std::fs::set_permissions(dst, std::fs::Permissions::from_mode(mode))?;
    Ok(())
}

fn copy_asset_tree(src: &Path, dst: &Path) -> Result<()> {
    for entry in walkdir::WalkDir::new(src).follow_links(false).min_depth(1) {
        let entry = entry?;
        let rel = entry.path().strip_prefix(src)?;
        let target = dst.join(rel);
        let meta = std::fs::symlink_metadata(entry.path())?;
        if meta.is_dir() {
            std::fs::create_dir_all(&target)?;
        } else if meta.is_file() {
            copy_file_mode(entry.path(), &target, 0o644)?;
        }
    }
    Ok(())
}

/// Assembles the BLOODLOSS login-screen tree using the `blood/login` prebuilt
/// binaries, `blood/login/assets/bloodloss/`, and `BLOOD_LOGIN_FILES`.
fn assemble_blood_tree(variant: &Variant) -> Result<tempfile::TempDir> {
    let repo = &variant.repo_root;
    let bins = crate::recipe::tools::compile_blood(repo, "login")
        .context("building blood/login binaries for login-screen")?;
    let tree = tempfile::Builder::new().prefix("blood-login-screen-").tempdir()?;
    for bin in BLOOD_LOGIN_BINS {
        copy_file_mode(&bins.join(bin), &tree.path().join("usr/bin").join(bin), 0o755)?;
    }
    copy_file_mode(
        &bins.join(crate::notices::NOTICE_FILE),
        &tree.path().join("usr/share/licenses/reclogin").join(crate::notices::NOTICE_FILE),
        0o644,
    )?;
    copy_asset_tree(&repo.join(BLOOD_LOGIN_ASSETS), &tree.path().join("usr/share/reclogin"))?;
    for (src, dest, mode) in BLOOD_LOGIN_FILES {
        copy_file_mode(&repo.join(src), &tree.path().join(dest), *mode)?;
    }
    Ok(tree)
}

/// The offline source closure of the crate for `variant` (see the module docs):
/// its compile sources and only the crate files `reclogin.rhai` lays out for
/// this OS and init ([`installed_sources`]).
pub(crate) fn prepare_source(repo: &Path, variant: &Variant) -> Result<tempfile::TempDir> {
    let os_id = &variant.contract.identity.os_id;
    let init = variant.contract.profile.init.as_str();
    // reclogin links the OS's own C library dynamically (that library's licence
    // comes with the OS), but Rust's standard library statically.
    let notice = crate::recipe::tools::NoticeSpec {
        title: "reclogin (reclogind, reclogin-greeter)".into(),
        static_musl: false,
        preface: vec![
            format!(
                "reclogind and reclogin-greeter are compiled with {}'s own Rust toolchain and link its C library dynamically;",
                variant.contract.identity.os_name
            ),
            "the Rust standard library they link is listed below as the project's pinned Rust gives it.".into(),
        ],
        components: Vec::new(),
    };
    crate::recipe::tools::prepare_crate_source(repo, Path::new(CRATE_DIR), &[], &installed_sources(os_id, init), &notice)
}

/// The crate files (relative to `tools/reclogin`) `os-recipes/reclogin.rhai`'s
/// `installed_files()` copies into the tree for `os_id` and `init`: exactly the
/// third column of its rows that are neither a program nor a notice file. Keep the two lists the same: a file this
/// list misses fails the compile ("tools/reclogin has no ..."), a file it keeps
/// that the recipe no longer reads only rebuilds the part.
fn installed_sources(os_id: &str, init: &str) -> Vec<String> {
    let mut files: Vec<String> = [
        format!("dist/pam/reclogin.{os_id}"),
        format!("dist/pam/reclogin-autologin.{os_id}"),
        "dist/reclogin.conf".into(),
        "dist/sysusers/reclogin.conf".into(),
        format!("assets/{os_id}/brand.json"),
        format!("assets/{os_id}/page/page.html"),
        format!("assets/{os_id}/page/page.css"),
        format!("dist/pam/reclogin-guest.{os_id}"),
        "dist/guest/50-reclogin-guest.limits.conf".into(),
        "dist/guest/50-reclogin-guest.sshd.conf".into(),
        "dist/guest/00-reclogin-guest.rules".into(),
        "dist/guest/reclogin-guest-notice".into(),
        "dist/guest/guest-home/.config/autostart/reclogin-guest-notice.desktop".into(),
    ]
    .into();
    // The background pictures brand.json lists, as the recipe's `pictures`.
    let pictures: [&str; 3] = if os_id == "levitateos" {
        ["tree.png", "balloon.png", "greenhouse.png"]
    } else {
        ["sprout.png", "squirrel.png", "window.png"]
    };
    for picture in pictures {
        files.push(format!("assets/{os_id}/backgrounds/{picture}"));
    }
    for font in [
        "Newsreader.ttf",
        "NewsreaderDisplay.ttf",
        "NewsreaderDisplay-Italic.ttf",
        "InstrumentSans.ttf",
        "OFL-Newsreader.txt",
        "OFL-InstrumentSans.txt",
    ] {
        files.push(format!("assets/fonts/{font}"));
    }
    if init == "systemd" {
        files.push("dist/systemd/reclogin.service".into());
        files.push("dist/guest/user@60600.service.d/50-reclogin-guest.conf".into());
    } else {
        files.push("dist/openrc/reclogin".into());
        files.push("dist/openrc/reclogind-run".into());
    }
    files
}

/// The facts the recipe takes per OS: which brand and PAM file (`OS_ID`, the
/// contract's `identity.os_id`, naming `assets/<os_id>/` and `dist/pam/reclogin.<os_id>`)
/// and which init system's service files (`INIT`).
pub(crate) fn defines(variant: &Variant) -> [(&'static str, String); 2] {
    [
        ("OS_ID", variant.contract.identity.os_id.clone()),
        ("INIT", variant.contract.profile.init.as_str().to_string()),
    ]
}

fn compile_tree(variant: &Variant, source: &Path) -> Result<PathBuf> {
    let repo = &variant.repo_root;
    let work = repo.join(".artifacts/work/login-screen").join(&variant.id);
    let defines = defines(variant);
    let defines: Vec<(&str, &str)> = defines.iter().map(|(k, v)| (*k, v.as_str())).collect();
    crate::desktop_apps::compile_in_build_root(variant, &repo.join(RECIPE), &work, &[("source", source)], &defines)
        .with_context(|| format!("compiling the login screen for {} through '{RECIPE}'", variant.id))
}
