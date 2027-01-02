//! What makes an image updatable, and the files a release build writes next
//! to its ISO (docs/release-engineering.md, sections 2, 3, 8 and 10).
//!
//! In the system part (every image):
//!
//! - [`add_release_recipes`]: the release's recipes ([`group_recipes`]: this
//!   OS's package groups of any kind, its other `system` and `library`
//!   recipes, and their dependencies) as base files at [`RELEASE_RECIPES`];
//!   they change only with a release, and the installed Recipe reads them
//!   there as the release's; each recipe's pins file (`NAME.pins`) and the
//!   modules it imports go beside it. The recipes of the system's own programs
//!   come after them (`crate::own_programs`);
//! - [`record_base`]: Recipe's `record-base` on the finished tree, its very
//!   last change before the EROFS image: the receipt entry `base` and
//!   `usr/lib/levitate/release.json`. That file cannot name the digests of
//!   archives made from the tree it is in, so it is the release's identity
//!   alone (`schema`, `os`, `version`, `serial`, `date`, `notes`), which is all
//!   `record-base` and the installed system read.
//!
//! In a `release` product's run directory, beside the ISO ([`write`]):
//!
//! - `base.tar.zst`: the system tree as the image holds it, written by the
//!   same tar writer as the EROFS image (`levitate_recipe::target::write_tar`:
//!   the tree's target metadata, numeric owners, a member for every
//!   directory, extended attributes as pax `SCHILY.xattr.*` records, names in
//!   sorted order, every mtime 0), which is the format Recipe's
//!   `src/release.rs` reads;
//! - `boot.tar.zst`: exactly `vmlinuz` and `initramfs.img` (the installed
//!   initramfs), the two regular files `recab update` and `recupdate apply`
//!   take;
//! - `recipes.tar.zst`: the same group recipes and pins files as
//!   [`RELEASE_RECIPES`] (taken from the tree, so they are the same bytes),
//!   flat at its top level;
//! - `parts-<category>.tar.zst`, one per `[[desktop.categories]]` of the
//!   variant: the package-cache files that category's recipes pin, which the
//!   ISO does not carry (docs/release-engineering.md, section 11). The overlay
//!   part writes them (`default_set::write_medium`) and the combiner links
//!   them here; this module only names them in the manifest;
//! - `SOURCES.txt`: the written offer and the source of every package and
//!   component of the release ([`crate::source_offer`]); the manifest's
//!   `sources` names it like an archive;
//! - `release.json`: the unsigned manifest (schema 1) with the archives'
//!   `url`, `sha256` and `size` left empty, and in `parts` one
//!   `{name, category, url, sha256, size}` per category (`name` is the file's
//!   name without `.tar.zst`), and the `source` block ([`source_facts`]: the
//!   superproject commit, every submodule's commit and whether anything was
//!   changed); `cargo xtask release publish` fills them, signs it and
//!   publishes.
//!
//! A release is built from committed source: [`begin`] reads the source facts
//! when the release build starts and refuses a changed tree unless
//! `--allow-dirty` was given ([`select_allow_dirty`]), and [`write`] reads
//! them again and refuses when they differ (another session changed the tree
//! during the build).

use anyhow::{bail, ensure, Context, Result};
use distro_contract::Variant;
// Where every image keeps its release's group recipes (relative to its root),
// and the folder Recipe 1.0 reads them from, which stays empty: that Recipe
// then updates the base alone, and the new one the groups.
use levitate_recipe::sources::{RELEASE_RECIPES, RELEASE_RECIPES_1_0};
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The unsigned update manifest beside the ISO.
pub(crate) const MANIFEST: &str = "release.json";
const BASE_ARCHIVE: &str = "base.tar.zst";
const BOOT_ARCHIVE: &str = "boot.tar.zst";
const RECIPES_ARCHIVE: &str = "recipes.tar.zst";
/// One mtime for every member of the small archives, as `write_tar` uses.
const MTIME: u64 = 0;

static ALLOW_DIRTY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static START: std::sync::OnceLock<Source> = std::sync::OnceLock::new();

