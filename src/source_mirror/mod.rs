//! The source store of a release (docs/production-readiness-designs/
//! 04-source-and-licence-compliance.md, sections 1 to 3).
//!
//! Every build collects one source file per entry of its `SOURCES.txt` into
//! the builder's content-addressed store `.artifacts/store/sha256/<sha256>`,
//! and writes `.artifacts/sources/<distro>/sources.json` (schema 1): each
//! entry with its licences, upstream URLs, SHA-256, size, store path, asset
//! name and the mirror URL it has in the public repository
//! `LevitateOS/sources` (GitHub release assets in "bucket" releases, with
//! `index.tsv` as its index). The mirror URL is known before any upload: the
//! first `index.tsv` line of that SHA-256 when there is one (`indexed`), else
//! the asset in this release's bucket (`planned`), so `SOURCES.txt` is final
//! at build time. `cargo xtask release sources` uploads what is planned.
//!
//! The worlds (one module each): Fedora source RPMs ([`fedora`]), Alpine
//! origin bundles ([`alpine`]), Recipe's Rocky runtime images ([`rocky`]),
//! and the kernel, the initramfs busybox, the recipes' pinned sources and the
//! release's build scripts ([`others`]). A file already in the store (by its
//! SHA-256, or by its asset name in this checkout's record or in `index.tsv`)
//! is not fetched again. The project's own repositories stay out.
//!
//! A source that cannot be collected is one line in `missing`, with the way
//! forward; the build then stops after writing `sources.json` as incomplete.
//! `--no-sources` skips the step: `sources.json` says `"skipped": true`.

mod alpine;
mod backfill;
mod fedora;
mod fetch;
mod others;
mod rocky;
mod tarball;

pub use backfill::backfill_cmd;
pub(crate) use rocky::runtime_sources_txt;

use anyhow::{bail, Context, Result};
use distro_contract::profile::{Flavour, PackageBackend};
use distro_contract::Variant;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use fetch::Store;

/// The public repository of the source store, and where its assets are served.
pub(crate) const STORE_URL: &str = "https://github.com/LevitateOS/sources";
const ASSET_BASE: &str = "https://github.com/LevitateOS/sources/releases/download";
const INDEX_URL: &str = "https://raw.githubusercontent.com/LevitateOS/sources/main/index.tsv";
/// The local copy of `index.tsv`, refreshed when a collection starts.
const LOCAL_INDEX: &str = ".artifacts/sources/index.tsv";
/// What this checkout collected before: asset name to SHA-256, size,
/// signature and upstream URLs (bundles and source RPMs have no pinned hash).
const RECORD: &str = ".artifacts/sources/collected.tsv";
/// A bucket takes this many assets; then `-2`, `-3` ...
const BUCKET_ASSETS: usize = 900;
/// A file over 2 GiB is uploaded in parts of 2000000000 bytes.
const SPLIT_OVER: u64 = 2_147_483_648;
const PART_BYTES: u64 = 2_000_000_000;
/// The collection's file name.
pub(crate) const SOURCES_JSON: &str = "sources.json";

/// The `SOURCES.txt` groups, in the order the list gives them.
pub(crate) mod group {
    pub const KERNEL: &str = "kernel";
    pub const BUSYBOX: &str = "initramfs-busybox";
    pub const RECIPES: &str = "components-built-from-pinned-sources";
    pub const BUILD: &str = "build-scripts";
    pub const BUN: &str = "bun-runtime";
    pub const ROCKY: &str = "rocky-runtime-source-packages";
    pub const FEDORA: &str = "fedora-source-packages";
    pub const ALPINE: &str = "alpine-source-packages";
    pub const ORDER: [&str; 8] = [KERNEL, BUSYBOX, RECIPES, BUN, BUILD, ROCKY, FEDORA, ALPINE];
}

static NO_SOURCES: AtomicBool = AtomicBool::new(false);

/// This build skips the source step (`--no-sources`): it cannot be published.
pub fn select_no_sources() {
    NO_SOURCES.store(true, Ordering::SeqCst);
}

fn no_sources() -> bool {
    NO_SOURCES.load(Ordering::SeqCst)
}

/// One entry of `sources.json`: one mirrored file, the complete source of one
/// `SOURCES.txt` row.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub(crate) struct Entry {
    pub group: String,
    pub world: String,
    pub name: String,
    pub version: String,
    pub licences: Vec<String>,
    pub upstream: Vec<String>,
    pub sha256: String,
    pub size: u64,
    pub store: String,
    pub asset: String,
    pub parts: u64,
    pub bucket: String,
    pub mirror_url: String,
    pub state: String,
    pub signature: Option<String>,
    pub packages: Vec<String>,
}

