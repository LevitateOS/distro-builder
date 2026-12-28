//! Alpine origin bundles: `<origin>-<pkgver>-r<pkgrel>-<commit12>.src.tar`, one per
//! origin (source package) of the base and desktop locks.
//!
//! A bundle holds, under `<origin>/`: the origin's aports folder at the
//! commit its packages' `.PKGINFO` names (APKBUILD, patches, init files),
//! every remote file its `source=` names, and `SOURCE-INFO` (the commit, the
//! repository folder, the URLs). The aports folder comes from a bare cache
//! clone, `.artifacts/cache/aports.git`; the commit hash is the trust anchor.
//! `source=` and `sha512sums=` come from evaluating the APKBUILD in Recipe's
//! minimal runtime with no network (`os-recipes/aports-source-list.rhai`).
//! Each distfile is downloaded from its URL, else from Alpine's distfiles
//! mirror, and checked against the APKBUILD's SHA-512; a file whose published
//! tarball was regenerated (the same tree, other bytes) is accepted only
//! through the dated exception [`DISTFILE_EXCEPTIONS`] names. One added to
//! the store by hand is found by that SHA-512. The tar is deterministic
//! (`super::tarball`), so a bundle's SHA-256 is stable.

use anyhow::{Context, Result};
use distro_contract::Variant;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use super::tarball::{self, Body, Member};
use super::{fetch, group, sanitize_asset, Ctx, Got, How, Want};
use crate::source_offer::{apk_info, lock_packages, lock_release, stored, APORTS, UNKNOWN};

const APORTS_GIT: &str = "https://gitlab.alpinelinux.org/alpine/aports.git";
const APORTS_CACHE: &str = ".artifacts/cache/aports.git";
const DISTFILES: &str = "https://distfiles.alpinelinux.org/distfiles";
const LIST_RECIPE: &str = "distro/builder/os-recipes/aports-source-list.rhai";
/// Distfiles fetched before, by SHA-512: `<sha512>\t<sha256>\t<file>`.
const DISTFILE_RECORD: &str = ".artifacts/sources/distfiles.tsv";

/// An origin to bundle.
pub(super) struct Origin {
    pub origin: String,
    /// `.PKGINFO`'s `pkgver`: `<pkgver>-r<pkgrel>`.
    pub version: String,
    pub commit: String,
    /// The aports folder (`main`, `community`).
    pub repository: String,
    /// Alpine's branch without `v` (`3.24`), for the distfiles mirror.
    pub release: String,
}

impl Origin {
    fn folder(&self) -> String {
        format!("{}/{}", self.repository, self.origin)
    }

    fn tree_url(&self) -> String {
        format!("{APORTS}/{}/{}", self.commit, self.folder())
    }

    /// The folder name in the evaluator's input.
    fn slot(&self) -> String {
        format!("{}--{}", self.origin, self.version)
    }
}

/// The want of an origin.
pub(super) fn want(release: &str, origin: Origin) -> Want {
    Want {
        group: group::ALPINE,
        world: "alpine",
        name: origin.origin.clone(),
        version: origin.version.clone(),
        licences: BTreeSet::new(),
        upstream: vec![origin.tree_url()],
        asset: sanitize_asset(&format!("alpine{release}--{}-{}-{}.src.tar", origin.origin, origin.version, &origin.commit[..origin.commit.len().min(12)])),
        packages: BTreeSet::new(),
        signature: None,
        how: How::Alpine(origin),
    }
}

/// The origin a locked or pinned APK comes from, from its `.PKGINFO`.
fn origin_of(path: &Path, url: &str, name: &str, release: &str) -> Result<(Origin, Option<String>)> {
    let info = apk_info(path)?;
    let field = |key: &str| info.get(key).cloned();
    let origin = field("origin").or_else(|| field("pkgname")).unwrap_or_else(|| name.to_string());
    let version = field("pkgver").with_context(|| format!("{} has no pkgver", path.display()))?;
    let commit = field("commit").with_context(|| format!("{} names no aports commit", path.display()))?;
    // .../<release>/<repository>/<arch>/<file>
    let repository = url.rsplit('/').nth(2).filter(|r| *r != UNKNOWN && !r.is_empty());
    let repository = repository.with_context(|| format!("{url} names no repository folder"))?.to_string();
    Ok((Origin { origin, version, commit, repository, release: release.to_string() }, field("license")))
}

