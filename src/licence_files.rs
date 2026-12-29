//! The licence files of a system's packages (docs/production-readiness-designs/
//! 04-source-and-licence-compliance.md, section 4).
//!
//! LevitateOS and EmberOS: Fedora's and Rocky Linux's packages carry their
//! own `%license` files, so nothing is added; the folder is empty and the
//! harvest is complete.
//!
//! AcornOS: Alpine's packages carry the name of their licence, not its text.
//! The texts come from the source bundles the source collection put into the
//! store (`.artifacts/sources/<distro>/sources.json`, its `alpine` entries:
//! one `<origin>-<version>.src.tar` per origin, the aports folder and every
//! distfile under `<origin>/`). For each origin of the base and desktop locks
//! the harvest takes
//!
//! - the files of the APKBUILD folder whose names match
//!   `^(COPYING|COPYRIGHT|LICEN[CS]E|NOTICE|WHENCE)([._-].*)?$`, installed as
//!   `<origin>/aports/<file>`;
//! - in each distfile archive (tar, compressed or not, and zip) the files so
//!   named at the archive's top level (below its one root folder, when it has
//!   one), everything under a top-level `LICENSES/` folder, and the `paths` the
//!   override file names, installed as `<origin>/<distfile-stem>/<path>`
//!   (linux-firmware's `WHENCE` and `LICENCE.*`/`LICENSE.*` among them);
//!
//! and the generic text the project holds for every declared licence
//! identifier (`LICENSES/<id>.txt`, or that of its family) as
//! `common/<id>/LICENSE`. Every file is copied byte for byte into
//! `.artifacts/sources/<distro>/licence-files/`, rebuilt on every run, which
//! the system recipe copies under `/usr/share/licenses` (its `licence_files`
//! input). The generated `INDEX.txt` (one line per installed package) travels
//! as the `license_texts` record string.
//!
//! The gate: an origin that yields no file and has no entry in
//! `distro/variants/<id>/licence-files.toml` stops the build, unless
//! `LEVITATE_LICENCE_GAPS=allow`, which builds and writes the gaps into
//! `INDEX.txt`. `licences.json` (`{"complete": bool, "gaps": [...]}`) records
//! the outcome on every run, for the source list and `release publish`.

use anyhow::{bail, ensure, Context, Result};
use distro_contract::profile::{Flavour, PackageBackend};
use distro_contract::Variant;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Read, Seek};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use crate::pipeline::source::preseed_recipe;
use crate::recipe::rootfs_source::{lock_rows, store_dir, LockRow};

/// The kernel's licence, as `SOURCES.txt` states it.
const KERNEL_LICENSE: &str = "GPL-2.0-only WITH Linux-syscall-note";
/// The override file, beside the variant's `distro.toml`.
const OVERRIDES: &str = "licence-files.toml";
/// The gate's override: `allow` builds with gaps.
const GAPS_ENV: &str = "LEVITATE_LICENCE_GAPS";
/// The folder of an origin's APKBUILD-folder files.
const APORTS: &str = "aports";
/// The folder of the generic texts.
const COMMON: &str = "common";
const INDEX: &str = "INDEX.txt";
/// No licence file is larger; a larger one is an archive's mistake.
const MAX_FILE: u64 = 64 << 20;
/// The gap a build without source collection has.
const NO_SOURCES: &str = "sources not collected (--no-sources)";

/// What the system recipe gets: the `license_texts` record string (the
/// generated `INDEX.txt`; empty on LevitateOS), the folder of harvested files
/// (the `licence_files` input) and a digest of that folder's file list and
/// bytes (a field of the configured tree's key).
pub(crate) struct Harvest {
    pub records: String,
    pub dir: PathBuf,
    pub digest: String,
}

/// The local source state of `variant`: `.artifacts/sources/<distro>`.
fn state_dir(variant: &Variant) -> PathBuf {
    variant.repo_root.join(".artifacts/sources").join(&variant.id)
}

/// Rebuilds `variant`'s licence folder and writes `licences.json`; fails
/// when an origin yields no file and has no override (see the module).
/// For AcornOS (APK), caches the harvested tree under `licence-files.key`
/// so unchanged locks + sources + overrides reuse the result in milliseconds.
pub(crate) fn harvest(variant: &Variant) -> Result<Harvest> {
    let state = state_dir(variant);
    let dir = state.join("licence-files");
    let json = state.join("licences.json");
    let key_file = state.join("licence-files.key");
    let index_file = state.join(INDEX);

    if variant.contract.profile.packages == PackageBackend::Apk {
        if let Some(cache_key) = apk_harvest_cache_key(variant, &state)? {
            if let Some(cached) = try_reuse_apk_harvest(&dir, &json, &key_file, &index_file, &cache_key)? {
                return Ok(cached);
            }
        }
    }

    if dir.exists() {
        fs::remove_dir_all(&dir).with_context(|| format!("removing {}", dir.display()))?;
    }
    make_dir(&dir)?;
    let outcome = match variant.contract.profile.packages {
        PackageBackend::Rpm => Outcome { records: String::new(), complete: true, gaps: Vec::new(), failure: None },
        PackageBackend::Apk => apk(variant, &dir, &index_file)?,
    };
    let text = serde_json::to_string_pretty(&serde_json::json!({
        "complete": outcome.complete,
        "gaps": outcome.gaps,
    }))?;
    fs::write(&json, text + "\n").with_context(|| format!("writing {}", json.display()))?;
    if let Some(message) = outcome.failure {
        let _ = fs::remove_file(&key_file);
        bail!(message);
    }
    let digest = digest(&dir)?;
    if variant.contract.profile.packages == PackageBackend::Apk && outcome.complete {
        if let Some(cache_key) = apk_harvest_cache_key(variant, &state)? {
            let _ = fs::write(&key_file, format!("{cache_key}\n{digest}\n"));
        }
    }
    Ok(Harvest { records: outcome.records, dir, digest })
}