/// Lets this release build go on from a changed tree (`--allow-dirty`); the manifest then
/// records `"dirty": true`.
pub fn select_allow_dirty() {
    ALLOW_DIRTY.store(true, std::sync::atomic::Ordering::SeqCst);
}

fn allow_dirty() -> bool {
    ALLOW_DIRTY.load(std::sync::atomic::Ordering::SeqCst)
}

/// The source a release is built from, as the manifest's `source` block records it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Source {
    pub commit: String,
    pub dirty: bool,
    /// Submodule path to its checked-out commit.
    pub submodules: std::collections::BTreeMap<String, String>,
    /// What makes the tree dirty, for messages.
    pub changes: Vec<String>,
}

impl Source {
    fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "commit": self.commit,
            "dirty": self.dirty,
            "submodules": self.submodules,
        })
    }
}

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .context("running git")?;
    ensure!(
        output.status.success(),
        "git {} in {} failed: {}",
        args.join(" "),
        dir.display(),
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(String::from_utf8_lossy(&output.stdout).trim_end().to_string())
}

/// The superproject's `HEAD`, every submodule's commit (`git submodule status --recursive`)
/// and whether the tree is dirty: uncommitted changes or untracked files (ignored ones aside) in
/// the superproject or any submodule, or a submodule checked out at another commit than the one
/// `HEAD` records.
pub fn source_facts(repo: &Path) -> Result<Source> {
    let commit = git(repo, &["rev-parse", "HEAD"])?;
    let mut changes = Vec::new();
    // `dirty` leaves the inside of the submodules to the loop below, and still lists a submodule
    // pointer that differs from `HEAD`.
    let status = git(repo, &["status", "--porcelain", "--untracked-files=normal", "--ignore-submodules=dirty"])?;
    if !status.trim().is_empty() {
        changes.push(format!(
            "uncommitted changes in the superproject: {}",
            status.lines().map(|l| l.get(3..).unwrap_or(l)).collect::<Vec<_>>().join(", ")
        ));
    }
    let mut submodules = std::collections::BTreeMap::new();
    for line in git(repo, &["submodule", "status", "--recursive"])?.lines() {
        let Some(flag) = line.chars().next() else { continue };
        let mut words = line[flag.len_utf8()..].split_whitespace();
        let (Some(sha), Some(path)) = (words.next(), words.next()) else { continue };
        submodules.insert(path.to_string(), sha.to_string());
        match flag {
            '+' => changes.push(format!("{path} is checked out at {sha}, not the commit the superproject records")),
            'U' => changes.push(format!("{path} has merge conflicts")),
            '-' => continue, // not checked out: none of its files are used
            _ => {}
        }
        let sub = git(&repo.join(path), &["status", "--porcelain", "--untracked-files=normal"])?;
        if !sub.trim().is_empty() {
            changes.push(format!("uncommitted changes in {path}"));
        }
    }
    Ok(Source {
        commit,
        dirty: !changes.is_empty(),
        submodules,
        changes,
    })
}

fn dirty_refusal(source: &Source) -> anyhow::Error {
    anyhow::anyhow!(
        "the release would be built from a changed tree ({}); a release names its source by commit, \
         so commit (and push) first and build from a clean worktree, which nobody else changes \
         during the build. To build anyway, pass --allow-dirty: the manifest then says \"dirty\": true",
        source.changes.join("; ")
    )
}

/// Read the source facts as the release build starts: a dirty tree is refused here, before
/// hours of building, unless `--allow-dirty`. [`write`] compares them with the facts at the end.
pub fn begin(repo: &Path) -> Result<()> {
    let source = source_facts(repo).context("reading the source facts of the release")?;
    if source.dirty {
        if !allow_dirty() {
            return Err(dirty_refusal(&source));
        }
        crate::tprintln!(
            "[release] building from a changed tree because of --allow-dirty ({}); the manifest says \"dirty\": true",
            source.changes.join("; ")
        );
    }
    let _ = START.set(source);
    Ok(())
}

fn recipes_dir(variant: &Variant) -> PathBuf {
    variant.repo_root.join("recipes")
}

