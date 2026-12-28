//! `sources backfill`: the source of an older release whose `SOURCES.txt` has
//! the old six columns (name, version, licence, URL, SHA-256, packages) and no
//! mirror. Every row is collected from its Koji URL, aports commit or pinned
//! URL; the busybox.net binary of its initramfs is replaced by busybox's
//! source tarball of the same version (its build configuration is not held,
//! and the list says so); Recipe's runtime images are listed from that
//! release's own base part (`base.tar.zst`). It writes `sources.json`, with
//! every new file planned into `bucket-<os>-<serial>`, and
//! `SOURCES-MIRROR.txt` in the new layout.

use anyhow::{bail, Context, Result};
use std::collections::BTreeSet;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};

use super::{alpine, fedora, group, rocky, sanitize_asset, Collection, Ctx, How, Want};
use crate::source_offer::{APORTS, UNKNOWN};

/// The source of the busybox.net 1.35.0 binary the 1.0 initramfs carries.
const BUSYBOX_SOURCE: &str = "https://busybox.net/downloads/busybox-1.35.0.tar.bz2";
const BUSYBOX_SHA256: &str = "faeeb244c35a348a334f4a59e44626ee870fb07b6884d68c10ae8bc19f83a694";
const BUSYBOX_VERSION: &str = "1.35.0";
/// The list it writes.
pub const MIRROR_LIST: &str = "SOURCES-MIRROR.txt";
const RUNTIME_DIR: &str = "usr/share/recipe/runtime/";

/// The package world an old list names: family and release (`Fedora`, `45`).
type World = Option<(String, String)>;

/// One data line of an old list.
struct Row {
    group: String,
    name: String,
    version: String,
    licences: BTreeSet<String>,
    url: String,
    sha256: String,
    packages: BTreeSet<String>,
}

/// The rows of an old-layout list, and its package world (`Fedora 45 RPM`).
fn parse(text: &str) -> Result<(Vec<Row>, World)> {
    let mut rows = Vec::new();
    let mut world = None;
    let mut current: Option<String> = None;
    for line in text.lines() {
        if current.is_none() && world.is_none() {
            // "<OS> is built from Fedora 45 RPM packages, ..."
            if let Some(rest) = line.split(" is built from ").nth(1) {
                let words: Vec<&str> = rest.split_whitespace().collect();
                if let [family, release, _, ..] = words.as_slice() {
                    world = Some((family.to_string(), release.trim_start_matches('v').to_string()));
                }
            }
        }
        if let Some(title) = line.strip_prefix('[').and_then(|rest| rest.split_once(']')).map(|(t, _)| t) {
            current = Some(title.to_string());
            continue;
        }
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let Some(group) = &current else { continue };
        let fields: Vec<&str> = line.split('\t').collect();
        let [name, version, licences, url, sha256, packages] = fields.as_slice() else {
            bail!("the line {line:?} of the old list does not have six columns");
        };
        let split = |text: &str, by: &str| -> BTreeSet<String> {
            if text == UNKNOWN { BTreeSet::new() } else { text.split(by).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect() }
        };
        rows.push(Row {
            group: group.clone(),
            name: name.to_string(),
            version: version.to_string(),
            licences: split(licences, "; "),
            url: url.to_string(),
            sha256: sha256.to_string(),
            packages: split(packages, ","),
        });
    }
    Ok((rows, world))
}

/// The busybox source tarball of the 1.0 initramfs.
fn busybox_want() -> Want {
    Want {
        group: group::BUSYBOX,
        world: "busybox",
        name: "busybox-static/busybox".into(),
        version: BUSYBOX_VERSION.into(),
        licences: BTreeSet::from(["GPL-2.0-only".to_string()]),
        upstream: vec![BUSYBOX_SOURCE.into()],
        asset: sanitize_asset(&format!("recipe--busybox-static-busybox-{BUSYBOX_VERSION}.tar.bz2")),
        packages: BTreeSet::from(["initramfs busybox".to_string()]),
        signature: None,
        how: How::Pinned { url: BUSYBOX_SOURCE.into(), sha256: BUSYBOX_SHA256.into() },
    }
}