fn apk_harvest_cache_key(variant: &Variant, state: &Path) -> Result<Option<String>> {
    use sha2::Digest;
    let sources_json = state.join("sources.json");
    if !sources_json.is_file() {
        return Ok(None);
    }
    let mut hasher = sha2::Sha256::new();
    hasher.update(fs::read(&sources_json)?);
    hasher.update([0u8]);
    let overrides = variant.path(OVERRIDES);
    if overrides.is_file() {
        hasher.update(fs::read(&overrides)?);
    }
    hasher.update([0u8]);
    for flavour in [Flavour::Base, Flavour::Desktop] {
        let recipe = preseed_recipe(variant, flavour);
        if let Ok(lock) = crate::recipe::rootfs_source::lock_path(&recipe) {
            if lock.is_file() {
                hasher.update(lock.file_name().unwrap_or_default().to_string_lossy().as_bytes());
                hasher.update([0u8]);
                hasher.update(fs::read(&lock)?);
                hasher.update([0u8]);
            }
        }
    }
    let common_dir = variant.repo_root.join("LICENSES");
    if common_dir.is_dir() {
        for entry in walkdir::WalkDir::new(&common_dir)
            .follow_links(false)
            .sort_by_file_name()
            .into_iter()
        {
            let entry = entry?;
            if entry.file_type().is_file() {
                let rel = entry
                    .path()
                    .strip_prefix(&common_dir)
                    .unwrap_or_else(|_| entry.path());
                hasher.update(rel.to_string_lossy().as_bytes());
                hasher.update([0u8]);
                hasher.update(fs::read(entry.path())?);
                hasher.update([0u8]);
            }
        }
    }
    Ok(Some(format!("{:x}", hasher.finalize())))
}

fn try_reuse_apk_harvest(
    dir: &Path,
    json: &Path,
    key_file: &Path,
    index_path: &Path,
    expected_key: &str,
) -> Result<Option<Harvest>> {
    if !dir.is_dir() || !json.is_file() || !key_file.is_file() || !index_path.is_file() {
        return Ok(None);
    }
    let saved = fs::read_to_string(key_file).unwrap_or_default();
    let mut lines = saved.lines();
    let Some(saved_key) = lines.next() else {
        return Ok(None);
    };
    let Some(saved_digest) = lines.next() else {
        return Ok(None);
    };
    if saved_key != expected_key || saved_digest.is_empty() {
        return Ok(None);
    }
    let status: serde_json::Value = match fs::read_to_string(json)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
    {
        Some(v) => v,
        None => return Ok(None),
    };
    if status.get("complete").and_then(|v| v.as_bool()) != Some(true) {
        return Ok(None);
    }
    let index = fs::read_to_string(index_path)?;
    Ok(Some(Harvest {
        records: format!("@@@ {INDEX}\n{index}"),
        dir: dir.to_path_buf(),
        digest: saved_digest.to_string(),
    }))
}

struct Outcome {
    records: String,
    complete: bool,
    gaps: Vec<String>,
    /// The gate's message, when it stops the build.
    failure: Option<String>,
}

/// One locked package, from its `.PKGINFO`.
struct Package {
    name: String,
    origin: String,
    version: String,
    licence: Option<String>,
}

/// One origin of the locked packages.
#[derive(Default)]
struct Origin {
    version: String,
    licences: BTreeSet<String>,
}

impl Origin {
    fn licence(&self) -> String {
        if self.licences.is_empty() {
            "unknown".into()
        } else {
            self.licences.iter().cloned().collect::<Vec<_>>().join("; ")
        }
    }
}

/// An entry of the override file.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Override {
    #[serde(default)]
    paths: Vec<String>,
    none: Option<String>,
}

/// The part of `sources.json` the harvest reads.
#[derive(Deserialize)]
struct Sources {
    #[serde(default)]
    distro: Option<String>,
    #[serde(default)]
    skipped: bool,
    #[serde(default)]
    entries: Vec<SourceEntry>,
}

#[derive(Deserialize)]
struct SourceEntry {
    world: String,
    name: String,
    version: String,
    #[serde(default)]
    store: Option<String>,
}

