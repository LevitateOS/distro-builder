//! Recipe's runtime images (`usr/share/recipe/runtime/compiler.oci.tar` and
//! `minimal.oci.tar` in both systems): one Rocky source RPM for every binary
//! RPM that went into them, and the Rust source of their toolchain.
//!
//! The list comes from the image manifests the pins name
//! (`tools/recipe/bootstrap/product-ci.json` and `minimal-runtime.json`,
//! `image_manifest`), not from the finished images: the `base` Rocky rootfs
//! tar's RPM database, read before any `keep` pruning by the tar's own `rpm`
//! in Recipe's minimal runtime (`os-recipes/rpmdb-source-list.rhai`); the
//! `SOURCERPM` of every `rpms` entry (merged into the image without being
//! registered in its database); and for `rust` and `rust_additions` the
//! matching `rustc-<ver>-src.tar.xz` from static.rust-lang.org, checked
//! against its published `.sha256`. The minimal image's list is the base's,
//! so both images are covered by one list. Rocky source RPMs come from
//! Rocky's vault (the runtime images are on 10.2, in the vault; the EmberOS
//! base lock is separate, see `fedora.rs`) and must check against the Rocky key `product-ci.json` pins.

use anyhow::{bail, ensure, Context, Result};
use distro_contract::Variant;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use super::fedora::{Candidate, Keyring, Srpm};
use super::{fetch, group, sanitize_asset, Collection, Ctx, How, Want};
use crate::source_offer::{rpm_header, rpm_tags, split_srpm};

const BOOTSTRAP: &str = "tools/recipe/bootstrap";
const PINS: [&str; 2] = ["product-ci.json", "minimal-runtime.json"];
/// Where the runtime images' pinned inputs are (`--input-root` of `recipe-image`).
const INPUT_ROOT: &str = ".artifacts/ginux-env";
const ROCKY_KEY: &str = "distro/builder/os-recipes/sources/RPM-GPG-KEY-Rocky-10";
const RPMDB_RECIPE: &str = "distro/builder/os-recipes/rpmdb-source-list.rhai";
const VAULT: &str = "https://dl.rockylinux.org/vault/rocky";
const PREPARE: &str = "prepare the runtime images' inputs (tools/recipe/scripts/prepare-managed-image.py --spec \
                       bootstrap/product-ci.json and --spec bootstrap/minimal-runtime.json; tools/recipe/bootstrap/README.md)";

/// One source RPM of the runtime images, with the binary packages and
/// licences from it.
#[derive(Default)]
pub(super) struct Package {
    pub packages: BTreeSet<String>,
    pub licences: BTreeSet<String>,
}

/// The Rust source of the runtime images' toolchain.
pub(super) struct RustSource {
    pub version: String,
    pub url: String,
    pub sha256: String,
    pub components: BTreeSet<String>,
}

/// What the runtime images are made of.
#[derive(Default)]
pub(super) struct Runtime {
    /// Rocky's release (`10.2`).
    pub version: String,
    pub srpms: BTreeMap<String, Package>,
    pub rust: Vec<RustSource>,
}

impl Runtime {
    pub(super) fn add(&mut self, srpm: &str, name: &str, licence: Option<&str>) {
        if srpm == "(none)" || !srpm.ends_with(".src.rpm") {
            return;
        }
        let entry = self.srpms.entry(srpm.to_string()).or_default();
        entry.packages.insert(name.to_string());
        entry.licences.extend(licence.filter(|l| !l.is_empty() && *l != "(none)").map(str::to_string));
    }
}

fn read_json(path: &Path) -> Result<serde_json::Value> {
    serde_json::from_slice(&std::fs::read(path).with_context(|| format!("reading {}", path.display()))?)
        .with_context(|| format!("parsing {}", path.display()))
}

/// A pinned input (`{path, sha256}` of an image manifest): from the store, else
/// from the input root, checked.
fn input(repo: &Path, item: &serde_json::Value) -> Result<PathBuf> {
    let path = item["path"].as_str().context("an image input has no path")?;
    let sha = item["sha256"].as_str().context("an image input has no sha256")?;
    let stored = crate::recipe::rootfs_source::store_dir(repo).join(sha);
    if stored.is_file() {
        return Ok(stored);
    }
    let local = repo.join(INPUT_ROOT).join(path);
    ensure!(local.is_file(), "the runtime image input {path} is neither in the store nor at {}; {PREPARE}", local.display());
    let (found, _) = crate::parts::file_sha256(&local)?;
    ensure!(found == sha, "{} has SHA-256 {found}, the image manifest pins {sha}; {PREPARE}", local.display());
    Ok(local)
}