/// A dated exception to a source's pinned hash: the published file was
/// regenerated, so its bytes are not the pinned ones while its unpacked
/// contents are. See [`alpine::DISTFILE_EXCEPTIONS`].
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub(crate) struct SourceException {
    /// The date the exception was verified, `YYYY-MM-DD`.
    pub date: String,
    pub file: String,
    /// The hash the pin (the APKBUILD's `sha512sums=`) names.
    pub expected_sha512: String,
    /// The hash the mirror serves now.
    pub actual_sha512: String,
    pub reason: String,
}

/// `sources.json`, schema 1.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub(crate) struct Collection {
    pub schema: u32,
    pub os: String,
    pub serial: u64,
    pub distro: String,
    pub superproject: String,
    pub recipes: String,
    pub complete: bool,
    pub skipped: bool,
    pub missing: Vec<String>,
    pub licences_complete: bool,
    pub licence_gaps: Vec<String>,
    /// Dated source exceptions this collection used, each an exact
    /// file/expected/actual hash match.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exceptions: Vec<SourceException>,
    pub entries: Vec<Entry>,
}

/// Where `distro`'s newest collection is.
pub(crate) fn collection_path(repo: &Path, distro: &str) -> PathBuf {
    repo.join(".artifacts/sources").join(distro).join(SOURCES_JSON)
}

impl Collection {
    pub(crate) fn read(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let collection: Self =
            serde_json::from_str(&text).with_context(|| format!("{} is not a sources.json", path.display()))?;
        anyhow::ensure!(collection.schema == 1, "{} has schema {}, not 1", path.display(), collection.schema);
        Ok(collection)
    }

    /// The licence facts of the harvest (`licences.json`, written during the
    /// system part): `false` with one gap when it did not run.
    pub(crate) fn refresh_licences(&mut self, repo: &Path) {
        let path = repo.join(".artifacts/sources").join(&self.distro).join("licences.json");
        let read = std::fs::read(&path).ok().and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
        match read {
            Some(value) => {
                self.licences_complete = value["complete"].as_bool().unwrap_or(false);
                self.licence_gaps = value["gaps"]
                    .as_array()
                    .map(|gaps| gaps.iter().filter_map(|g| g.as_str().map(str::to_string)).collect())
                    .unwrap_or_default();
            }
            None => {
                self.licences_complete = false;
                self.licence_gaps = vec!["licence harvest did not run".into()];
            }
        }
    }

    pub(crate) fn write(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        let mut text = serde_json::to_string_pretty(self)?;
        text.push('\n');
        distro_contract::runs::write_atomic(path, text.as_bytes()).with_context(|| format!("writing {}", path.display()))
    }
}

/// How an entry's file is obtained.
enum How {
    /// A source RPM, from the candidate URLs in order ([`fedora::Srpm`]).
    Srpm(fedora::Srpm),
    /// A file pinned by URL and SHA-256.
    Pinned { url: String, sha256: String },
    /// `git archive` of a pinned commit.
    Git { url: String, commit: String, name: String },
    /// An Alpine origin bundle.
    Alpine(alpine::Origin),
    /// The release's build scripts.
    Build(others::BuildTar),
}

/// Writes the `git archive` tar of `commit` of `url` to `out` (the fetched tree is
/// kept in `.artifacts/cache/git`).
pub(crate) fn archive_commit(repo: &Path, url: &str, commit: &str, name: &str, out: &Path) -> Result<()> {
    let file = std::fs::File::create(out).with_context(|| format!("creating {}", out.display()))?;
    others::archive_into(repo, url, commit, name, file)
}

/// An entry before its file is collected.
struct Want {
    group: &'static str,
    world: &'static str,
    name: String,
    version: String,
    licences: BTreeSet<String>,
    upstream: Vec<String>,
    asset: String,
    packages: BTreeSet<String>,
    signature: Option<String>,
    how: How,
}

impl Want {
    fn label(&self) -> String {
        format!("{} {} {}", self.world, self.name, self.version)
    }
}

/// A collected file.
#[derive(Clone)]
struct Got {
    sha256: String,
    size: u64,
    signature: Option<String>,
    /// The URLs it came from upstream, when they differ from the want's.
    upstream: Vec<String>,
}

/// One `collected.tsv` line.
#[derive(Clone)]
struct Record {
    sha256: String,
    size: u64,
    signature: Option<String>,
    upstream: Vec<String>,
}

/// What this checkout collected before, by asset name ([`RECORD`]).
struct Records {
    path: PathBuf,
    map: BTreeMap<String, Record>,
}