/// What became of an origin.
enum Place {
    /// Its files are in its folder.
    Folder,
    /// The override file says it has none, and why.
    None(String),
    /// A gap: why, and whether some files were still installed.
    Gap { why: String, partial: bool },
    /// Built without source collection.
    NoSources,
}

fn apk(variant: &Variant, dir: &Path, index_file: &Path) -> Result<Outcome> {
    // The desktop lock's APKs are in the store only once its preseed ran;
    // every package a lock names has to be read, or the index is incomplete.
    let desktop = preseed_recipe(variant, Flavour::Desktop);
    crate::recipe::rootfs_source::preseed_rootfs_source(&variant.repo_root, &variant.id, &desktop, Flavour::Desktop, false)
        .context("acquiring the desktop lock to read its packages' licences")?;
    let packages = packages(variant)?;
    let mut origins: BTreeMap<String, Origin> = BTreeMap::new();
    for package in &packages {
        let origin = origins.entry(package.origin.clone()).or_default();
        if origin.version.is_empty() {
            origin.version = package.version.clone();
        }
        origin.licences.extend(package.licence.clone());
    }
    for name in [COMMON, INDEX] {
        ensure!(
            !origins.contains_key(name),
            "an Alpine origin is named {name}, which is the name of the licence folder's own {name}; rename the \
             folder in distro/builder/src/licence_files.rs"
        );
    }

    let common = common_texts(variant, &packages, dir)?;

    let overrides_path = variant.path(OVERRIDES);
    let overrides = read_overrides(&overrides_path)?;
    for name in overrides.keys().filter(|name| !origins.contains_key(*name)) {
        crate::tprintln!(
            "[licences] note: {} names {name}, which no locked package comes from; the entry can go",
            overrides_path.display()
        );
    }

    let sources = read_sources(variant)?;
    let mut places: BTreeMap<String, Place> = BTreeMap::new();
    let collected = match &sources {
        Some(sources) => {
            let bundles: BTreeMap<(&str, &str), &SourceEntry> = sources
                .entries
                .iter()
                .filter(|entry| entry.world == "alpine")
                .map(|entry| ((entry.name.as_str(), entry.version.as_str()), entry))
                .collect();
            let work: Vec<(&String, &Origin)> = origins.iter().collect();
            let results = parallel(&work, |(name, origin)| {
                let extra = overrides.get(*name).map(|entry| entry.paths.as_slice()).unwrap_or_default();
                let bundle = bundles.get(&(name.as_str(), origin.version.as_str())).copied();
                harvest_origin(variant, name, &origin.version, bundle, extra, dir)
            });
            for ((name, _), result) in work.into_iter().zip(results) {
                let (files, problems) = result?;
                let place = match (files, problems.is_empty(), overrides.get(name).and_then(|entry| entry.none.clone())) {
                    (true, true, none) => {
                        if none.is_some() {
                            crate::tprintln!(
                                "[licences] note: {name} has licence files now; its `none` in {} can go",
                                overrides_path.display()
                            );
                        }
                        Place::Folder
                    }
                    (_, _, Some(reason)) => Place::None(reason),
                    (partial, _, None) => Place::Gap {
                        why: if problems.is_empty() {
                            "no licence file in its source bundle".into()
                        } else {
                            problems.join("; ")
                        },
                        partial,
                    },
                };
                places.insert(name.clone(), place);
            }
            true
        }
        None => {
            for name in origins.keys() {
                places.insert(name.clone(), Place::NoSources);
            }
            false
        }
    };

    let mut gaps = Vec::new();
    let mut listing = String::new();
    for (name, place) in &places {
        if let Place::Gap { why, .. } = place {
            let licence = origins[name].licence();
            gaps.push(format!("{name} ({licence})"));
            listing.push_str(&format!("  {name} ({licence}): {why}\n"));
        }
    }
    let allowed = std::env::var(GAPS_ENV).as_deref() == Ok("allow");
    let failure = (!gaps.is_empty() && !allowed).then(|| {
        format!(
            "{} AcornOS origins yield no licence file and have no entry in {}:\n{listing}\
             Way forward: look into each origin's distfiles (its source bundle is in .artifacts/store/sha256, \
             named in .artifacts/sources/{}/sources.json) and add `paths = [\"<path inside a distfile, below its \
             root folder>\"]` or `none = \"<reason> (checked <date>)\"` under `[<origin>]` in that file, then \
             rebuild. To build anyway, set {GAPS_ENV}=allow: the gaps are written into INDEX.txt and \
             licences.json, and release publish refuses the build unless it is given \
             --promote-without-sources \"<reason>\".",
            gaps.len(),
            overrides_path.display(),
            variant.id,
        )
    });
    if !collected {
        gaps.push(NO_SOURCES.into());
    }

    let index = index(&packages, &origins, &places, &common, allowed && !listing.is_empty());
    ensure!(
        index.ends_with('\n') && !index.lines().any(|line| line.starts_with("@@@ ")),
        "{INDEX} would break the record format of the license_texts input"
    );
    fs::write(index_file, &index).with_context(|| format!("writing {}", index_file.display()))?;
    Ok(Outcome { records: format!("@@@ {INDEX}\n{index}"), complete: gaps.is_empty(), gaps, failure })
}