/// The want of one old row; `Err` is why it cannot be collected.
fn row_want(variant: &distro_contract::Variant, row: &Row, world: &World) -> Result<Option<Want>> {
    let release = world.as_ref().map(|(_, release)| release.clone());
    let base = |group: &'static str, world: &'static str, asset: String, how: How| Want {
        group,
        world,
        name: row.name.clone(),
        version: row.version.clone(),
        licences: row.licences.clone(),
        upstream: vec![row.url.clone()],
        asset: sanitize_asset(&asset),
        packages: row.packages.clone(),
        signature: None,
        how,
    };
    match row.group.as_str() {
        group::FEDORA => {
            let file = row.url.rsplit('/').next().filter(|f| f.ends_with(".src.rpm")).context("the row's URL names no source RPM")?;
            let release = release.or_else(|| file.split(".fc").nth(1).map(|r| r.chars().take_while(char::is_ascii_digit).collect()));
            let release = release.context("the list names no Fedora release")?;
            let mut want = fedora::Fedora::for_release(variant, &release)?.want(file).context("the source RPM name has no version")?;
            want.licences = row.licences.clone();
            want.packages = row.packages.clone();
            Ok(Some(want))
        }
        group::ALPINE => {
            // {APORTS}/<commit>/<repository>/<origin>
            let rest = row.url.strip_prefix(APORTS).and_then(|r| r.strip_prefix('/')).context("the row's URL is no aports folder")?;
            let parts: Vec<&str> = rest.split('/').collect();
            let [commit, repository, origin] = parts.as_slice() else { bail!("the row's URL is not <commit>/<repository>/<origin>") };
            let release = release.context("the list names no Alpine release")?;
            let mut want = alpine::want(
                &release,
                alpine::Origin {
                    origin: origin.to_string(),
                    version: row.version.clone(),
                    commit: commit.to_string(),
                    repository: repository.to_string(),
                    release: release.clone(),
                },
            );
            want.licences = row.licences.clone();
            want.packages = row.packages.clone();
            Ok(Some(want))
        }
        group::KERNEL => {
            let file = row.url.rsplit('/').next().unwrap_or(&row.url);
            let asset = format!("kernel--linux-{}.{}", row.version, super::extension(file));
            Ok(Some(base(group::KERNEL, "kernel", asset, How::Pinned { url: row.url.clone(), sha256: row.sha256.clone() })))
        }
        _ => {
            if row.url.contains("busybox.net/downloads/binaries/") {
                // The prebuilt binary: its source tarball is mirrored instead (busybox_want).
                return Ok(None);
            }
            if let Some(git) = row.url.strip_prefix("git+") {
                let (url, commit) = git.rsplit_once('@').context("the row's git URL names no commit")?;
                let name = url.trim_end_matches('/').rsplit('/').next().unwrap_or(url).trim_end_matches(".git").to_string();
                let asset = format!("git--{name}-{}.tar", &commit[..commit.len().min(12)]);
                let how = How::Git { url: url.to_string(), commit: commit.to_string(), name };
                return Ok(Some(base(group::RECIPES, "git", asset, how)));
            }
            let file = row.url.split(['?', '#']).next().unwrap_or(&row.url).rsplit('/').next().unwrap_or(&row.url);
            let asset = format!("recipe--{}-{}.{}", row.name.replace('/', "-"), row.version, super::extension(file));
            Ok(Some(base(group::RECIPES, "recipe", asset, How::Pinned { url: row.url.clone(), sha256: row.sha256.clone() })))
        }
    }
}

/// Copies Recipe's runtime image layouts out of a release's `base.tar.zst`
/// into `dir`; their file names.
fn runtime_layouts(base: &Path, dir: &Path) -> Result<Vec<String>> {
    let mut child = Command::new("zstd")
        .args(["-dc", "-q"])
        .arg(base)
        .stdout(Stdio::piped())
        .stdin(Stdio::null())
        .spawn()
        .context("running zstd")?;
    let stdout = child.stdout.take().context("zstd has no output")?;
    let mut names = Vec::new();
    let mut archive = tar::Archive::new(stdout);
    for entry in archive.entries().context("reading the base archive")? {
        let mut entry = entry?;
        let path = entry.path()?.to_string_lossy().trim_start_matches("./").to_string();
        let Some(name) = path.strip_prefix(RUNTIME_DIR).filter(|n| n.ends_with(".oci.tar") && !n.contains('/')) else { continue };
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let mut out = std::fs::File::create(dir.join(name))?;
        std::io::copy(&mut entry, &mut out)?;
        names.push(name.to_string());
    }
    let status = child.wait()?;
    anyhow::ensure!(status.success(), "zstd could not read {}", base.display());
    Ok(names)
}