impl Records {
    fn load(repo: &Path) -> Self {
        let path = repo.join(RECORD);
        let mut map = BTreeMap::new();
        for line in std::fs::read_to_string(&path).unwrap_or_default().lines() {
            let fields: Vec<&str> = line.split('\t').collect();
            let [asset, sha256, size, signature, upstream] = fields.as_slice() else { continue };
            let Ok(size) = size.parse() else { continue };
            map.insert(
                asset.to_string(),
                Record {
                    sha256: sha256.to_string(),
                    size,
                    signature: Some(signature.to_string()).filter(|s| s != "-"),
                    upstream: upstream.split(' ').filter(|u| !u.is_empty()).map(str::to_string).collect(),
                },
            );
        }
        Self { path, map }
    }

    fn put(&mut self, asset: &str, got: &Got) -> Result<()> {
        use std::io::Write;
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .with_context(|| format!("opening {}", self.path.display()))?;
        writeln!(
            file,
            "{asset}\t{}\t{}\t{}\t{}",
            got.sha256,
            got.size,
            got.signature.as_deref().unwrap_or("-"),
            got.upstream.join(" ")
        )?;
        self.map.insert(
            asset.to_string(),
            Record { sha256: got.sha256.clone(), size: got.size, signature: got.signature.clone(), upstream: got.upstream.clone() },
        );
        Ok(())
    }
}

/// One `index.tsv` line: a stored copy in a bucket.
#[derive(Clone, Debug)]
pub(crate) struct IndexRow {
    pub sha256: String,
    pub size: u64,
    /// The asset, or its parts in order.
    pub assets: Vec<String>,
    pub bucket: String,
}

impl IndexRow {
    /// The asset name without a `.part-NN` suffix.
    pub fn asset(&self) -> String {
        let first = self.assets.first().cloned().unwrap_or_default();
        match first.strip_suffix(".part-01") {
            Some(base) if self.assets.len() > 1 => base.to_string(),
            _ => first,
        }
    }

    pub fn urls(&self) -> Vec<String> {
        self.assets.iter().map(|asset| format!("{ASSET_BASE}/{}/{asset}", self.bucket)).collect()
    }
}

/// The source store's index.
#[derive(Default)]
pub(crate) struct Index {
    rows: Vec<IndexRow>,
}

impl Index {
    fn parse(text: &str) -> Self {
        let rows = text
            .lines()
            .filter(|line| !line.starts_with('#') && !line.trim().is_empty())
            .filter_map(|line| {
                let fields: Vec<&str> = line.split('\t').collect();
                let [sha256, size, assets, bucket, ..] = fields.as_slice() else { return None };
                Some(IndexRow {
                    sha256: sha256.to_string(),
                    size: size.parse().ok()?,
                    assets: assets.split(',').map(str::to_string).collect(),
                    bucket: bucket.to_string(),
                })
            })
            .collect();
        Self { rows }
    }

    pub(crate) fn by_sha(&self, sha256: &str) -> Option<&IndexRow> {
        self.rows.iter().find(|row| row.sha256 == sha256)
    }

    fn by_asset(&self, asset: &str) -> Option<&IndexRow> {
        self.rows.iter().find(|row| row.asset() == asset)
    }

    /// Whether bucket `bucket` already holds asset `asset` (whole or in parts).
    fn taken(&self, bucket: &str, asset: &str) -> bool {
        self.rows.iter().any(|row| row.bucket == bucket && row.asset() == asset)
    }

    /// The assets each bucket holds.
    fn counts(&self) -> BTreeMap<String, usize> {
        let mut counts = BTreeMap::new();
        for row in &self.rows {
            *counts.entry(row.bucket.clone()).or_default() += row.assets.len();
        }
        counts
    }
}

/// `index.tsv` of `LevitateOS/sources`, refreshed into [`LOCAL_INDEX`]. A 404
/// is an empty index (the repository or the file does not exist yet); another
/// failure falls back to the local copy, and stops when there is none.
pub(crate) fn refresh_index(repo: &Path) -> Result<Index> {
    let local = repo.join(LOCAL_INDEX);
    match fetch::fetch_text(INDEX_URL) {
        Ok(Some(text)) => {
            if let Some(dir) = local.parent() {
                std::fs::create_dir_all(dir)?;
            }
            distro_contract::runs::write_atomic(&local, text.as_bytes())
                .with_context(|| format!("writing {}", local.display()))?;
            Ok(Index::parse(&text))
        }
        Ok(None) => {
            crate::tprintln!("[sources] {INDEX_URL} answers 404: the source store has no index yet, so every source is planned");
            Ok(Index::default())
        }
        Err(error) => match std::fs::read_to_string(&local) {
            Ok(text) => {
                crate::tprintln!("[sources] warning: {error:#}; using the local copy {}", local.display());
                Ok(Index::parse(&text))
            }
            Err(_) => bail!(
                "the source store's index could not be read ({error:#}) and there is no local copy at {}. \
                 Way forward: retry when GitHub answers, or build with --no-sources (the image cannot be published)",
                local.display()
            ),
        },
    }
}