/// The locked packages (base and desktop lock, each once), read from their
/// `.PKGINFO` in the download store.
fn packages(variant: &Variant) -> Result<Vec<Package>> {
    let mut seen = BTreeSet::new();
    let mut rows: Vec<LockRow> = Vec::new();
    for flavour in [Flavour::Base, Flavour::Desktop] {
        for row in lock_rows(&preseed_recipe(variant, flavour))? {
            if seen.insert(row.id.clone()) {
                rows.push(row);
            }
        }
    }
    let store = store_dir(&variant.repo_root);
    let results = parallel(&rows, |row| -> Result<Package> {
        let path = store.join(&row.sha256);
        ensure!(path.is_file(), "{} is not in the download store", row.id);
        let info = pkginfo(&path).with_context(|| row.id.clone())?;
        let field = |key: &str| info.get(key).cloned();
        Ok(Package {
            name: row.name.clone(),
            origin: field("origin").or_else(|| field("pkgname")).unwrap_or_else(|| row.name.clone()),
            version: field("pkgver").with_context(|| format!("{}: .PKGINFO has no pkgver", row.id))?,
            licence: field("license").filter(|value| !value.is_empty()),
        })
    });
    let mut packages = Vec::new();
    let mut unread = Vec::new();
    for result in results {
        match result {
            Ok(package) => packages.push(package),
            Err(error) => unread.push(format!("{error:#}")),
        }
    }
    ensure!(
        unread.is_empty(),
        "the licences of these locked packages could not be read from their .PKGINFO, so the licence index \
         would be incomplete: {}. Run the desktop and base preseeds (`cargo xtask build` does) and rebuild.",
        unread.join("; ")
    );
    packages.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(packages)
}

/// The `key = value` lines of an APK's `.PKGINFO` (the first of a repeated
/// key). Read with the host's `tar`, which the build already needs.
fn pkginfo(path: &Path) -> Result<BTreeMap<String, String>> {
    let output = Command::new("tar")
        .arg("-xzOf")
        .arg(path)
        .arg("--occurrence=1")
        .arg(".PKGINFO")
        .stderr(Stdio::null())
        .output()
        .context("running tar")?;
    ensure!(output.status.success(), "{} has no readable .PKGINFO", path.display());
    let mut info = BTreeMap::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        if let Some((key, value)) = line.split_once(" = ") {
            info.entry(key.trim().to_string()).or_insert_with(|| value.trim().to_string());
        }
    }
    Ok(info)
}

/// Copies the generic text of every identifier the packages and the kernel
/// declare to `common/<id>/LICENSE`; returns the identifiers that have one.
fn common_texts(variant: &Variant, packages: &[Package], dir: &Path) -> Result<BTreeSet<String>> {
    let mut ids: BTreeSet<String> = license_ids(KERNEL_LICENSE);
    for package in packages {
        ids.extend(package.licence.as_deref().map(license_ids).unwrap_or_default());
    }
    let texts = variant.repo_root.join("LICENSES");
    let mut held = BTreeSet::new();
    for id in ids {
        if let Some(file) = license_file(&texts, &id) {
            let bytes = fs::read(&file).with_context(|| format!("reading {}", file.display()))?;
            write_file(dir, &[COMMON.into(), id.clone(), "LICENSE".into()], &bytes)?;
            held.insert(id);
        }
    }
    Ok(held)
}

/// The licence identifiers of a package's `license` field: an SPDX expression
/// or, as Alpine writes some, a plain list. The operators and parentheses go;
/// `Public Domain` is one identifier.
fn license_ids(expression: &str) -> BTreeSet<String> {
    let flat = expression.replace(['(', ')', ','], " ").replace("Public Domain", "Public-Domain");
    flat.split_whitespace()
        .filter(|token| !matches!(*token, "AND" | "OR" | "WITH"))
        .map(str::to_string)
        .collect()
}

/// The text the project holds for licence `id`: `LICENSES/<id>.txt`, else that
/// of the id's family without `+`, `-only` or `-or-later`.
fn license_file(dir: &Path, id: &str) -> Option<PathBuf> {
    let safe = |name: &str| {
        !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+' | b'_'))
    };
    let family = id.trim_end_matches('+');
    let family = family.strip_suffix("-or-later").or_else(|| family.strip_suffix("-only")).unwrap_or(family);
    [id, family]
        .into_iter()
        .filter(|name| safe(name))
        .map(|name| dir.join(format!("{name}.txt")))
        .find(|path| path.is_file())
}

fn read_overrides(path: &Path) -> Result<BTreeMap<String, Override>> {
    if !path.is_file() {
        return Ok(BTreeMap::new());
    }
    let text = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let overrides: BTreeMap<String, Override> =
        toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
    for (name, entry) in &overrides {
        ensure!(
            entry.paths.is_empty() != entry.none.is_none(),
            "{}: [{name}] needs exactly one of `paths = [...]` (files inside a distfile) and `none = \"<reason>\"`",
            path.display()
        );
        ensure!(
            entry.none.as_deref().is_none_or(|reason| !reason.trim().is_empty()),
            "{}: [{name}] has an empty `none`; write why the origin has no licence file and when that was checked",
            path.display()
        );
    }
    Ok(overrides)
}