/// Rocky's release from the pins' vault URLs (`.../vault/rocky/10.2/...`),
/// else from the base tar's name (`rocky-10.2.<date>-...`).
fn rocky_version(pins: &[serde_json::Value], base: Option<&str>) -> Option<String> {
    for pin in pins {
        for url in pin["sources"].as_object().into_iter().flat_map(|m| m.values()).filter_map(|v| v.as_str()) {
            if let Some(rest) = url.split("/vault/rocky/").nth(1) {
                if let Some(version) = rest.split('/').next().filter(|v| !v.is_empty()) {
                    return Some(version.to_string());
                }
            }
        }
    }
    let name = base?.rsplit('/').next()?.strip_prefix("rocky-")?;
    let mut parts = name.split('.');
    Some(format!("{}.{}", parts.next()?, parts.next()?))
}

/// Copies what `rpm -qa` needs out of a root tar into `dest`: `usr/bin/rpm`,
/// the libraries under `usr/lib64`, rpm's configuration and its database.
fn extract_rpm_parts(tar: impl Read, dest: &Path) -> Result<bool> {
    let wanted = |path: &str| {
        path == "usr/bin/rpm" || path.starts_with("usr/lib64/") || path.starts_with("usr/lib/rpm/") || path.starts_with("usr/lib/sysimage/rpm/")
    };
    let mut archive = tar::Archive::new(tar);
    let mut found_db = false;
    for entry in archive.entries().context("reading a root tar")? {
        let mut entry = entry.context("reading a root tar member")?;
        let path = entry.path()?.to_string_lossy().trim_start_matches("./").to_string();
        if !wanted(&path) {
            continue;
        }
        let kind = entry.header().entry_type();
        if !(kind.is_file() || kind.is_dir() || kind.is_symlink()) {
            continue;
        }
        found_db |= path == "usr/lib/sysimage/rpm/rpmdb.sqlite";
        entry.unpack_in(dest).with_context(|| format!("copying {path} out of the root tar"))?;
    }
    Ok(found_db)
}

/// `(name, source RPM, licence)` of every package the RPM database of a root
/// tar records, read by the root's own `rpm` in the minimal runtime.
pub(super) fn rpmdb(ctx: &Ctx, tar: impl Read) -> Result<Vec<(String, String, String)>> {
    let work = ctx.repo.join(".artifacts/sources/work");
    std::fs::create_dir_all(&work)?;
    let root = tempfile::Builder::new().prefix("rpmdb-root-").tempdir_in(&work)?;
    ensure!(extract_rpm_parts(tar, root.path())?, "the root tar has no RPM database (usr/lib/sysimage/rpm/rpmdb.sqlite)");
    let list = crate::recipe::Invocation::new(
        ctx.repo,
        "install",
        ctx.repo.join(RPMDB_RECIPE),
        crate::recipe::recipe_work_dir(ctx.repo, &ctx.distro)?,
    )
    .input("root", root.path())
    .discard_superseded()
    .run()
    .context("reading the RPM database (rpmdb-source-list.rhai)")?
    .file("list")?;
    let text = std::fs::read_to_string(&list).with_context(|| format!("reading {}", list.display()))?;
    Ok(text
        .lines()
        .filter_map(|line| {
            let mut fields = line.split('\t');
            Some((fields.next()?.to_string(), fields.next()?.to_string(), fields.next().unwrap_or("").to_string()))
        })
        .collect())
}

/// The Rust sources of a manifest's `rust` and `rust_additions`, with the
/// download URL the pin file gives for each (`sources`).
fn rust_sources(manifest: &serde_json::Value, pin: &serde_json::Value, runtime: &mut Runtime) -> Result<()> {
    let mut items: Vec<&serde_json::Value> = Vec::new();
    items.extend(manifest.get("rust").filter(|v| v.is_object()));
    items.extend(manifest["rust_additions"].as_array().into_iter().flatten());
    let components: BTreeSet<String> =
        manifest["rust_components"].as_array().into_iter().flatten().filter_map(|c| c.as_str().map(str::to_string)).collect();
    for item in items {
        let path = item["path"].as_str().context("a Rust input has no path")?;
        let file = path.rsplit('/').next().unwrap_or(path);
        // rust-1.99.0-x86_64-unknown-linux-gnu.tar.gz, rust-std-1.99.0-x86_64-unknown-linux-musl.tar.gz
        let version = file
            .split('-')
            .find(|part| part.chars().next().is_some_and(|c| c.is_ascii_digit()))
            .with_context(|| format!("{file} names no Rust version"))?
            .to_string();
        if runtime.rust.iter().any(|r| r.version == version) {
            continue;
        }
        let dist = pin["sources"][path]
            .as_str()
            .and_then(|url| url.rsplit_once('/').map(|(dir, _)| dir.to_string()))
            .unwrap_or_else(|| "https://static.rust-lang.org/dist".to_string());
        let url = format!("{dist}/rustc-{version}-src.tar.xz");
        let published = fetch::fetch_text(&format!("{url}.sha256"))?.with_context(|| format!("{url}.sha256 answers 404"))?;
        let sha256 = published.split_whitespace().next().unwrap_or("").to_lowercase();
        ensure!(sha256.len() == 64 && sha256.bytes().all(|b| b.is_ascii_hexdigit()), "{url}.sha256 holds no SHA-256");
        runtime.rust.push(RustSource { version, url, sha256, components: components.clone() });
    }
    Ok(())
}