/// The state of one collection run.
struct Ctx<'a> {
    repo: &'a Path,
    distro: String,
    store: Store,
    records: Records,
    index: Index,
    /// Plan only: nothing is downloaded but small metadata.
    plan: bool,
    missing: Vec<String>,
    /// The dated source exceptions this run used ([`SourceException`]).
    exceptions: Vec<SourceException>,
    /// The SHA-512 of store files, read once when a distfile is looked up by it.
    sha512: Option<BTreeMap<String, String>>,
}

impl<'a> Ctx<'a> {
    fn new(repo: &'a Path, distro: &str, plan: bool) -> Result<Self> {
        Ok(Self {
            repo,
            distro: distro.to_string(),
            store: Store::new(repo)?,
            records: Records::load(repo),
            index: refresh_index(repo)?,
            plan,
            missing: Vec::new(),
            exceptions: Vec::new(),
            sha512: None,
        })
    }

    /// Records that `want` could not be collected.
    fn fail(&mut self, label: &str, reason: &str, way: &str) {
        self.missing.push(format!("{label}: {reason}. Way forward: {way}"));
    }

    /// The way forward for a source that could not be fetched.
    fn way(&self, relock: &str) -> String {
        format!(
            "{relock}, add the file to the store by hand (cargo xtask release sources --add FILE), or build with \
             --no-sources (the image cannot be published)"
        )
    }

    /// The store copy of `asset` without fetching it upstream: by its pinned
    /// SHA-256, by this checkout's record of the asset, or downloaded from the
    /// source store when `index.tsv` lists it. `None` when none has it (and,
    /// planning, when only the source store has it).
    fn known(&mut self, asset: &str, sha256: Option<&str>) -> Result<Option<Got>> {
        if let Some(sha) = sha256 {
            if self.store.has(sha, None) {
                let record = self.records.map.get(asset).filter(|r| r.sha256 == sha);
                let size = std::fs::metadata(self.store.path(sha))?.len();
                return Ok(Some(Got {
                    sha256: sha.to_string(),
                    size,
                    signature: record.and_then(|r| r.signature.clone()),
                    upstream: record.map(|r| r.upstream.clone()).unwrap_or_default(),
                }));
            }
        }
        if let Some(record) = self.records.map.get(asset) {
            if sha256.is_none_or(|sha| sha == record.sha256) && self.store.has(&record.sha256, Some(record.size)) {
                return Ok(Some(Got {
                    sha256: record.sha256.clone(),
                    size: record.size,
                    signature: record.signature.clone(),
                    upstream: record.upstream.clone(),
                }));
            }
        }
        let row = match sha256 {
            Some(sha) => self.index.by_sha(sha),
            None => self.index.by_asset(asset),
        };
        let Some(row) = row.cloned() else { return Ok(None) };
        if self.store.has(&row.sha256, Some(row.size)) {
            return Ok(Some(Got { sha256: row.sha256, size: row.size, signature: None, upstream: Vec::new() }));
        }
        if self.plan {
            return Ok(None);
        }
        let temp = self.store.temp()?;
        {
            use std::io::Write;
            let mut out = std::fs::OpenOptions::new().append(true).open(temp.path())?;
            for url in row.urls() {
                let part = self.store.temp()?;
                if let Err(reason) = fetch::download(&url, part.path()) {
                    crate::tprintln!("[sources] warning: {url}: {reason}; fetching {asset} upstream instead");
                    return Ok(None);
                }
                std::io::copy(&mut std::fs::File::open(part.path())?, &mut out)?;
            }
            out.flush()?;
        }
        let (sha, size) = crate::parts::file_sha256(temp.path())?;
        if sha != row.sha256 {
            crate::tprintln!("[sources] warning: the source store's {asset} has SHA-256 {sha}, its index says {}; fetching it upstream", row.sha256);
            return Ok(None);
        }
        self.store.add(temp)?;
        Ok(Some(Got { sha256: sha, size, signature: None, upstream: Vec::new() }))
    }