/// `sources.json`, or None when the build collected no sources (the file is
/// missing or says `"skipped": true`).
fn read_sources(variant: &Variant) -> Result<Option<Sources>> {
    let path = state_dir(variant).join("sources.json");
    if !path.is_file() {
        return Ok(None);
    }
    let text = fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let sources: Sources = serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
    if let Some(distro) = &sources.distro {
        ensure!(
            distro == &variant.id,
            "{} is the source list of {distro}, not of {}; collect the sources again (cargo xtask build does)",
            path.display(),
            variant.id
        );
    }
    Ok((!sources.skipped).then_some(sources))
}

/// Harvests one origin into `<dir>/<origin>/`. Returns whether any file was
/// installed and what went wrong (a missing bundle, an unreadable archive, an
/// override path no distfile has); only a failure to write is an error.
fn harvest_origin(
    variant: &Variant,
    origin: &str,
    version: &str,
    bundle: Option<&SourceEntry>,
    extra: &[String],
    dir: &Path,
) -> Result<(bool, Vec<String>)> {
    let Some(entry) = bundle else {
        return Ok((false, vec![format!("sources.json has no bundle of {origin} {version}")]));
    };
    let Some(store) = entry.store.as_deref() else {
        return Ok((false, vec![format!("sources.json names no stored bundle of {origin} {version}")]));
    };
    let path = variant.repo_root.join(store);
    if !path.is_file() {
        return Ok((false, vec![format!("its bundle {store} is not in the store")]));
    }
    let mut problems = Vec::new();
    let (files, found) = match read_bundle(&path, origin, extra) {
        Ok(result) => result,
        Err(error) => return Ok((false, vec![format!("reading its bundle {store}: {error:#}")])),
    };
    for (archive, error) in &files.errors {
        problems.push(format!("{archive}: {error}"));
    }
    for path in extra.iter().filter(|path| !found.contains(*path)) {
        problems.push(format!("the override path {path} is in none of its distfiles"));
    }
    for (relative, bytes) in &files.files {
        let mut components = vec![origin.to_string()];
        components.extend(relative.split('/').map(str::to_string));
        write_file(dir, &components, bytes)?;
    }
    Ok((!files.files.is_empty(), problems))
}

/// The licence files found in one bundle: path under the origin's folder
/// (`aports/<file>` or `<distfile-stem>/<path>`) and bytes, first found kept;
/// and the archives that could not be read, with why.
#[derive(Default)]
struct Found {
    files: BTreeMap<String, Vec<u8>>,
    errors: Vec<(String, String)>,
}

/// Reads the bundle (a plain tar: `<origin>/` with the aports folder and the
/// distfiles). Returns the files and the override paths that were found.
fn read_bundle(bundle: &Path, origin: &str, extra: &[String]) -> Result<(Found, BTreeSet<String>)> {
    let file = fs::File::open(bundle).with_context(|| format!("opening {}", bundle.display()))?;
    let mut archive = tar::Archive::new(io::BufReader::new(file));
    let mut found = Found::default();
    let mut extra_found = BTreeSet::new();
    for entry in archive.entries()? {
        let mut entry = entry?;
        if entry.header().entry_type() != tar::EntryType::Regular {
            continue;
        }
        let components = components(&entry.path_bytes());
        let relative = match components.split_first() {
            Some((first, rest)) if first == origin && !rest.is_empty() => rest,
            _ => components.as_slice(),
        };
        let [name] = relative else { continue };
        if is_licence_name(name) {
            let bytes = read_limited(&mut entry, name)?;
            found.files.entry(format!("{APORTS}/{name}")).or_insert(bytes);
            continue;
        }
        let format = match archive_format(name) {
            Ok(Some(format)) => format,
            Ok(None) => continue,
            Err(error) => {
                found.errors.push((name.clone(), error.to_string()));
                continue;
            }
        };
        match scan_distfile(&mut entry, format.kind, extra) {
            Ok(files) => {
                for (path, bytes) in files {
                    if extra.contains(&path) {
                        extra_found.insert(path.clone());
                    }
                    found.files.entry(format!("{}/{path}", format.stem)).or_insert(bytes);
                }
            }
            Err(error) => found.errors.push((name.clone(), format!("{error:#}"))),
        }
    }
    Ok((found, extra_found))
}

/// Whether a file name is a licence file's.
fn is_licence_name(name: &str) -> bool {
    ["COPYING", "COPYRIGHT", "LICENSE", "LICENCE", "NOTICE", "WHENCE"].iter().any(|stem| {
        name.strip_prefix(stem).is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', '_', '-']))
    })
}

/// The path's components, `.` and empty ones dropped; empty when it climbs
/// (`..`), so such an entry is never used.
fn components(path: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(path);
    let parts: Vec<String> =
        text.split('/').filter(|part| !part.is_empty() && *part != ".").map(str::to_string).collect();
    if parts.iter().any(|part| part == "..") {
        Vec::new()
    } else {
        parts
    }
}