/// The names of the release's recipes for `variant`, sorted: of the
/// `recipes/*.rhai` for this OS (`ABOUT.systems` names the variant's
/// os-release `ID`, and `ABOUT.libc`, when given, its C library), every
/// package group (a `PACKAGES` map with this C library's key: pinned by
/// `cargo xtask base groups` against the same package snapshot as the base,
/// whatever its `kind`) and every recipe of `kind` `system` or `library`
/// without `PACKAGES`; then the runtime dependency closure (`deps`) of all of
/// them. All of it is read by the engine (`needs::declaration`).
pub(crate) fn group_recipes(variant: &Variant) -> Result<Vec<String>> {
    use levitate_recipe::declarations::Packages;
    let dir = recipes_dir(variant);
    let os = &variant.contract.identity.os_id;
    let libc = match variant.contract.profile.libc {
        distro_contract::profile::Libc::Glibc => "glibc",
        distro_contract::profile::Libc::Musl => "musl",
    };
    let mut pending = Vec::new();
    for entry in fs::read_dir(&dir).with_context(|| format!("reading {}", dir.display()))? {
        let path = entry?.path();
        if path.extension().is_none_or(|e| e != "rhai") {
            continue;
        }
        // A module (`os-facts.rhai`, `look.rhai`) is imported by recipes and
        // is no recipe: the engine's own rule (the one `recipe index` uses).
        if !path.is_file() || levitate_recipe::catalog::is_module(&path) {
            continue;
        }
        let declaration = levitate_recipe::needs::declaration(&path, Some(&dir))
            .with_context(|| format!("reading {}", path.display()))?;
        let declared = &declaration.declared;
        let about = declared.about.clone().unwrap_or_default();
        let listed = |key: &str, value: &str| about[key].as_array().is_some_and(|l| l.iter().any(|s| s.as_str() == Some(value)));
        if !listed("systems", os) || (about["libc"].is_array() && !listed("libc", libc)) {
            continue;
        }
        let wanted = match &declared.packages {
            Some(Packages::ByLibc { keys, .. }) => keys.contains(libc),
            Some(Packages::Any(_)) => false,
            None => matches!(about["kind"].as_str(), Some("system" | "library")),
        };
        if wanted {
            pending.push(path);
        }
    }
    ensure!(!pending.is_empty(), "no recipe in {} is a system group of {os}", dir.display());
    // The runtime dependency closure, by the engine's reading of `deps`.
    let mut names = std::collections::BTreeSet::new();
    while let Some(path) = pending.pop() {
        let name = path
            .file_stem()
            .and_then(|n| n.to_str())
            .with_context(|| format!("{} has no UTF-8 name", path.display()))?
            .to_owned();
        if !names.insert(name) {
            continue;
        }
        let declaration = levitate_recipe::needs::declaration(&path, Some(&dir))
            .with_context(|| format!("reading {}", path.display()))?;
        pending.extend(declaration.dependencies.iter().filter(|d| !d.build_only).map(|d| d.recipe.clone()));
    }
    Ok(names.into_iter().collect())
}

/// Every file of `recipes/` that the recipe `name` is compiled from, by the
/// engine's own reading: the recipe, the base it extends, its pins file and
/// the modules it imports (`os-facts.rhai`, `look.rhai`), canonical paths.
pub(crate) fn recipe_files(variant: &Variant, name: &str) -> Result<Vec<PathBuf>> {
    let dir = recipes_dir(variant);
    let recipe = dir.join(format!("{name}.rhai"));
    let declaration = levitate_recipe::needs::declaration(&recipe, Some(&dir))
        .with_context(|| format!("reading recipes/{name}.rhai"))?;
    let mut files: Vec<PathBuf> = declaration.source_digests.keys().cloned().collect();
    files.extend(declaration.declared.modules.iter().cloned());
    let folder = dir.canonicalize().with_context(|| format!("resolving {}", dir.display()))?;
    for file in &files {
        ensure!(
            file.parent() == Some(folder.as_path()),
            "recipes/{name}.rhai is compiled from {}, which is not in {}",
            file.display(),
            dir.display()
        );
    }
    files.sort();
    files.dedup();
    Ok(files)
}