    /// The store file whose SHA-512 is `sha512`, if any (files added by hand
    /// with `release sources --add` are found this way). The store is hashed
    /// once per run, and only when a distfile is missing upstream.
    fn by_sha512(&mut self, sha512: &str) -> Result<Option<String>> {
        if self.sha512.is_none() {
            let cache = self.repo.join(".artifacts/sources/sha512.tsv");
            let mut known: BTreeMap<String, String> = std::fs::read_to_string(&cache)
                .unwrap_or_default()
                .lines()
                .filter_map(|line| line.split_once('\t').map(|(a, b)| (b.to_string(), a.to_string())))
                .collect();
            let mut text = String::new();
            for entry in std::fs::read_dir(self.store.dir())? {
                let entry = entry?;
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') || known.values().any(|sha256| *sha256 == name) || !entry.file_type()?.is_file() {
                    continue;
                }
                let sum = fetch::sha512_file(&entry.path())?;
                text.push_str(&format!("{name}\t{sum}\n"));
                known.insert(sum, name);
            }
            if !text.is_empty() {
                use std::io::Write;
                std::fs::OpenOptions::new().create(true).append(true).open(&cache)?.write_all(text.as_bytes())?;
            }
            self.sha512 = Some(known);
        }
        Ok(self.sha512.as_ref().and_then(|map| map.get(sha512)).cloned())
    }
}

/// The OS (`os_id`) of a variant and the bucket a new file of this build goes to.
fn bucket_base(variant: &Variant, serial: u64) -> String {
    format!("bucket-{}-{serial}", variant.contract.identity.os_id)
}

/// Gives every entry its mirror URL: the first `index.tsv` copy of its
/// SHA-256 (`indexed`), else `planned` in this release's bucket, the next
/// overflow bucket once one holds [`BUCKET_ASSETS`] (counting the index's
/// copies and this plan's). A SHA-256 planned twice shares one asset. A name
/// the bucket already holds for another SHA-256 (in `index.tsv` or earlier in
/// this plan) gets the next free `<asset>.<k>`, k = 2, 3, ..., the form the
/// uploader (xtask release sources) expects.
fn assign_urls(entries: &mut [Entry], index: &Index, base: &str) {
    let mut counts = index.counts();
    let mut planned: BTreeMap<String, (String, String)> = BTreeMap::new();
    let mut names: BTreeSet<(String, String)> = BTreeSet::new();
    for entry in entries.iter_mut() {
        entry.parts = if entry.size > SPLIT_OVER { entry.size.div_ceil(PART_BYTES) } else { 0 };
        if let Some(row) = index.by_sha(&entry.sha256) {
            entry.asset = row.asset();
            entry.bucket = row.bucket.clone();
            entry.mirror_url = row.urls().join(",");
            entry.parts = if row.assets.len() > 1 { row.assets.len() as u64 } else { 0 };
            entry.state = "indexed".into();
            continue;
        }
        let (bucket, asset) = match planned.get(&entry.sha256) {
            Some(existing) => existing.clone(),
            None => {
                let needed = entry.parts.max(1) as usize;
                let mut k = 1;
                let bucket = loop {
                    let tag = if k == 1 { base.to_string() } else { format!("{base}-{k}") };
                    let count = counts.entry(tag.clone()).or_default();
                    if *count + needed <= BUCKET_ASSETS {
                        *count += needed;
                        break tag;
                    }
                    k += 1;
                };
                let taken = |name: &str| index.taken(&bucket, name) || names.contains(&(bucket.clone(), name.to_string()));
                let mut asset = entry.asset.clone();
                let mut k = 2;
                while taken(&asset) {
                    asset = format!("{}.{k}", entry.asset);
                    k += 1;
                }
                names.insert((bucket.clone(), asset.clone()));
                planned.insert(entry.sha256.clone(), (bucket.clone(), asset.clone()));
                (bucket, asset)
            }
        };
        entry.asset = asset;
        entry.bucket = bucket;
        let url = format!("{ASSET_BASE}/{}/{}", entry.bucket, entry.asset);
        entry.mirror_url = if entry.parts > 0 {
            (1..=entry.parts).map(|k| format!("{url}.part-{k:02}")).collect::<Vec<_>>().join(",")
        } else {
            url
        };
        entry.state = "planned".into();
    }
}

/// GitHub stores release assets with `^` and `~` replaced by `.`, and the
/// planned mirror URL must name what the store holds; `+` is preserved.
pub(super) fn sanitize_asset(name: &str) -> String {
    name.chars().map(|c| if c == '^' || c == '~' { '.' } else { c }).collect()
}

/// The file extension of a download (`tar.xz`, `tar.gz`, `zip`, ...).
fn extension(file: &str) -> String {
    for compound in ["tar.gz", "tar.bz2", "tar.xz", "tar.zst", "tar.lz", "tar.lzma", "tar.Z"] {
        if file.ends_with(&format!(".{compound}")) {
            return compound.to_string();
        }
    }
    match file.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() && ext.len() <= 8 && !ext.contains('/') => ext.to_string(),
        _ => "bin".to_string(),
    }
}