/// One want per origin of the base and desktop locks.
pub(super) fn wants(ctx: &mut Ctx, variant: &Variant) -> Result<Vec<Want>> {
    let release = lock_release(variant)?;
    let way = ctx.way(&format!("run the preseeds (cargo xtask build does) or re-lock (cargo xtask base lock {})", variant.id));
    let mut by_key: BTreeMap<(String, String, String), Want> = BTreeMap::new();
    for row in lock_packages(variant)? {
        let read = match stored(variant, &row) {
            Some(path) => origin_of(&path, &row.url, &row.name, &release),
            None => Err(anyhow::anyhow!("the APK is not in the download store")),
        };
        match read {
            Ok((origin, licence)) => {
                let key = (origin.origin.clone(), origin.version.clone(), origin.commit.clone());
                let entry = by_key.entry(key).or_insert_with(|| want(&release, origin));
                entry.licences.extend(licence);
                entry.packages.insert(row.name);
            }
            Err(error) => ctx.fail(&format!("alpine {} {}", row.name, row.id), &format!("{error:#}"), &way),
        }
    }
    Ok(by_key.into_values().collect())
}

/// Adds APK `name` (a pins row outside the locks, its file at `path`) to the
/// want of its origin, making that want when needed.
pub(super) fn add_binary(_ctx: &mut Ctx, variant: &Variant, wants: &mut Vec<Want>, name: &str, url: &str, path: &Path) -> Result<()> {
    let release = lock_release(variant)?;
    let (origin, licence) = origin_of(path, url, name, &release)?;
    let found = wants.iter_mut().find(|w| match &w.how {
        How::Alpine(o) => o.origin == origin.origin && o.version == origin.version && o.commit == origin.commit,
        _ => false,
    });
    let want = match found {
        Some(want) => want,
        None => {
            wants.push(want(&release, origin));
            wants.last_mut().expect("just pushed")
        }
    };
    want.licences.extend(licence);
    want.packages.insert(name.to_string());
    Ok(())
}

/// What the evaluator found for one origin.
#[derive(Default)]
struct Listed {
    sources: Vec<String>,
    sha512: BTreeMap<String, String>,
    /// The APKBUILD's `<pkgver>-r<pkgrel>`.
    version: Option<String>,
    error: Option<String>,
}

fn parse_list(text: &str) -> BTreeMap<String, Listed> {
    let mut listed: BTreeMap<String, Listed> = BTreeMap::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split('\t').collect();
        match fields.as_slice() {
            [slot, "source", entry] => listed.entry(slot.to_string()).or_default().sources.push(entry.to_string()),
            [slot, "sha512", sum, file] => {
                listed.entry(slot.to_string()).or_default().sha512.insert(file.to_string(), sum.to_lowercase());
            }
            [slot, "error", reason] => listed.entry(slot.to_string()).or_default().error = Some(reason.to_string()),
            [slot, "version", version] => listed.entry(slot.to_string()).or_default().version = Some(version.to_string()),
            _ => {}
        }
    }
    listed
}

/// The distfiles fetched before, by SHA-512.
fn distfile_record(repo: &Path) -> BTreeMap<String, String> {
    std::fs::read_to_string(repo.join(DISTFILE_RECORD))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let mut fields = line.split('\t');
            Some((fields.next()?.to_string(), fields.next()?.to_string()))
        })
        .collect()
}

fn record_distfile(repo: &Path, sha512: &str, sha256: &str, file: &str) -> Result<()> {
    use std::io::Write;
    let path = repo.join(DISTFILE_RECORD);
    std::fs::create_dir_all(path.parent().expect("a parent"))?;
    let mut out = std::fs::OpenOptions::new().create(true).append(true).open(&path)?;
    writeln!(out, "{sha512}\t{sha256}\t{file}")?;
    Ok(())
}