/// Puts the release's group recipes into the system tree `rootfs` at
/// [`RELEASE_RECIPES`] (directory 0755, files 0644, owned by root), and the
/// empty [`RELEASE_RECIPES_1_0`], before `record-base`, so they are paths of
/// the entry `base`.
pub(crate) fn add_release_recipes(variant: &Variant, rootfs: &Path) -> Result<()> {
    let names = group_recipes(variant)?;
    let dest = rootfs.join(RELEASE_RECIPES);
    for folder in [&dest, &rootfs.join(RELEASE_RECIPES_1_0)] {
        if fs::symlink_metadata(folder).is_ok() {
            fs::remove_dir_all(folder)
                .with_context(|| format!("removing {}", folder.display()))?;
        }
        fs::create_dir_all(folder).with_context(|| format!("creating {}", folder.display()))?;
        fs::set_permissions(folder, fs::Permissions::from_mode(0o755))?;
        chown_root(folder)?;
    }
    let mut copied = std::collections::BTreeSet::new();
    for name in &names {
        for source in recipe_files(variant, name)? {
            let file_name = source
                .file_name()
                .and_then(|n| n.to_str())
                .with_context(|| format!("{} has no file name", source.display()))?
                .to_owned();
            if !copied.insert(file_name.clone()) {
                continue;
            }
            let file = dest.join(&file_name);
            fs::copy(&source, &file)
                .with_context(|| format!("copying recipes/{file_name} into {}", dest.display()))?;
            fs::set_permissions(&file, fs::Permissions::from_mode(0o644))?;
            chown_root(&file)?;
        }
    }
    crate::tprintln!(
        "[release] {} group recipes of {} in /{RELEASE_RECIPES}",
        names.len(),
        variant.contract.identity.os_id
    );
    Ok(())
}

/// Writes the base file `path` of a system tree: `bytes`, 0644, owned by root.
pub(crate) fn write_base_file(path: &Path, bytes: &[u8]) -> Result<()> {
    fs::write(path, bytes).with_context(|| format!("writing {}", path.display()))?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o644))?;
    chown_root(path)
}

fn chown_root(path: &Path) -> Result<()> {
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } == 0 {
        std::os::unix::fs::lchown(path, Some(0), Some(0))
            .with_context(|| format!("giving {} to root", path.display()))?;
    }
    Ok(())
}

/// The release's identity as the image records it (and `record-base` reads).
fn identity(variant: &Variant) -> serde_json::Value {
    let identity = &variant.contract.identity;
    serde_json::json!({
        "schema": 1,
        "os": identity.os_id,
        "version": identity.os_version,
        "serial": identity.release_serial,
        "date": today(),
        "notes": identity.release_notes,
    })
}

fn today() -> String {
    distro_contract::runs::now_rfc3339()[..10].to_string()
}

/// Recipe's `record-base` on the finished tree `rootfs` (the same function
/// `recipe --system --root TREE record-base --release FILE` runs): the entry
/// `base` in the tree's receipt and its `usr/lib/levitate/release.json`. The
/// very last change to the tree; the EROFS image is made right after.
pub(crate) fn record_base(variant: &Variant, rootfs: &Path) -> Result<()> {
    let manifest = tempfile::Builder::new().prefix("release-identity-").suffix(".json").tempfile()?;
    let mut text = serde_json::to_string_pretty(&identity(variant))?;
    text.push('\n');
    fs::write(manifest.path(), text)?;
    let recorded = levitate_recipe::release::record_base(rootfs, manifest.path())
        .with_context(|| format!("recording the base of {}", rootfs.display()))?;
    crate::tprintln!(
        "[release] recorded the base: {} paths, release {} (serial {})",
        recorded.files,
        recorded.version,
        recorded.serial
    );
    Ok(())
}