/// The superproject's commit and the `recipes/` submodule commit it records.
fn commits(repo: &Path) -> Result<(String, String)> {
    let head = fetch::git_text(repo, &["rev-parse", "HEAD"])?;
    let recipes = gitlink(repo, &head, "recipes")?;
    Ok((head, recipes))
}

/// The commit a superproject commit records for submodule `path`.
fn gitlink(repo: &Path, commit: &str, path: &str) -> Result<String> {
    let line = fetch::git_text(repo, &["ls-tree", commit, path])?;
    let mut words = line.split_whitespace();
    match (words.next(), words.next(), words.next()) {
        (Some("160000"), Some("commit"), Some(sha)) => Ok(sha.to_string()),
        _ => bail!("{commit} records no submodule at {path}"),
    }
}

/// Every source of `variant`'s release, before collection.
fn wants(ctx: &mut Ctx, variant: &Variant) -> Result<Vec<Want>> {
    let mut wants = Vec::new();
    wants.extend(others::kernel(variant)?);
    wants.extend(others::recipe_sources(ctx, variant)?);
    match others::bun(ctx, &variant.repo_root) {
        Ok(bun) => wants.extend(bun),
        Err(error) => {
            let way = ctx.way("check that bun-toolchain.rhai pins a released Bun version and that GitHub answers");
            ctx.fail("bun runtime", &format!("its source could not be named: {error:#}"), &way);
        }
    }
    wants.extend(others::core_utilities(ctx)?);
    wants.extend(others::sudo(ctx, variant)?);
    wants.push(others::build_tar(ctx.repo)?);
    wants.extend(rocky::wants(ctx, variant)?);
    match variant.contract.profile.packages {
        PackageBackend::Rpm => wants.extend(fedora::wants(ctx, variant)?),
        PackageBackend::Apk => wants.extend(alpine::wants(ctx, variant)?),
    }
    cross_check_pins(ctx, variant, &mut wants)?;
    Ok(wants)
}

/// Every row of the default set's pins files (the section of this system's C
/// library) must be a binary package of an entry: the desktop lock is their
/// superset. A row that is in neither lock but in the store adds its source
/// package; one that is nowhere is a missing source.
fn cross_check_pins(ctx: &mut Ctx, variant: &Variant, wants: &mut Vec<Want>) -> Result<()> {
    let repo = &variant.repo_root;
    let locked: BTreeSet<String> = crate::source_offer::lock_packages(variant)?.into_iter().map(|row| row.sha256).collect();
    let libc = match variant.contract.profile.libc {
        distro_contract::profile::Libc::Glibc => "glibc",
        distro_contract::profile::Libc::Musl => "musl",
    };
    let way = ctx.way(&format!("re-lock and re-share the groups (cargo xtask base lock {0}; cargo xtask base groups {0})", variant.id));
    for name in crate::default_set::closure(repo, &variant.contract.desktop.recipes)? {
        let pins_file = repo.join("recipes").join(format!("{name}.pins"));
        if !pins_file.is_file() {
            continue;
        }
        let pins = levitate_recipe::pins::Pins::read(&pins_file)?;
        let Some(section) = pins.section_for(libc, Some(&variant.contract.identity.os_id)) else {
            continue;
        };
        for pin in &section.packages {
            if locked.contains(&pin.sha256) {
                continue;
            }
            let label = format!("pins {} {} (recipes/{name}.pins)", pin.name, pin.file());
            if !ctx.store.has(&pin.sha256, None) {
                ctx.fail(&label, "the package is in neither lock nor in the download store, so its source cannot be named", &way);
                continue;
            }
            let path = ctx.store.path(&pin.sha256);
            let added = match variant.contract.profile.packages {
                PackageBackend::Rpm => fedora::add_binary(ctx, variant, wants, &pin.name, &pin.url, &path),
                PackageBackend::Apk => alpine::add_binary(ctx, variant, wants, &pin.name, &pin.url, &path),
            };
            if let Err(error) = added {
                ctx.fail(&label, &format!("{error:#}"), &way);
            }
        }
    }
    Ok(())
}