fn read_limited(reader: &mut impl Read, name: &str) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(MAX_FILE + 1).read_to_end(&mut bytes).with_context(|| format!("reading {name}"))?;
    ensure!(bytes.len() as u64 <= MAX_FILE, "{name} is larger than {MAX_FILE} bytes");
    Ok(bytes)
}

#[derive(Clone, Copy)]
enum Compression {
    None,
    Gzip,
    Xz,
    Bzip2,
    Zstd,
    Lzip,
    Lzma,
}

#[derive(Clone, Copy)]
enum Kind {
    Tar(Compression),
    Zip,
}

struct Format {
    kind: Kind,
    stem: String,
}

/// The archive format of a distfile, by its name; None for a file that is no
/// archive (a patch, an init script); an error for an archive format the
/// harvest cannot read.
fn archive_format(name: &str) -> Result<Option<Format>> {
    const SUFFIXES: [(&str, Kind); 15] = [
        (".tar.gz", Kind::Tar(Compression::Gzip)),
        (".tgz", Kind::Tar(Compression::Gzip)),
        (".crate", Kind::Tar(Compression::Gzip)),
        (".tar.xz", Kind::Tar(Compression::Xz)),
        (".txz", Kind::Tar(Compression::Xz)),
        (".tar.bz2", Kind::Tar(Compression::Bzip2)),
        (".tbz2", Kind::Tar(Compression::Bzip2)),
        (".tbz", Kind::Tar(Compression::Bzip2)),
        (".tar.zst", Kind::Tar(Compression::Zstd)),
        (".tzst", Kind::Tar(Compression::Zstd)),
        (".tar.lz", Kind::Tar(Compression::Lzip)),
        (".tar.lzma", Kind::Tar(Compression::Lzma)),
        (".tlz", Kind::Tar(Compression::Lzma)),
        (".tar", Kind::Tar(Compression::None)),
        (".zip", Kind::Zip),
    ];
    let lower = name.to_ascii_lowercase();
    for (suffix, kind) in SUFFIXES {
        if lower.ends_with(suffix) && lower.len() > suffix.len() {
            return Ok(Some(Format { kind, stem: name[..name.len() - suffix.len()].to_string() }));
        }
    }
    // `x.tar.<anything>` is a compressed tar (but `x.tar.gz.sig` is not);
    // 7z, rar and cpio are archives too.
    let unreadable =
        lower.rsplit('.').nth(1) == Some("tar") || [".7z", ".rar", ".cpio"].iter().any(|s| lower.ends_with(s));
    ensure!(
        !unreadable,
        "an archive format the licence harvest cannot read (it reads tar, plain or compressed with gzip, xz, \
         bzip2, zstd, lzip or lzma, and zip); teach distro/builder/src/licence_files.rs the format, or give the \
         origin `paths` or `none` in the override file"
    );
    Ok(None)
}

/// The licence files of one distfile archive, by path below its root folder.
fn scan_distfile(reader: &mut impl Read, kind: Kind, extra: &[String]) -> Result<Vec<(String, Vec<u8>)>> {
    let mut collect = Collect { extra, ..Collect::default() };
    match kind {
        Kind::Tar(compression) => {
            let decoded = decompress(reader, compression)?;
            let mut archive = tar::Archive::new(decoded);
            for entry in archive.entries().context("reading the tar")? {
                let mut entry = entry.context("reading the tar")?;
                let kind = entry.header().entry_type();
                let path = components(&entry.path_bytes());
                if matches!(kind, tar::EntryType::XGlobalHeader | tar::EntryType::XHeader) || path.is_empty() {
                    continue;
                }
                if !collect.note(&path, kind.is_dir()) {
                    continue;
                }
                let body = match kind {
                    tar::EntryType::Regular | tar::EntryType::Continuous => {
                        Body::Bytes(read_limited(&mut entry, &path.join("/"))?)
                    }
                    tar::EntryType::Symlink => match entry.link_name_bytes() {
                        Some(target) => Body::Symlink(String::from_utf8_lossy(&target).into_owned()),
                        None => continue,
                    },
                    tar::EntryType::Link => match entry.link_name_bytes() {
                        Some(target) => Body::Hardlink(components(&target)),
                        None => continue,
                    },
                    _ => continue,
                };
                collect.items.push((path, body));
            }
        }
        Kind::Zip => {
            // The zip reader seeks, so the archive goes to a temporary file.
            let mut file = tempfile::tempfile().context("creating a temporary file")?;
            io::copy(reader, &mut file).context("copying the zip out of the bundle")?;
            file.rewind()?;
            let mut archive = zip::ZipArchive::new(file).context("reading the zip")?;
            for index in 0..archive.len() {
                let mut entry = archive.by_index(index).context("reading the zip")?;
                let Some(name) = entry.enclosed_name() else { continue };
                let path = components(name.as_os_str().as_encoded_bytes());
                if path.is_empty() || !collect.note(&path, entry.is_dir()) {
                    continue;
                }
                let symlink = entry.is_symlink();
                let bytes = read_limited(&mut entry, &path.join("/"))?;
                let body = if symlink { Body::Symlink(String::from_utf8_lossy(&bytes).into_owned()) } else { Body::Bytes(bytes) };
                collect.items.push((path, body));
            }
        }
    }
    Ok(collect.finish())
}