/// Writes the update release next to the ISO in `dir`: the three archives
/// and the unsigned `release.json`. `rootfs` is the system part's tree (only
/// read), `kernel` and `initramfs` the installed system's kernel and initramfs
/// the ISO carries.
pub(crate) fn write(variant: &Variant, rootfs: &Path, kernel: &Path, initramfs: &Path, dir: &Path) -> Result<()> {
    let id = &variant.contract.identity;
    let installed: serde_json::Value = serde_json::from_slice(
        &fs::read(rootfs.join(levitate_recipe::release::INSTALLED))
            .context("the system tree records no release; its part predates record-base")?,
    )?;
    ensure!(
        installed["serial"].as_u64() == Some(id.release_serial)
            && installed["version"].as_str() == Some(id.os_version.as_str())
            && installed["notes"].as_str() == Some(id.release_notes.as_str()),
        "the system tree records release {} (serial {}), the variant names {} (serial {})",
        installed["version"],
        installed["serial"],
        id.os_version,
        id.release_serial
    );

    let base_dest = dir.join(BASE_ARCHIVE);
    let base_cache_key = base_archive_cache_key(rootfs)?;
    let base_cache_dir = variant.repo_root.join(".artifacts/cache/base-archives");
    let cached_base = base_cache_key
        .as_ref()
        .map(|key| base_cache_dir.join(format!("{key}.tar.zst")));
    let cached_split = base_cache_key
        .as_ref()
        .map(|key| base_cache_dir.join(format!("{key}.split.json")));
    let mut base_split: Option<serde_json::Value> = None;
    if let Some(cached) = cached_base.as_ref().filter(|p| p.is_file()) {
        crate::tprintln!("[release] reusing cached {BASE_ARCHIVE}");
        if base_dest.exists() {
            let _ = fs::remove_file(&base_dest);
        }
        if fs::hard_link(cached, &base_dest).is_err() {
            fs::copy(cached, &base_dest).with_context(|| {
                format!(
                    "copying cached {} to {}",
                    cached.display(),
                    base_dest.display()
                )
            })?;
        }
        if let Some(split_path) = cached_split.as_ref().filter(|p| p.is_file()) {
            base_split = fs::read_to_string(split_path)
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok());
        }
    } else {
        let compiler_rel = levitate_recipe::runtime::IMAGE_LAYOUT.trim_start_matches('/');
        crate::tprintln!("[release] writing {BASE_ARCHIVE} (two-frame base tree, zstd -19)");
        base_split = compress_base_split(&base_dest, rootfs, compiler_rel)?;
        if let Some(cached) = &cached_base {
            if fs::create_dir_all(&base_cache_dir).is_ok() {
                let tmp = base_cache_dir.join(format!(".tmp-{}.tar.zst", std::process::id()));
                let _ = fs::remove_file(&tmp);
                if fs::hard_link(&base_dest, &tmp).is_ok() || fs::copy(&base_dest, &tmp).is_ok() {
                    let _ = fs::rename(&tmp, cached);
                    let _ = fs::remove_file(&tmp);
                }
                if let (Some(split), Some(split_path)) = (&base_split, &cached_split) {
                    let _ = distro_contract::runs::write_atomic(
                        split_path,
                        serde_json::to_string_pretty(split)?.as_bytes(),
                    );
                }
            }
        }
    }

    crate::tprintln!("[release] writing {BOOT_ARCHIVE}");
    compress_into(&dir.join(BOOT_ARCHIVE), |out| {
        let mut tar = tar::Builder::new(out);
        for (name, file) in [("vmlinuz", kernel), ("initramfs.img", initramfs)] {
            append_file(&mut tar, name, file)?;
        }
        tar.finish()?;
        Ok(())
    })?;

    crate::tprintln!("[release] writing {RECIPES_ARCHIVE}");
    let recipes = rootfs.join(RELEASE_RECIPES);
    let mut names: Vec<String> = fs::read_dir(&recipes)
        .with_context(|| format!("reading {}", recipes.display()))?
        .map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()))
        .collect::<Result<_>>()?;
    names.sort();
    ensure!(!names.is_empty(), "{} holds no recipe", recipes.display());
    compress_into(&dir.join(RECIPES_ARCHIVE), |out| {
        let mut tar = tar::Builder::new(out);
        for name in &names {
            append_file(&mut tar, name, &recipes.join(name))?;
        }
        tar.finish()?;
        Ok(())
    })?;

    // The parts the overlay part wrote, one per category, and no other.
    let mut parts = Vec::new();
    for category in &variant.contract.desktop.categories {
        let name = crate::default_set::part_name(&category.name);
        let file = dir.join(format!("{name}.tar.zst"));
        ensure!(
            file.is_file(),
            "{} is missing: the release's overlay part writes one parts-<category>.tar.zst per category; \
             build the release again (`cargo xtask build release {}`)",
            file.display(),
            variant.id
        );
        parts.push(serde_json::json!({ "name": name, "category": category.name, "url": "", "sha256": "", "size": 0 }));
    }
    for entry in fs::read_dir(dir).with_context(|| format!("listing {}", dir.display()))? {
        let entry = entry?.file_name().to_string_lossy().into_owned();
        if let Some(name) = entry.strip_suffix(".tar.zst").filter(|n| n.starts_with("parts-")) {
            ensure!(
                parts.iter().any(|p| p["name"] == name),
                "{} is no part of a category in distro/variants/{}/distro.toml; remove it from {}",
                entry,
                variant.id,
                dir.display()
            );
        }
    }

    crate::source_offer::write(variant, dir).context("writing the source list")?;

    let source = source_facts(&variant.repo_root).context("reading the source facts of the release")?;
    if let Some(start) = START.get() {
        if *start != source {
            let mut what = Vec::new();
            if start.commit != source.commit {
                what.push(format!("the superproject moved from {} to {}", start.commit, source.commit));
            }
            for (path, sha) in &source.submodules {
                if start.submodules.get(path) != Some(sha) {
                    what.push(format!("{path} is now at {sha}"));
                }
            }
            if start.changes != source.changes {
                what.push(format!("changes now: {}", if source.changes.is_empty() { "none".into() } else { source.changes.join("; ") }));
            }
            bail!(
                "the source changed during the build ({}); build again from a tree nobody else is changing",
                what.join("; ")
            );
        }
    }
    if source.dirty && !allow_dirty() {
        return Err(dirty_refusal(&source));
    }

    let empty = || serde_json::json!({ "url": "", "sha256": "", "size": 0 });
    // The image's own record, so the manifest names the same release (and
    // date) as the base it carries, also when the system part was reused.
    let mut manifest = installed.clone();
    let object = manifest.as_object_mut().context("the image's release record is an object")?;
    let mut base_entry = empty();
    if let Some(split) = base_split {
        if let Some(obj) = base_entry.as_object_mut() {
            if let Some(prefix) = split.get("prefix").cloned() {
                obj.insert("prefix".into(), prefix);
            }
            if let Some(tail) = split.get("tail").cloned() {
                obj.insert("tail".into(), tail);
            }
        }
    }
    object.insert("base".into(), base_entry);
    object.insert("boot".into(), empty());
    object.insert("iso".into(), empty());
    object.insert("sources".into(), empty());
    object.insert("parts".into(), serde_json::Value::Array(parts));
    object.insert(
        "recipes".into(),
        serde_json::json!({ "url": "", "sha256": "", "size": 0, "revision": recipes_revision(variant)? }),
    );
    object.insert("source".into(), source.to_json());
    let mut text = serde_json::to_string_pretty(&manifest)?;
    text.push('\n');
    distro_contract::runs::write_atomic(&dir.join(MANIFEST), text.as_bytes())?;
    crate::tprintln!(
        "[release] wrote the unsigned {MANIFEST} ({} {}, serial {}); publish with `cargo xtask release publish {}`",
        id.os_id,
        id.os_version,
        id.release_serial,
        variant.id
    );
    Ok(())
}