/// The merged RPMs and Rust of the image manifests the pins in checkout
/// `tree` name (this checkout, or an older release's for a backfill); with
/// `base`, also the base rootfs tars' RPM databases. The pinned files come
/// from this checkout's store and input root.
pub(super) fn from_manifests(ctx: &Ctx, tree: &Path, base: bool) -> Result<Runtime> {
    let repo = ctx.repo;
    let bootstrap = tree.join(BOOTSTRAP);
    let pins: Vec<serde_json::Value> = PINS.iter().map(|name| read_json(&bootstrap.join(name))).collect::<Result<_>>()?;
    let mut runtime = Runtime::default();
    let mut bases = BTreeSet::new();
    let mut base_name = None;
    for pin in &pins {
        let name = pin["image_manifest"].as_str().context("a runtime pin names no image_manifest")?;
        let manifest = read_json(&bootstrap.join(name))?;
        if let Some(item) = manifest.get("base").filter(|v| v.is_object()) {
            base_name = item["path"].as_str().map(str::to_string);
            let sha = item["sha256"].as_str().context("the base has no sha256")?.to_string();
            if base && bases.insert(sha) {
                let tar = input(repo, item)?;
                let file = std::fs::File::open(&tar).with_context(|| format!("opening {}", tar.display()))?;
                for (name, srpm, licence) in rpmdb(ctx, std::io::BufReader::new(file))? {
                    runtime.add(&srpm, &name, Some(&licence));
                }
            }
        }
        for item in manifest["rpms"].as_array().into_iter().flatten() {
            let file = input(repo, item)?;
            let (srpm, licence) = rpm_header(&file)?;
            let name = rpm_tags(&file, &[1000], false)?.remove(&1000).unwrap_or_else(|| srpm.clone());
            runtime.add(&srpm, &name, licence.as_deref());
        }
        rust_sources(&manifest, pin, &mut runtime)?;
    }
    runtime.version = rocky_version(&pins, base_name.as_deref()).context("the runtime pins name no Rocky release")?;
    Ok(runtime)
}

/// The Rocky signing key of checkout `tree`, checked against the SHA-256 its
/// `product-ci.json` pins.
fn keyring(tree: &Path) -> Result<Rc<Keyring>> {
    let pin = read_json(&tree.join(BOOTSTRAP).join(PINS[0]))?;
    let want = pin["rocky_signing_key"]["sha256"].as_str().context("product-ci.json pins no rocky_signing_key")?;
    let key = tree.join(ROCKY_KEY);
    let (found, _) = crate::parts::file_sha256(&key)?;
    ensure!(found == want, "{} has SHA-256 {found}, product-ci.json pins {want}", key.display());
    Ok(Rc::new(Keyring::new(&key, "rocky")?))
}

/// The wants of a runtime list, checked against the Rocky key of checkout `tree`.
pub(super) fn wants_of(tree: &Path, runtime: Runtime) -> Result<Vec<Want>> {
    let keyring = keyring(tree)?;
    let label = format!("rocky{}", runtime.version);
    let mut wants = Vec::new();
    for (file, package) in runtime.srpms {
        let Some((name, version, release)) = split_srpm(&file) else { continue };
        let letter = name.chars().next().map(|c| c.to_ascii_lowercase()).unwrap_or('_');
        let candidates: Vec<Candidate> = ["BaseOS", "AppStream", "CRB"]
            .iter()
            .map(|repository| Candidate {
                url: format!("{VAULT}/{}/{repository}/source/tree/Packages/{letter}/{file}", runtime.version),
                signed: true,
            })
            .collect();
        let upstream = vec![candidates[0].url.clone()];
        wants.push(Want {
            group: group::ROCKY,
            world: "rocky",
            name,
            version: format!("{version}-{release}"),
            licences: package.licences,
            upstream,
            asset: sanitize_asset(&format!("{label}--{file}")),
            packages: package.packages,
            signature: None,
            how: How::Srpm(Srpm { file, candidates, keyring: keyring.clone(), allow_unsigned: false }),
        });
    }
    for rust in runtime.rust {
        wants.push(Want {
            group: group::ROCKY,
            world: "rust",
            name: "rustc".into(),
            version: rust.version.clone(),
            licences: BTreeSet::from(["MIT OR Apache-2.0".to_string()]),
            upstream: vec![rust.url.clone()],
            asset: sanitize_asset(&format!("rust--rustc-{}-src.tar.xz", rust.version)),
            packages: rust.components,
            signature: None,
            how: How::Pinned { url: rust.url, sha256: rust.sha256 },
        });
    }
    Ok(wants)
}