/// The layer blobs of an OCI layout tar, in order.
fn layers(layout: &Path) -> Result<Vec<String>> {
    let mut small = std::collections::BTreeMap::new();
    let mut archive = tar::Archive::new(std::fs::File::open(layout)?);
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.to_string_lossy().trim_start_matches("./").to_string();
        if entry.size() <= 1 << 20 && (path == "index.json" || path.starts_with("blobs/sha256/")) {
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes)?;
            small.insert(path, bytes);
        }
    }
    let json = |path: &str| -> Result<serde_json::Value> {
        serde_json::from_slice(small.get(path).with_context(|| format!("{} has no {path}", layout.display()))?)
            .with_context(|| format!("parsing {path} of {}", layout.display()))
    };
    let index = json("index.json")?;
    let manifest = index["manifests"][0]["digest"].as_str().context("index.json names no manifest")?;
    let manifest = json(&format!("blobs/sha256/{}", manifest.trim_start_matches("sha256:")))?;
    Ok(manifest["layers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|layer| layer["digest"].as_str().map(|d| format!("blobs/sha256/{}", d.trim_start_matches("sha256:"))))
        .collect())
}

/// The runtime images' source list from a release's base part: each layout's
/// RPM database, and for the compiler image the merged RPMs and Rust of this
/// checkout's image manifests (the finished image does not record them).
fn runtime_from_base(ctx: &Ctx, tree: &Path, base: &Path) -> Result<rocky::Runtime> {
    let work = ctx.repo.join(".artifacts/sources/work");
    std::fs::create_dir_all(&work)?;
    let dir = tempfile::Builder::new().prefix("backfill-runtime-").tempdir_in(&work)?;
    let names = runtime_layouts(base, dir.path())?;
    anyhow::ensure!(!names.is_empty(), "{} holds no {RUNTIME_DIR}*.oci.tar", base.display());
    let mut runtime = rocky::Runtime::default();
    for name in &names {
        let layout = dir.path().join(name);
        for layer in layers(&layout)? {
            let mut archive = tar::Archive::new(std::fs::File::open(&layout)?);
            for entry in archive.entries()? {
                let entry = entry?;
                if entry.path()?.to_string_lossy().trim_start_matches("./") != layer {
                    continue;
                }
                match rocky::rpmdb(ctx, entry) {
                    Ok(listed) => {
                        for (package, srpm, licence) in listed {
                            runtime.add(&srpm, &package, Some(&licence));
                        }
                    }
                    Err(error) if format!("{error:#}").contains("has no RPM database") => {}
                    Err(error) => return Err(error.context(format!("reading the RPM database of {name}"))),
                }
                break;
            }
        }
    }
    let pinned = rocky::from_manifests(ctx, tree, false)?;
    runtime.version = pinned.version.clone();
    if names.iter().any(|n| n.starts_with("compiler")) {
        for (srpm, package) in pinned.srpms {
            let item = runtime.srpms.entry(srpm).or_default();
            item.packages.extend(package.packages);
            item.licences.extend(package.licences);
        }
        runtime.rust = pinned.rust;
    }
    Ok(runtime)
}

/// The submodule folders a release's checkout must hold for a backfill.
const TREE_NEEDS: [&str; 3] = ["distro/builder/os-recipes", "tools/recipe/bootstrap", "recipes"];