/// One regular member `name` (mode 0644, root, mtime 0) with `file`'s bytes.
pub(crate) fn append_file<W: Write>(tar: &mut tar::Builder<W>, name: &str, file: &Path) -> Result<()> {
    let mut input = levitate_recipe::fsx::open_regular(file)
        .with_context(|| format!("opening {}", file.display()))?;
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Regular);
    header.set_mode(0o644);
    header.set_uid(0);
    header.set_gid(0);
    header.set_mtime(MTIME);
    header.set_size(input.metadata()?.len());
    tar.append_data(&mut header, name, &mut input)
        .with_context(|| format!("archiving {}", file.display()))
}

/// Write `base.tar.zst` as two concatenated zstd frames when `tail_rel` exists in `rootfs`:
/// frame 1 holds everything except `tail_rel` (no tar EOF blocks), frame 2 holds `tail_rel`
/// plus tar EOF blocks. Returns `Some({"prefix": ..., "tail": ...})` when split.
fn compress_base_split(
    path: &Path,
    rootfs: &Path,
    tail_rel: &str,
) -> Result<Option<serde_json::Value>> {
    use sha2::Digest;
    let partial = PathBuf::from(format!("{}.part", path.display()));
    let frame2_path = PathBuf::from(format!("{}.tail.part", path.display()));
    let _ = fs::remove_file(&partial);
    let _ = fs::remove_file(&frame2_path);

    let has_tail = rootfs.join(tail_rel).is_file();
    let frame1_file = fs::File::create(&partial).with_context(|| format!("creating {}", partial.display()))?;
    let mut zstd1 = Command::new("zstd")
        .args(["-q", "-T0", "-19", "--no-progress", "-c"])
        .stdin(Stdio::piped())
        .stdout(frame1_file)
        .spawn()
        .context("starting zstd for base frame 1")?;

    let tail_meta = (|| -> Result<Option<levitate_recipe::target::TarTail>> {
        let mut input1 = std::io::BufWriter::new(zstd1.stdin.take().context("zstd has no stdin")?);
        if has_tail {
            let mut zstd2 = Command::new("zstd")
                .args(["-q", "-T0", "-19", "--no-progress", "-c"])
                .stdin(Stdio::piped())
                .stdout(fs::File::create(&frame2_path).with_context(|| format!("creating {}", frame2_path.display()))?)
                .spawn()
                .context("starting zstd for base frame 2")?;
            let mut tail_slot = Some(std::io::BufWriter::new(
                zstd2.stdin.take().context("zstd frame 2 has no stdin")?,
            ));
            let res = levitate_recipe::target::write_tar_split(
                rootfs,
                Some(tail_rel),
                &mut input1,
                &mut tail_slot,
            );
            input1.flush()?;
            drop(input1);
            if let Some(mut w2) = tail_slot.take() {
                w2.flush()?;
            }
            let st2 = zstd2.wait().context("waiting for zstd frame 2")?;
            let tail = res?;
            if !st2.success() {
                bail!("zstd frame 2 failed: {st2}");
            }
            Ok(tail)
        } else {
            levitate_recipe::target::write_tar(rootfs, &mut input1)
                .context("writing the base tree as tar")?;
            input1.flush()?;
            Ok(None)
        }
    })();
    let st1 = zstd1.wait().context("waiting for zstd frame 1")?;
    let tail = match tail_meta {
        Ok(t) if st1.success() => t,
        Ok(_) => {
            let _ = fs::remove_file(&partial);
            let _ = fs::remove_file(&frame2_path);
            bail!("zstd frame 1 failed: {st1}");
        }
        Err(err) => {
            let _ = fs::remove_file(&partial);
            let _ = fs::remove_file(&frame2_path);
            return Err(err);
        }
    };

    let split = if let Some(tail) = tail {
        // Compute frame 1 size and SHA-256 before appending frame 2.
        let mut f1 = fs::File::open(&partial)?;
        let prefix_size = f1.metadata()?.len();
        let mut hasher = sha2::Sha256::new();
        std::io::copy(&mut f1, &mut HashWriter(&mut hasher))?;
        let prefix_sha256 = format!("{:x}", hasher.finalize());
        drop(f1);

        let mut combined = fs::OpenOptions::new().append(true).open(&partial)?;
        let mut f2 = fs::File::open(&frame2_path)?;
        std::io::copy(&mut f2, &mut combined)?;
        combined.flush()?;
        drop(f2);
        let _ = fs::remove_file(&frame2_path);
        Some(serde_json::json!({
            "prefix": {
                "size": prefix_size,
                "sha256": prefix_sha256,
            },
            "tail": {
                "path": tail.path,
                "size": tail.size,
                "sha256": tail.sha256,
                "mode": tail.mode,
                "uid": tail.uid,
                "gid": tail.gid,
            }
        }))
    } else {
        let _ = fs::remove_file(&frame2_path);
        None
    };

    fs::rename(&partial, path).with_context(|| format!("moving {} into place", path.display()))?;
    Ok(split)
}