/// The decompressed stream of a tar distfile.
fn decompress<'a, R: Read + 'a>(reader: &'a mut R, compression: Compression) -> Result<Box<dyn Read + 'a>> {
    Ok(match compression {
        Compression::None => Box::new(reader),
        Compression::Gzip => Box::new(flate2::read::MultiGzDecoder::new(reader)),
        Compression::Xz => Box::new(xz2::read::XzDecoder::new_multi_decoder(reader)),
        Compression::Bzip2 => Box::new(bzip2::read::MultiBzDecoder::new(reader)),
        Compression::Zstd => Box::new(zstd::stream::read::Decoder::new(reader).context("starting zstd")?),
        Compression::Lzma => Box::new(xz2::read::XzDecoder::new_stream(
            reader,
            xz2::stream::Stream::new_lzma_decoder(u64::MAX).context("starting lzma")?,
        )),
        Compression::Lzip => {
            // An lzip member is a raw LZMA stream (lc 3, lp 0, pb 2, with an
            // end marker) behind a 6-byte header: given the `.lzma` header
            // it stands for, liblzma decodes it. The tar ends before the
            // member's trailer is reached.
            let mut header = [0u8; 6];
            reader.read_exact(&mut header).context("reading the lzip header")?;
            ensure!(&header[..4] == b"LZIP" && header[4] == 1, "not an lzip (version 1) file");
            let exponent = u32::from(header[5] & 0x1f);
            ensure!((12..=29).contains(&exponent), "lzip dictionary size out of range");
            let size = (1u32 << exponent) - (1u32 << exponent) / 16 * u32::from(header[5] >> 5);
            let mut lzma = vec![0x5d];
            lzma.extend_from_slice(&size.to_le_bytes());
            lzma.extend_from_slice(&[0xff; 8]);
            Box::new(xz2::read::XzDecoder::new_stream(
                io::Cursor::new(lzma).chain(reader),
                xz2::stream::Stream::new_lzma_decoder(u64::MAX).context("starting lzma")?,
            ))
        }
    })
}

enum Body {
    Bytes(Vec<u8>),
    /// A symbolic link's target, relative to its folder.
    Symlink(String),
    /// A hard link's target, an archive path.
    Hardlink(Vec<String>),
}

/// The candidate files of one archive. Whether the archive has one root
/// folder is known only at its end, so every entry that is wanted under
/// either reading is kept until then.
#[derive(Default)]
struct Collect<'a> {
    extra: &'a [String],
    items: Vec<(Vec<String>, Body)>,
    roots: BTreeSet<String>,
    /// A file at the archive's top: it has no single root folder.
    loose: bool,
}

impl Collect<'_> {
    /// Notes an entry; true when it is a candidate to keep.
    fn note(&mut self, path: &[String], is_dir: bool) -> bool {
        self.roots.insert(path[0].clone());
        if path.len() == 1 && !is_dir {
            self.loose = true;
        }
        !is_dir && (self.wanted(path) || (path.len() > 1 && self.wanted(&path[1..])))
    }

    /// A path below the archive's top: a licence-named file there, anything
    /// under `LICENSES/`, or an override path.
    fn wanted(&self, relative: &[String]) -> bool {
        match relative {
            [name] if is_licence_name(name) => true,
            [first, _, ..] if first == "LICENSES" => true,
            _ => self.extra.contains(&relative.join("/")),
        }
    }

    fn finish(self) -> Vec<(String, Vec<u8>)> {
        let strip = usize::from(self.roots.len() == 1 && !self.loose);
        let bytes: BTreeMap<&[String], &Vec<u8>> = self
            .items
            .iter()
            .filter_map(|(path, body)| match body {
                Body::Bytes(bytes) => Some((path.as_slice(), bytes)),
                _ => None,
            })
            .collect();
        let mut files = Vec::new();
        for (path, body) in &self.items {
            let relative = &path[strip.min(path.len())..];
            if relative.is_empty() || !self.wanted(relative) {
                continue;
            }
            let content = match body {
                Body::Bytes(content) => Some(content),
                Body::Symlink(target) => {
                    let mut joined = path[..path.len() - 1].join("/");
                    joined.push('/');
                    joined.push_str(target);
                    let target = if target.starts_with('/') { Vec::new() } else { resolve(&joined) };
                    bytes.get(target.as_slice()).copied()
                }
                Body::Hardlink(target) => bytes.get(target.as_slice()).copied(),
            };
            if let Some(content) = content {
                files.push((relative.join("/"), content.clone()));
            }
        }
        files
    }
}

/// A relative path with `..` applied; empty when it climbs out.
fn resolve(path: &str) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.pop().is_none() {
                    return Vec::new();
                }
            }
            _ => parts.push(part.to_string()),
        }
    }
    parts
}