/// A distfile whose published bytes differ from the APKBUILD's `sha512sums=`
/// while its unpacked tree is the one the pinned commit names. An entry matches
/// only its exact file and its exact pair of SHA-512s: the pinned one and the
/// one the mirror serves now.
pub(super) struct DistfileException {
    pub file: &'static str,
    /// The hash the APKBUILD pins.
    pub expected: &'static str,
    /// The hash the mirror serves now.
    pub actual: &'static str,
    /// The date the two trees were compared, `YYYY-MM-DD`.
    pub date: &'static str,
    pub reason: &'static str,
}

/// The exceptions, each verified by unpacking both files and comparing them.
pub(super) const DISTFILE_EXCEPTIONS: &[DistfileException] = &[DistfileException {
    file: "libyuv-0.0.1985.tar.gz",
    expected: "58bb0720ca0351cae72cf960807b26b2035272c7671a377b47fe37313fdc591144b84538b6ce42c92baefa2c1aad669090fcf76196db633e1d1b2c667418908d",
    actual: "904d18a883219310f09c562af25dd9f9bec21de17cfb440ce5424721ca870e218958a479d405dbc3bf9bd4b62d6814c60ebd439b816beaa5d549a89bef3b0a7b",
    date: "2026-12-08",
    reason: "aports 93fff41b (Alpine's libyuv-0.0.1985-r0) pins 0ec9f68d and SHA-512 58bb0720..8908d, while Alpine distfiles publishes the same tree as 904d18a8..3b0a7b; Google regenerates the googlesource snapshot tarball with new timestamps on every fetch, so the compressed bytes never match the pin. Unpacked, 904d and the +archive of pinned commit 0ec9f68d are byte-identical: 201 files each, diff -r clean.",
}];

impl DistfileException {
    fn source(&self) -> super::SourceException {
        super::SourceException {
            date: self.date.to_string(),
            file: self.file.to_string(),
            expected_sha512: self.expected.to_string(),
            actual_sha512: self.actual.to_string(),
            reason: self.reason.to_string(),
        }
    }
}

/// Records in `sources.json` that `exception` was used.
fn note_exception(ctx: &mut Ctx, exception: &DistfileException) {
    let note = exception.source();
    if !ctx.exceptions.contains(&note) {
        ctx.exceptions.push(note);
    }
}

/// A distfile in the store: by the record, upstream, from Alpine's mirror, or
/// added by hand (found by its SHA-512). `Err` names every place tried.
fn distfile(ctx: &mut Ctx, known: &BTreeMap<String, String>, origin: &Origin, file: &str, url: &str, sha512: &str) -> std::result::Result<String, String> {
    let text = |e: anyhow::Error| format!("{e:#}");
    let exception = DISTFILE_EXCEPTIONS.iter().find(|e| e.file == file && e.expected == sha512);
    if let Some(sha256) = known.get(sha512).filter(|sha| ctx.store.has(sha, None)) {
        return Ok(sha256.clone());
    }
    // The dated exception's copy is the pinned file's contents, so its store
    // entry needs no download.
    if let Some(exception) = exception {
        if let Some(sha256) = known.get(exception.actual).filter(|sha| ctx.store.has(sha, None)) {
            note_exception(ctx, exception);
            return Ok(sha256.clone());
        }
    }
    let mirror = format!("{DISTFILES}/v{}/{file}", origin.release);
    let mut reasons = Vec::new();
    for (place, candidate) in [("upstream", url.to_string()), ("Alpine distfiles", mirror)] {
        let temp = ctx.store.temp().map_err(text)?;
        if let Err(reason) = fetch::download(&candidate, temp.path()) {
            reasons.push(format!("{place} {reason}"));
            continue;
        }
        let sum = fetch::sha512_file(temp.path()).map_err(text)?;
        let exception = if sum == sha512 {
            None
        } else {
            match DISTFILE_EXCEPTIONS.iter().find(|e| e.file == file && e.expected == sha512 && e.actual == sum) {
                Some(exception) => Some(exception),
                None => {
                    reasons.push(format!("{place} serves another file (SHA-512 {sum})"));
                    continue;
                }
            }
        };
        let (sha256, _) = ctx.store.add(temp).map_err(text)?;
        record_distfile(ctx.repo, &sum, &sha256, file).map_err(text)?;
        if let Some(exception) = exception {
            note_exception(ctx, exception);
        }
        return Ok(sha256);
    }
    if let Some(exception) = exception {
        if let Some(sha256) = ctx.by_sha512(exception.actual).map_err(text)? {
            record_distfile(ctx.repo, exception.actual, &sha256, file).map_err(text)?;
            note_exception(ctx, exception);
            return Ok(sha256);
        }
    }
    match ctx.by_sha512(sha512).map_err(text)? {
        Some(sha256) => {
            record_distfile(ctx.repo, sha512, &sha256, file).map_err(text)?;
            Ok(sha256)
        }
        None => Err(format!("distfile {file}: {}, not in the store", reasons.join(", "))),
    }
}