struct HashWriter<'a>(&'a mut sha2::Sha256);

impl Write for HashWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        use sha2::Digest;
        self.0.update(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Streams what `write` produces through `zstd -T0 -19` into `path` (written
/// as `<path>.part`, renamed when complete).
pub(crate) fn compress_into(path: &Path, write: impl FnOnce(&mut dyn Write) -> Result<()>) -> Result<()> {
    let partial = PathBuf::from(format!("{}.part", path.display()));
    let output = fs::File::create(&partial).with_context(|| format!("creating {}", partial.display()))?;
    let mut zstd = Command::new("zstd")
        .args(["-q", "-T0", "-19", "--no-progress", "-c"])
        .stdin(Stdio::piped())
        .stdout(output)
        .spawn()
        .context("starting zstd (the host needs it, as for the EROFS images)")?;
    let written = (|| -> Result<()> {
        let mut input = std::io::BufWriter::new(zstd.stdin.take().context("zstd has no stdin")?);
        write(&mut input)?;
        input.flush()?;
        Ok(())
    })();
    let status = zstd.wait().context("waiting for zstd")?;
    if let Err(error) = written {
        let _ = fs::remove_file(&partial);
        return Err(error.context(format!("writing {}", path.display())));
    }
    if !status.success() {
        let _ = fs::remove_file(&partial);
        bail!("zstd writing {} failed: {status}", path.display());
    }
    fs::rename(&partial, path).with_context(|| format!("moving {} into place", path.display()))
}

/// The `recipes` submodule's commit, which the release's group recipes are
/// taken from (whether it has uncommitted changes is in `source`).
fn recipes_revision(variant: &Variant) -> Result<String> {
    git(&recipes_dir(variant), &["rev-parse", "HEAD"])
}

/// Content-addressed key for caching `base.tar.zst`: hashes `system.json`,
/// `release.json`, `etc/passwd`, `etc/group`, and `var/` tree metadata/bytes
/// so any base, account, or var-seed change invalidates cached archives.
fn base_archive_cache_key(rootfs: &Path) -> Result<Option<String>> {
    use sha2::Digest;
    use std::os::unix::fs::MetadataExt;
    let receipt = rootfs.join("usr/lib/recipe/system.json");
    let release = rootfs.join("usr/lib/levitate/release.json");
    if !receipt.is_file() || !release.is_file() {
        return Ok(None);
    }
    let mut hasher = sha2::Sha256::new();
    hasher.update(fs::read(&receipt)?);
    hasher.update([0u8]);
    hasher.update(fs::read(&release)?);
    hasher.update([0u8]);
    for rel in ["etc/passwd", "etc/group"] {
        hasher.update(rel.as_bytes());
        hasher.update([0u8]);
        let p = rootfs.join(rel);
        if p.is_file() {
            hasher.update(fs::read(&p)?);
        }
        hasher.update([0u8]);
    }
    let var_root = rootfs.join("var");
    if var_root.is_dir() {
        let mut entries: Vec<_> = walkdir::WalkDir::new(&var_root)
            .follow_links(false)
            .sort_by_file_name()
            .into_iter()
            .collect::<std::result::Result<_, _>>()?;
        for entry in entries.drain(..) {
            let rel = entry
                .path()
                .strip_prefix(&var_root)
                .unwrap_or_else(|_| entry.path());
            hasher.update(rel.to_string_lossy().as_bytes());
            hasher.update([0u8]);
            let md = entry.path().symlink_metadata()?;
            hasher.update(md.mode().to_le_bytes());
            hasher.update(md.uid().to_le_bytes());
            hasher.update(md.gid().to_le_bytes());
            if md.is_symlink() {
                hasher.update(*b"L");
                hasher.update(fs::read_link(entry.path())?.to_string_lossy().as_bytes());
            } else if md.is_file() {
                hasher.update(*b"F");
                hasher.update(fs::read(entry.path())?);
            } else if md.is_dir() {
                hasher.update(*b"D");
            }
            hasher.update([0u8]);
        }
    }
    Ok(Some(format!("{:x}", hasher.finalize())))
}