/// Collects one want; `Err` is the reason it could not be.
fn collect_one(ctx: &mut Ctx, want: &Want) -> std::result::Result<Got, String> {
    let known = |ctx: &mut Ctx, sha: Option<&str>| ctx.known(&want.asset, sha).map_err(|e| format!("{e:#}"));
    match &want.how {
        How::Srpm(srpm) => fedora::collect(ctx, &want.asset, srpm),
        How::Pinned { url, sha256 } => {
            if let Some(got) = known(ctx, Some(sha256))? {
                return Ok(got);
            }
            let temp = ctx.store.temp().map_err(|e| format!("{e:#}"))?;
            let upstream = fetch::download(url, temp.path()).map(|()| url.clone());
            let upstream = upstream.map_err(|reason| format!("{url}: {reason}, and the source store does not have it"))?;
            let (sha, size) = ctx.store.add(temp).map_err(|e| format!("{e:#}"))?;
            if &sha != sha256 {
                return Err(format!("{url} has SHA-256 {sha}, the pin says {sha256}"));
            }
            Ok(Got { sha256: sha, size, signature: None, upstream: vec![upstream] })
        }
        How::Git { url, commit, name } => {
            if let Some(got) = known(ctx, None)? {
                return Ok(got);
            }
            others::git_archive(ctx, url, commit, name).map_err(|e| format!("{e:#}"))
        }
        How::Build(spec) => {
            if let Some(got) = known(ctx, None)? {
                return Ok(got);
            }
            others::write_build_tar(ctx, spec).map_err(|e| format!("{e:#}"))
        }
        How::Alpine(_) => unreachable!("Alpine bundles are collected together"),
    }
}

/// The entry of a collected want.
fn entry_of(want: &Want, got: Got) -> Entry {
    Entry {
        group: want.group.into(),
        world: want.world.into(),
        name: want.name.clone(),
        version: want.version.clone(),
        licences: want.licences.iter().cloned().collect(),
        upstream: if got.upstream.is_empty() { want.upstream.clone() } else { got.upstream },
        store: format!(".artifacts/store/sha256/{}", got.sha256),
        sha256: got.sha256,
        size: got.size,
        asset: want.asset.clone(),
        parts: 0,
        bucket: String::new(),
        mirror_url: String::new(),
        state: String::new(),
        signature: got.signature.or_else(|| want.signature.clone()),
        packages: want.packages.iter().cloned().collect(),
    }
}

/// Collects every want; `(entries, missing)`.
fn collect_wants(ctx: &mut Ctx, wants: Vec<Want>) -> Result<Vec<Entry>> {
    let mut entries = Vec::new();
    let total = wants.len();
    let mut alpine = Vec::new();
    for (index, want) in wants.into_iter().enumerate() {
        if matches!(want.how, How::Alpine(_)) {
            alpine.push(want);
            continue;
        }
        if index % 50 == 0 {
            crate::tprintln!("[sources] {index} of {total}: {}", want.label());
        }
        match collect_one(ctx, &want) {
            Ok(got) => {
                ctx.records.put(&want.asset, &got)?;
                entries.push(entry_of(&want, got));
            }
            Err(reason) => {
                let way = match want.world {
                    "fedora" => ctx.way(&format!("re-lock (cargo xtask base lock {})", ctx.distro)),
                    "rocky" | "rust" => ctx.way(
                        "pin other runtime inputs in tools/recipe/bootstrap (the image manifests) and produce the images again",
                    ),
                    "kernel" => ctx.way("pin another kernel (distro/builder/os-recipes/kernel/metadata.rhai)"),
                    _ => ctx.way("pin another source in the recipe"),
                };
                ctx.fail(&want.label(), &reason, &way);
            }
        }
    }
    if !alpine.is_empty() {
        for (want, got) in alpine::collect_all(ctx, &alpine)? {
            ctx.records.put(&want.asset, &got)?;
            entries.push(entry_of(want, got));
        }
    }
    Ok(entries)
}

/// Sorts entries in list order: by group, then name and version.
fn sort(entries: &mut [Entry]) {
    let rank = |group: &str| group::ORDER.iter().position(|g| *g == group).unwrap_or(group::ORDER.len());
    entries.sort_by(|a, b| (rank(&a.group), &a.name, &a.version, &a.asset).cmp(&(rank(&b.group), &b.name, &b.version, &b.asset)));
}

/// A collection of `variant` with no entries yet.
fn empty_collection(variant: &Variant) -> Result<Collection> {
    let (superproject, recipes) = commits(&variant.repo_root)?;
    let identity = &variant.contract.identity;
    Ok(Collection {
        schema: 1,
        os: identity.os_id.clone(),
        serial: identity.release_serial,
        distro: variant.id.clone(),
        superproject,
        recipes,
        complete: false,
        skipped: false,
        missing: Vec::new(),
        licences_complete: false,
        licence_gaps: Vec::new(),
        exceptions: Vec::new(),
        entries: Vec::new(),
    })
}