/// The runtime images' wants for a build; a list that cannot be read is one
/// missing source with the way forward.
pub(super) fn wants(ctx: &mut Ctx, _variant: &Variant) -> Result<Vec<Want>> {
    let listed = from_manifests(ctx, ctx.repo, true).and_then(|runtime| wants_of(ctx.repo, runtime));
    match listed {
        Ok(wants) => Ok(wants),
        Err(error) => {
            let way = ctx.way(PREPARE);
            ctx.fail("rocky runtime images", &format!("their source list could not be read: {error:#}"), &way);
            Ok(Vec::new())
        }
    }
}

/// `SOURCES.txt` of a `recipe-runtime-*` release in `LevitateOS/prebuilt`:
/// the runtime images' Rocky source RPMs and Rust source with their mirror
/// URLs, taken from the newest collection of either system (both ship the
/// same images), refreshed against `index.tsv`. The collection must name the
/// source of every RPM and Rust input the image manifests pin.
pub(crate) fn runtime_sources_txt(repo: &Path) -> Result<String> {
    let mut chosen = None;
    for distro in distro_contract::distro_ids(repo) {
        let path = super::collection_path(repo, &distro);
        let Ok(collection) = Collection::read(&path) else { continue };
        if !collection.skipped && collection.entries.iter().any(|e| e.group == group::ROCKY) {
            chosen = Some(collection);
            break;
        }
    }
    let Some(mut collection) = chosen else {
        bail!(
            "no source collection names the runtime images' sources (.artifacts/sources/<distro>/sources.json); \
             collect them first: distro-builder sources collect <distro> (cargo xtask build runs it)"
        );
    };
    // Every merged RPM and Rust source the manifests pin must be listed.
    let ctx = Ctx::new(repo, &collection.distro, true)?;
    let pinned = from_manifests(&ctx, repo, false)?;
    let listed: BTreeSet<String> = collection.entries.iter().map(|e| e.asset.clone()).collect();
    let label = format!("rocky{}", pinned.version);
    let mut lacking: Vec<String> = pinned.srpms.keys().map(|file| sanitize_asset(&format!("{label}--{file}"))).filter(|a| !listed.contains(a)).collect();
    lacking.extend(pinned.rust.iter().map(|r| sanitize_asset(&format!("rust--rustc-{}-src.tar.xz", r.version))).filter(|a| !listed.contains(a)));
    ensure!(
        lacking.is_empty(),
        "the newest source collection ({}) predates the runtime image manifests: it lacks {}; collect again: \
         distro-builder sources collect {}",
        collection.distro,
        lacking.join(", "),
        collection.distro
    );
    collection.entries.retain(|e| e.group == group::ROCKY);
    let mut planned = 0;
    for entry in &mut collection.entries {
        if let Some(row) = ctx.index.by_sha(&entry.sha256) {
            entry.mirror_url = row.urls().join(",");
            entry.state = "indexed".into();
        } else {
            planned += 1;
        }
    }
    if planned > 0 {
        crate::tprintln!(
            "[prebuilt] warning: {planned} runtime source(s) are planned for upload, not in the source store yet; \
             their URLs answer once `cargo xtask release sources {}` has run",
            collection.distro
        );
    }
    collection.missing.clear();
    collection.skipped = false;
    let intro = "Recipe's runtime images (the compiler image and the minimal image) are Rocky Linux root filesystems \
                 with merged RPMs and the Rust toolchain. This list names the source of every package in them.";
    Ok(crate::source_offer::render(
        "SOURCES.txt: the source of Recipe's runtime images",
        intro,
        &collection,
        distro_contract::profile::PackageBackend::Rpm,
        distro_contract::PackageUpstream::Rocky,
    ))
}