/// `(file name, URL)` of a remote `source=` entry (`name::url` or a URL);
/// `None` for a file of the aports folder.
fn remote(entry: &str) -> Option<(String, String)> {
    let (name, url) = match entry.split_once("::") {
        Some((name, url)) => (Some(name), url),
        None => (None, entry),
    };
    if !url.contains("://") {
        return None;
    }
    let file = name.map(str::to_string).unwrap_or_else(|| {
        let path = url.split(['?', '#']).next().unwrap_or(url);
        path.rsplit('/').next().unwrap_or(path).to_string()
    });
    Some((file, url.to_string()))
}

/// The aports folder of `origin` at its commit, as members under `<origin>/`.
fn aports_members(cache: &Path, origin: &Origin) -> Result<Vec<Member>> {
    let tree = format!("{}:{}", origin.commit, origin.folder());
    let stream = fetch::git(cache, &["archive", "--format=tar", &tree])
        .with_context(|| format!("aports commit {} has no folder {}", origin.commit, origin.folder()))?;
    tarball::read_members(stream.as_slice(), &format!("{}/", origin.origin))
}

/// Collects the bundles of `wants` (Alpine origins only), each from the store
/// or the source store when it was collected before, else built. Returns the
/// collected ones; the others are failures in `ctx`.
pub(super) fn collect_all<'w>(ctx: &mut Ctx, wants: &'w [Want]) -> Result<Vec<(&'w Want, Got)>> {
    let mut done = Vec::new();
    let mut todo = Vec::new();
    for want in wants {
        match ctx.known(&want.asset, None)? {
            Some(got) => done.push((want, got)),
            None => todo.push(want),
        }
    }
    if todo.is_empty() {
        return Ok(done);
    }
    let origin = |want: &'w Want| match &want.how {
        How::Alpine(origin) => origin,
        _ => unreachable!("only Alpine wants"),
    };
    let way = |ctx: &Ctx| {
        ctx.way(&format!("re-lock (cargo xtask base lock {})", ctx.distro))
    };
    crate::tprintln!("[sources] building {} Alpine source bundles", todo.len());

    // 1. The aports commits.
    let cache = ctx.repo.join(APORTS_CACHE);
    let commits: Vec<String> = todo.iter().map(|w| origin(w).commit.clone()).collect::<BTreeSet<_>>().into_iter().collect();
    let lacking: BTreeMap<String, String> = fetch::ensure_commits(&cache, APORTS_GIT, &commits)?.into_iter().collect();

    // 2. The aports folders, for the bundles and for the evaluator.
    let work = ctx.repo.join(".artifacts/sources/work");
    std::fs::create_dir_all(&work)?;
    let input = tempfile::Builder::new().prefix("apkbuilds-").tempdir_in(&work)?;
    let mut folders: BTreeMap<String, Vec<Member>> = BTreeMap::new();
    let mut ready = Vec::new();
    for want in todo {
        let o = origin(want);
        if let Some(reason) = lacking.get(&o.commit) {
            let way = way(ctx);
            ctx.fail(&want.label(), &format!("aports commit {} could not be fetched: {reason}", o.commit), &way);
            continue;
        }
        match aports_members(&cache, o) {
            Ok(members) => {
                let slot = input.path().join(o.slot());
                for member in &members {
                    let relative = member.path.split_once('/').map(|(_, rest)| rest).unwrap_or(&member.path);
                    let target = slot.join(relative);
                    std::fs::create_dir_all(target.parent().expect("a parent"))?;
                    match &member.body {
                        Body::Bytes(bytes) => std::fs::write(&target, bytes)?,
                        Body::Link(link) => std::os::unix::fs::symlink(link, &target)?,
                        Body::File(path) => {
                            std::fs::copy(path, &target)?;
                        }
                    }
                }
                folders.insert(o.slot(), members);
                ready.push(want);
            }
            Err(error) => {
                let way = way(ctx);
                ctx.fail(&want.label(), &format!("{error:#}"), &way);
            }
        }
    }
    if ready.is_empty() {
        return Ok(done);
    }

    // 3. source= and sha512sums= of every APKBUILD, in one run.
    let recipe = ctx.repo.join(LIST_RECIPE);
    let list = crate::recipe::Invocation::new(ctx.repo, "install", &recipe, crate::recipe::recipe_work_dir(ctx.repo, &ctx.distro)?)
        .input("apkbuilds", input.path())
        .discard_superseded()
        .run()
        .context("evaluating the APKBUILDs (aports-source-list.rhai)")?
        .file("list")?;
    let listed = parse_list(&std::fs::read_to_string(&list).with_context(|| format!("reading {}", list.display()))?);

    // 4. The distfiles and the bundles.
    let known = distfile_record(ctx.repo);
    for want in ready {
        let o = origin(want);
        let slot = o.slot();
        let Some(found) = listed.get(&slot) else {
            let way = way(ctx);
            ctx.fail(&want.label(), "the APKBUILD evaluation listed nothing for it", &way);
            continue;
        };
        if let Some(reason) = &found.error {
            let way = way(ctx);
            ctx.fail(&want.label(), &format!("its APKBUILD could not be evaluated: {reason}"), &way);
            continue;
        }
        if found.version.as_deref() != Some(o.version.as_str()) {
            let stated = found.version.as_deref().unwrap_or("no version");
            let way = format!("check that the lock's packages are the ones built at aports {}; {}", o.commit, way(ctx));
            ctx.fail(
                &want.label(),
                &format!("the APKBUILD at {} gives {stated}, the packages' .PKGINFO gives {}", o.tree_url(), o.version),
                &way,
            );
            continue;
        }
        let mut members = folders.remove(&slot).unwrap_or_default();
        let mut info = format!(
            "origin: {}\nversion: {}\naports commit: {}\nrepository folder: {}\naports: {}\n",
            o.origin,
            o.version,
            o.commit,
            o.folder(),
            o.tree_url()
        );
        let mut upstream = vec![o.tree_url()];
        let mut problems = Vec::new();
        let mut names = BTreeSet::new();
        for entry in &found.sources {
            let Some((file, url)) = remote(entry) else { continue };
            if !names.insert(file.clone()) {
                continue;
            }
            let Some(sha512) = found.sha512.get(&file) else {
                problems.push(format!("the APKBUILD gives no SHA-512 for {file}"));
                continue;
            };
            match distfile(ctx, &known, o, &file, &url, sha512) {
                Ok(sha256) => {
                    info.push_str(&format!("distfile: {file} {url} sha512:{sha512}\n"));
                    upstream.push(url.clone());
                    members.push(Member { path: format!("{}/{file}", o.origin), mode: 0o644, body: Body::File(ctx.store.path(&sha256)) });
                }
                Err(reason) => problems.push(reason),
            }
        }
        if !problems.is_empty() {
            let way = way(ctx);
            ctx.fail(&want.label(), &problems.join("; "), &way);
            continue;
        }
        members.push(Member::bytes(format!("{}/SOURCE-INFO", o.origin), 0o644, info.into_bytes()));
        let built = (|| -> Result<Got> {
            let temp = ctx.store.temp()?;
            tarball::write(members, std::io::BufWriter::new(temp.as_file()))?;
            let (sha256, size) = ctx.store.add(temp)?;
            Ok(Got { sha256, size, signature: None, upstream: upstream.clone() })
        })();
        match built {
            Ok(got) => done.push((want, got)),
            Err(error) => {
                let way = way(ctx);
                ctx.fail(&want.label(), &format!("writing its bundle: {error:#}"), &way);
            }
        }
    }
    Ok(done)
}