/// Collects every source of `variant`'s release into the store and writes
/// its `sources.json`. Fails, after writing it as incomplete, when a source
/// could not be collected.
pub fn collect(variant: &Variant) -> Result<()> {
    let repo = &variant.repo_root;
    let mut ctx = Ctx::new(repo, &variant.id, false)?;
    let wants = wants(&mut ctx, variant)?;
    crate::tprintln!("[sources] collecting {} sources of {} into {}", wants.len(), variant.id, ctx.store.dir().display());
    let mut entries = collect_wants(&mut ctx, wants)?;
    others::crate_licences(repo, &mut entries);
    sort(&mut entries);
    assign_urls(&mut entries, &ctx.index, &bucket_base(variant, variant.contract.identity.release_serial));
    let mut collection = empty_collection(variant)?;
    collection.complete = ctx.missing.is_empty();
    collection.missing = ctx.missing.clone();
    collection.exceptions = std::mem::take(&mut ctx.exceptions);
    collection.entries = entries;
    collection.refresh_licences(repo);
    let path = collection_path(repo, &variant.id);
    collection.write(&path)?;
    let planned = collection.entries.iter().filter(|e| e.state == "planned").count();
    crate::tprintln!(
        "[sources] wrote {} ({} entries, {planned} planned for upload, {} missing)",
        path.display(),
        collection.entries.len(),
        collection.missing.len()
    );
    if !ctx.missing.is_empty() {
        bail!(
            "{} source(s) of {} could not be collected:\n{}",
            ctx.missing.len(),
            variant.id,
            ctx.missing.join("\n")
        );
    }
    Ok(())
}

/// The source step of a build: the base and desktop preseeds (so every locked
/// package is in the store to read), then the collection; with `--no-sources`
/// a skipped `sources.json` instead.
pub fn build_step(variant: &Variant) -> Result<()> {
    if no_sources() {
        let mut collection = empty_collection(variant)?;
        collection.skipped = true;
        collection.refresh_licences(&variant.repo_root);
        let path = collection_path(&variant.repo_root, &variant.id);
        collection.write(&path)?;
        crate::tprintln!(
            "[sources] --no-sources: no source collected; {} says skipped, and the release cannot be published",
            path.display()
        );
        return Ok(());
    }
    preseed_locks(variant)?;
    collect(variant)
}

fn preseed_locks(variant: &Variant) -> Result<()> {
    for flavour in [Flavour::Base, Flavour::Desktop] {
        let recipe = crate::pipeline::source::preseed_recipe(variant, flavour);
        crate::recipe::rootfs_source::preseed_rootfs_source(&variant.repo_root, &variant.id, &recipe, flavour, false)
            .with_context(|| format!("acquiring the {flavour} lock to read its packages' sources"))?;
    }
    Ok(())
}

/// `sources collect <distro>`: the build's source step alone.
pub fn collect_cmd(repo: &Path, distro: &str) -> Result<()> {
    let variant = distro_contract::load(repo, distro)?;
    preseed_locks(&variant)?;
    collect(&variant)
}

/// `sources plan <distro>`: every entry, whether the store has it, and the
/// bytes a collection would fetch. Downloads nothing but small metadata
/// (index.tsv, `.sha256` files, HEAD requests).
pub fn plan_cmd(repo: &Path, distro: &str) -> Result<()> {
    let variant = distro_contract::load(repo, distro)?;
    let mut ctx = Ctx::new(repo, distro, true)?;
    let wants = wants(&mut ctx, &variant)?;
    let mut fetch_bytes = 0u64;
    let mut unknown = 0usize;
    let mut stored = 0usize;
    for want in &wants {
        let sha = match &want.how {
            How::Pinned { sha256, .. } => Some(sha256.as_str()),
            _ => None,
        };
        if ctx.known(&want.asset, sha)?.is_some() {
            stored += 1;
            println!("stored\t{}\t{}", want.label(), want.asset);
            continue;
        }
        let in_index = match sha {
            Some(sha) => ctx.index.by_sha(sha).cloned(),
            None => ctx.index.by_asset(&want.asset).cloned(),
        };
        let size = match (&want.how, in_index) {
            (_, Some(row)) => Some(row.size),
            (How::Pinned { url, .. }, None) => fetch::head_size(url),
            (How::Srpm(srpm), None) => srpm.candidates.iter().find_map(|c| fetch::head_size(&c.url)),
            (How::Build(_), None) => Some(0),
            _ => None,
        };
        match size {
            Some(size) => {
                fetch_bytes += size;
                println!("fetch\t{}\t{}\t{size}", want.label(), want.asset);
            }
            None => {
                unknown += 1;
                println!("fetch\t{}\t{}\tsize unknown until collected", want.label(), want.asset);
            }
        }
    }
    for line in &ctx.missing {
        println!("missing\t{line}");
    }
    println!(
        "{} entries: {stored} in the store, {} to fetch ({fetch_bytes} bytes known, {unknown} of unknown size: Alpine \
         bundles and git sources are sized when collected), {} that cannot be named",
        wants.len(),
        wants.len() - stored,
        ctx.missing.len()
    );
    Ok(())
}