/// `sources backfill <distro> --serial N --list FILE --base FILE --tree DIR --output DIR`.
/// `tree` is a checkout of the release's own commit with its submodules: the
/// variant (Fedora key and locks, names) and the runtime images' pins and
/// Rocky key are read from there; the store, caches, records and the tools
/// (os-recipes run, rpm, git) are this checkout's.
pub fn backfill_cmd(repo: &Path, distro: &str, serial: u64, list: &Path, base: &Path, tree: &Path, output: &Path) -> Result<()> {
    for need in TREE_NEEDS {
        let dir = tree.join(need);
        let filled = std::fs::read_dir(&dir).map(|mut entries| entries.next().is_some()).unwrap_or(false);
        anyhow::ensure!(
            filled,
            "{} is empty or missing: the release's checkout lacks its submodules. Way forward: git -C {} submodule \
             update --init distro/builder tools/recipe recipes",
            dir.display(),
            tree.display()
        );
    }
    let variant = match distro_contract::load(tree, distro) {
        Ok(variant) => variant,
        Err(error) => {
            crate::tprintln!(
                "[sources] warning: the release's {distro} variant does not load with today's contract ({error}); \
                 using this checkout's {distro} variant for its names, Fedora key and Koji key id instead"
            );
            distro_contract::load(repo, distro)?
        }
    };
    let mut ctx = Ctx::new(repo, distro, false)?;
    let text = std::fs::read_to_string(list).with_context(|| format!("reading {}", list.display()))?;
    let (rows, world) = parse(&text)?;
    anyhow::ensure!(!rows.is_empty(), "{} lists no source", list.display());
    let mut wants = vec![busybox_want()];
    for row in &rows {
        match row_want(&variant, row, &world) {
            Ok(Some(want)) => wants.push(want),
            Ok(None) => {}
            Err(error) => {
                let way = ctx.way("fix the row by hand in the backfill's SOURCES-MIRROR.txt after the run");
                ctx.fail(&format!("{} {}", row.name, row.version), &format!("{error:#}"), &way);
            }
        }
    }
    match runtime_from_base(&ctx, tree, base).and_then(|runtime| rocky::wants_of(tree, runtime)) {
        Ok(more) => wants.extend(more),
        Err(error) => {
            let way = ctx.way("check the base part (it must be the release's base.tar.zst)");
            ctx.fail("rocky runtime images", &format!("{error:#}"), &way);
        }
    }
    let mut entries = super::collect_wants(&mut ctx, wants)?;
    super::sort(&mut entries);
    super::assign_urls(&mut entries, &ctx.index, &super::bucket_base(&variant, serial));
    let identity = &variant.contract.identity;
    let collection = Collection {
        schema: 1,
        os: identity.os_id.clone(),
        serial,
        distro: distro.to_string(),
        superproject: String::new(),
        recipes: String::new(),
        complete: ctx.missing.is_empty(),
        skipped: false,
        missing: ctx.missing.clone(),
        licences_complete: false,
        licence_gaps: vec![format!("the backfill mirrors source only; the licence files of serial {serial} are as it shipped them")],
        exceptions: ctx.exceptions.clone(),
        entries,
    };
    std::fs::create_dir_all(output).with_context(|| format!("creating {}", output.display()))?;
    collection.write(&output.join(super::SOURCES_JSON))?;
    let title = format!("{MIRROR_LIST}: the mirrored source of {} release serial {serial}", identity.os_name);
    let world_text = world.map(|(family, release)| format!("{family} {release}")).unwrap_or_else(|| "its".into());
    let intro = format!(
        "This list gives the mirrored copy of every source that the SOURCES.txt of {} release serial {serial} names; \
         that list is signed with the release and stays as it is. The release is built from {world_text} packages. \
         The busybox of its initramfs is busybox.net's prebuilt {BUSYBOX_VERSION} binary: the busybox \
         {BUSYBOX_VERSION} source tarball is mirrored here, but the build configuration of that binary is not held. \
         Recipe's runtime images are listed from the release's base part: the base packages from each image's own RPM \
         database, and the compiler image's merged RPMs and Rust source from the image manifests in the \
         release's own tools/recipe/bootstrap, since the image does not record them.",
        identity.os_name
    );
    let upstream = variant
        .contract
        .sources
        .rootfs_source
        .base
        .upstream(variant.contract.profile.packages);
    let mirror = crate::source_offer::render(&title, &intro, &collection, variant.contract.profile.packages, upstream);
    let path = output.join(MIRROR_LIST);
    distro_contract::runs::write_atomic(&path, mirror.as_bytes()).with_context(|| format!("writing {}", path.display()))?;
    crate::tprintln!(
        "[sources] backfill of {}-{serial}: {} entries, {} missing; wrote {} and {}",
        identity.os_id,
        collection.entries.len(),
        collection.missing.len(),
        output.join(super::SOURCES_JSON).display(),
        path.display()
    );
    if !collection.missing.is_empty() {
        bail!("{} source(s) could not be collected:\n{}", collection.missing.len(), collection.missing.join("\n"));
    }
    Ok(())
}