/// `INDEX.txt`: one line per installed package.
fn index(
    packages: &[Package],
    origins: &BTreeMap<String, Origin>,
    places: &BTreeMap<String, Place>,
    common: &BTreeSet<String>,
    gaps_allowed: bool,
) -> String {
    let one_line = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut text = String::from(
        "# The licence files of this system's packages, taken from their source packages.\n\
         # One line per installed package, tab separated: the package, its origin (the Alpine source\n\
         # package it is built from), the licence it declares, and where its licence files are: a folder\n\
         # here (<origin>/aports/ holds the files of the APKBUILD folder, <origin>/<distfile>/ those of\n\
         # each upstream archive), or `none: <reason>` where upstream ships none (checked by hand), or\n\
         # `missing: <why>`.\n\
         # The generic texts of the declared licences are in common/<identifier>/LICENSE.\n",
    );
    if gaps_allowed {
        text.push_str(&format!(
            "# Built with {GAPS_ENV}=allow: the packages marked `missing` have no licence file here.\n"
        ));
    }
    for package in packages {
        let place = match &places[&package.origin] {
            Place::Folder => format!("/usr/share/licenses/{}/", package.origin),
            Place::None(reason) => format!("none: {}", one_line(reason)),
            Place::Gap { why, partial: true } => {
                format!("/usr/share/licenses/{}/ (incomplete: {})", package.origin, one_line(why))
            }
            Place::Gap { why, partial: false } => format!("missing: {}", one_line(why)),
            Place::NoSources => format!("missing: {NO_SOURCES}; generic texts in /usr/share/licenses/{COMMON}/"),
        };
        let licence = package.licence.as_deref().map(one_line).unwrap_or_else(|| origins[&package.origin].licence());
        text.push_str(&format!("{}\t{}\t{licence}\t{place}\n", package.name, package.origin));
    }
    let kernel: Vec<String> = license_ids(KERNEL_LICENSE)
        .into_iter()
        .filter(|id| common.contains(id))
        .map(|id| format!("/usr/share/licenses/{COMMON}/{id}/"))
        .collect();
    text.push_str(&format!("linux\tkernel.org\t{KERNEL_LICENSE}\t{}\n", kernel.join(" ")));
    text
}

/// Runs `work` on every item, on as many threads as the host has (at most
/// 16), and returns the results in the items' order.
fn parallel<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(1, 16).min(items.len().max(1));
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<Option<R>>> = Mutex::new((0..items.len()).map(|_| None).collect());
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| loop {
                let index = next.fetch_add(1, Ordering::Relaxed);
                let Some(item) = items.get(index) else { break };
                let result = work(item);
                results.lock().unwrap_or_else(|poison| poison.into_inner())[index] = Some(result);
            });
        }
    });
    results
        .into_inner()
        .unwrap_or_else(|poison| poison.into_inner())
        .into_iter()
        .map(|result| result.expect("every item was worked on"))
        .collect()
}

/// Creates `dir` and its missing parents, each 0755 whatever the umask.
fn make_dir(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o755))
        .with_context(|| format!("setting the mode of {}", dir.display()))
}

/// Writes `bytes` to `<dir>/<components...>` as a 0644 file, folders 0755;
/// an existing file is kept (the first found wins).
fn write_file(dir: &Path, components: &[String], bytes: &[u8]) -> Result<()> {
    let mut path = dir.to_path_buf();
    for (index, component) in components.iter().enumerate() {
        path.push(component);
        if index + 1 < components.len() && !path.is_dir() {
            make_dir(&path)?;
        }
    }
    if path.exists() {
        return Ok(());
    }
    fs::write(&path, bytes).with_context(|| format!("writing {}", path.display()))?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644))
        .with_context(|| format!("setting the mode of {}", path.display()))
}

/// A digest of the folder's file list and bytes. Files are read and
/// hashed in parallel (per-file digest), then combined in sorted order.
fn digest(dir: &Path) -> Result<String> {
    use sha2::{Digest, Sha256};
    let mut files = Vec::new();
    for entry in walkdir::WalkDir::new(dir).sort_by_file_name() {
        let entry = entry?;
        if entry.file_type().is_file() {
            files.push(entry.path().to_path_buf());
        }
    }
    let hashed = parallel(&files, |path| -> Result<(Vec<u8>, u64, String)> {
        let relative = path
            .strip_prefix(dir)
            .context("licence file outside its folder")?
            .as_os_str()
            .as_encoded_bytes()
            .to_owned();
        let bytes = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        let mut file_hash = Sha256::new();
        file_hash.update(&bytes);
        Ok((
            relative,
            bytes.len() as u64,
            file_hash.finalize().iter().map(|b| format!("{b:02x}")).collect(),
        ))
    });
    let mut hash = Sha256::new();
    for item in hashed {
        let (relative, len, file_digest) = item?;
        hash.update(&relative);
        hash.update([0]);
        hash.update(len.to_le_bytes());
        hash.update(file_digest.as_bytes());
    }
    Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}
