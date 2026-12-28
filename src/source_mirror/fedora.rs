//! Source RPMs: one per `SOURCERPM` of the Fedora base and desktop locks
//! (and, in [`super::rocky`], of Recipe's Rocky runtime images).
//!
//! A source RPM is fetched from its candidate URLs in order, after the store
//! and the source store. Every copy's name, version and release must equal the
//! `SOURCERPM` it is for, and its signature is checked with `rpmkeys
//! --checksig` against the key the lock generator trusts. A candidate marked
//! signed must pass that check; the last Fedora candidate, Koji's unsigned
//! copy (Koji drops old signed copies), is taken after the name check over
//! HTTPS and recorded as `"signature": "none"`.

use anyhow::{ensure, Context, Result};
use distro_contract::Variant;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::{Command, Stdio};
use std::rc::Rc;

use super::{fetch, group, sanitize_asset, Ctx, Got, How, Want};
use crate::source_offer::{koji_srpm, lock_packages, lock_release, rpm_header, split_srpm, stored, KOJI};

/// One candidate URL of a source RPM.
pub(super) struct Candidate {
    pub url: String,
    /// The copy there must pass the signature check.
    pub signed: bool,
}

/// A source RPM to collect.
pub(super) struct Srpm {
    /// `name-version-release.src.rpm`.
    pub file: String,
    pub candidates: Vec<Candidate>,
    pub keyring: Rc<Keyring>,
    /// A copy from the store or the source store that fails the signature
    /// check is still taken (as `"none"`): Fedora's unsigned Koji copies.
    pub allow_unsigned: bool,
}

/// A private RPM database holding one signing key, for `rpmkeys --checksig`.
pub(super) struct Keyring {
    db: tempfile::TempDir,
    /// The `signature` value of a copy that checks: `fedora` or `rocky`.
    pub label: &'static str,
}

impl Keyring {
    pub fn new(key: &Path, label: &'static str) -> Result<Self> {
        ensure!(key.is_file(), "the signing key {} does not exist", key.display());
        let db = tempfile::tempdir().context("creating a private RPM database")?;
        let output = Command::new("rpmkeys")
            .arg("--dbpath")
            .arg(db.path())
            .arg("--import")
            .arg(key)
            .stdin(Stdio::null())
            .output()
            .context("running rpmkeys (from the rpm package)")?;
        ensure!(
            output.status.success(),
            "importing {} with rpmkeys failed: {}",
            key.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
        Ok(Self { db, label })
    }

    /// Whether `file`'s signature checks against the key.
    pub fn signed(&self, file: &Path) -> bool {
        let output = Command::new("rpmkeys")
            .arg("--dbpath")
            .arg(self.db.path())
            .arg("--checksig")
            .arg(file)
            .stdin(Stdio::null())
            .output();
        output.is_ok_and(|output| {
            let text = String::from_utf8_lossy(&output.stdout);
            output.status.success() && text.contains("signatures OK") && !text.contains("NOT OK")
        })
    }
}

/// The name, version and release a source RPM's own header states, as
/// `name-version-release.src.rpm`; fails for a binary RPM.
pub(super) fn nevr(path: &Path) -> Result<String> {
    let tags = crate::source_offer::rpm_tags(path, &[1000, 1001, 1002], true)?;
    let get = |tag: u32| tags.get(&tag).cloned().with_context(|| format!("the header of {} has no tag {tag}", path.display()));
    Ok(format!("{}-{}-{}.src.rpm", get(1000)?, get(1001)?, get(1002)?))
}

fn check_nevr(path: &Path, file: &str) -> std::result::Result<(), String> {
    match nevr(path) {
        Ok(found) if found == file => Ok(()),
        Ok(found) => Err(format!("the copy is {found}, not {file}")),
        Err(error) => Err(format!("{error:#}")),
    }
}

/// Collects a source RPM; `Err` is why no candidate gave it.
pub(super) fn collect(ctx: &mut Ctx, asset: &str, srpm: &Srpm) -> std::result::Result<Got, String> {
    let text = |e: anyhow::Error| format!("{e:#}");
    if let Some(got) = ctx.known(asset, None).map_err(text)? {
        if got.signature.is_some() {
            return Ok(got);
        }
        // From the source store: check it like a download.
        let path = ctx.store.path(&got.sha256);
        check_nevr(&path, &srpm.file)?;
        let signature = if srpm.keyring.signed(&path) {
            srpm.keyring.label
        } else if srpm.allow_unsigned {
            "none"
        } else {
            return Err(format!("the source store's copy of {} does not check against the {} key", srpm.file, srpm.keyring.label));
        };
        return Ok(Got { signature: Some(signature.into()), ..got });
    }
    let mut reasons = Vec::new();
    for candidate in &srpm.candidates {
        let temp = ctx.store.temp().map_err(text)?;
        if let Err(reason) = fetch::download(&candidate.url, temp.path()) {
            reasons.push(format!("{}: {reason}", candidate.url));
            continue;
        }
        if let Err(reason) = check_nevr(temp.path(), &srpm.file) {
            reasons.push(format!("{}: {reason}", candidate.url));
            continue;
        }
        let signed = srpm.keyring.signed(temp.path());
        if !signed && candidate.signed {
            reasons.push(format!("{}: the signature does not check against the {} key", candidate.url, srpm.keyring.label));
            continue;
        }
        let (sha256, size) = ctx.store.add(temp).map_err(text)?;
        let signature = if signed { srpm.keyring.label } else { "none" };
        return Ok(Got { sha256, size, signature: Some(signature.into()), upstream: vec![candidate.url.clone()] });
    }
    Err(format!("{}; the source store does not have it", reasons.join("; ")))
}

/// The key id Koji's signed copies are filed under (`data/signed/<id>/`): the
/// one most of the lock's Koji URLs name.
fn signed_key_id(urls: &[&str]) -> Option<String> {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for url in urls {
        if let Some(rest) = url.split("/data/signed/").nth(1) {
            if let Some(id) = rest.split('/').next().filter(|id| !id.is_empty()) {
                *counts.entry(id).or_default() += 1;
            }
        }
    }
    counts.into_iter().max_by_key(|(_, n)| *n).map(|(id, _)| id.to_string())
}

/// What an RPM upstream world needs once: its upstream (`fedora` or `rocky`),
/// the release, the keyring, and (for Fedora) Koji's key id.
pub(super) struct Fedora {
    upstream: distro_contract::PackageUpstream,
    release: String,
    keyring: Rc<Keyring>,
    key_id: Option<String>,
    /// Rocky: the lock names `pub/rocky/<release>` (the release is not in the
    /// vault yet), so source RPMs are tried there first.
    rocky_on_pub: bool,
}

impl Fedora {
    pub fn new(variant: &Variant) -> Result<Self> {
        Self::for_release(variant, &lock_release(variant)?)
    }

    /// For RPM release `release` (an older release's list names its own).
    pub fn for_release(variant: &Variant, release: &str) -> Result<Self> {
        let release = release.to_string();
        let upstream = variant
            .contract
            .sources
            .rootfs_source
            .base
            .upstream(variant.contract.profile.packages);
        let label = match upstream {
            distro_contract::PackageUpstream::Rocky => "rocky",
            _ => "fedora",
        };
        let key = variant.dir.join(&variant.contract.sources.rootfs_source.base.signing_key);
        let keyring = Rc::new(Keyring::new(&key, label)?);
        let key_id = if upstream == distro_contract::PackageUpstream::Fedora {
            let rows = lock_packages(variant)?;
            signed_key_id(&rows.iter().map(|row| row.url.as_str()).collect::<Vec<_>>())
        } else {
            None
        };
        let rocky_on_pub = upstream == distro_contract::PackageUpstream::Rocky && {
            let marker = format!("/pub/rocky/{release}/");
            lock_packages(variant)?.iter().any(|row| row.url.contains(&marker))
        };
        Ok(Self { upstream, release, keyring, key_id, rocky_on_pub })
    }

    /// The want of source RPM `file` (`name-version-release.src.rpm`).
    pub fn want(&self, file: &str) -> Option<Want> {
        let (name, version, release) = split_srpm(file)?;
        let letter = name.chars().next()?.to_ascii_lowercase();
        if self.upstream == distro_contract::PackageUpstream::Rocky {
            // The vault keeps a minor release for good; `pub/rocky/<release>`
            // has it until the next minor release moves it there. Both are
            // tried, the one the lock names first, so a pin works before and
            // after the move.
            let mut roots = [format!("vault/rocky/{}", self.release), format!("pub/rocky/{}", self.release)];
            if self.rocky_on_pub {
                roots.reverse();
            }
            let candidates: Vec<Candidate> = roots
                .iter()
                .flat_map(|root| ["BaseOS", "AppStream", "CRB"].map(move |repository| (root, repository)))
                .map(|(root, repository)| Candidate {
                    url: format!("https://dl.rockylinux.org/{root}/{repository}/source/tree/Packages/{letter}/{file}"),
                    signed: true,
                })
                .collect();
            let upstream = vec![candidates[0].url.clone()];
            return Some(Want {
                group: group::FEDORA,
                world: "rocky",
                name,
                version: format!("{version}-{release}"),
                licences: BTreeSet::new(),
                upstream,
                asset: sanitize_asset(&format!("rocky{}--{file}", self.release)),
                packages: BTreeSet::new(),
                signature: None,
                how: How::Srpm(Srpm {
                    file: file.to_string(),
                    candidates,
                    keyring: self.keyring.clone(),
                    allow_unsigned: false,
                }),
            });
        }
        let unsigned = format!("{KOJI}/{name}/{version}/{release}/src/{file}");
        let mut candidates = Vec::new();
        if let Some(id) = &self.key_id {
            candidates.push(Candidate { url: format!("{KOJI}/{name}/{version}/{release}/data/signed/{id}/src/{file}"), signed: true });
        }
        for tree in ["updates", "releases"] {
            let base = if tree == "updates" {
                format!("https://dl.fedoraproject.org/pub/fedora/linux/updates/{}/Everything/source/tree/Packages", self.release)
            } else {
                format!("https://dl.fedoraproject.org/pub/fedora/linux/releases/{}/Everything/source/tree/Packages", self.release)
            };
            candidates.push(Candidate { url: format!("{base}/{letter}/{file}"), signed: true });
        }
        candidates.push(Candidate { url: unsigned.clone(), signed: false });
        Some(Want {
            group: group::FEDORA,
            world: "fedora",
            name: name.clone(),
            version: format!("{version}-{release}"),
            licences: BTreeSet::new(),
            upstream: vec![unsigned],
            asset: sanitize_asset(&format!("fedora{}--{file}", self.release)),
            packages: BTreeSet::new(),
            signature: None,
            how: How::Srpm(Srpm { file: file.to_string(), candidates, keyring: self.keyring.clone(), allow_unsigned: true }),
        })
    }
}

/// The source RPM a binary RPM comes from and the licence it states: from its
/// header in the store, else from its Koji URL.
fn source_of(path: Option<&Path>, url: &str) -> (Option<String>, Option<String>) {
    let header = path.and_then(|path| match rpm_header(path) {
        Ok(header) => Some(header),
        Err(error) => {
            crate::tprintln!("[sources] warning: {}: {error:#}", path.display());
            None
        }
    });
    match header {
        Some((srpm, licence)) => (Some(srpm), licence),
        None => (koji_srpm(url), None),
    }
}

/// One want per source RPM of the base and desktop locks.
pub(super) fn wants(ctx: &mut Ctx, variant: &Variant) -> Result<Vec<Want>> {
    let fedora = Fedora::new(variant)?;
    let mut by_file: BTreeMap<String, Want> = BTreeMap::new();
    let way = ctx.way(&format!("run the preseeds (cargo xtask build does) or re-lock (cargo xtask base lock {})", variant.id));
    for row in lock_packages(variant)? {
        let (srpm, licence) = source_of(stored(variant, &row).as_deref(), &row.url);
        let Some(want) = srpm.as_deref().and_then(|file| {
            if !by_file.contains_key(file) {
                by_file.insert(file.to_string(), fedora.want(file)?);
            }
            by_file.get_mut(file)
        }) else {
            ctx.fail(
                &format!("fedora {} {}", row.name, row.id),
                "the binary RPM is not in the download store and its URL names no source RPM",
                &way,
            );
            continue;
        };
        want.licences.extend(licence);
        want.packages.insert(row.name);
    }
    Ok(by_file.into_values().collect())
}

/// Adds binary package `name` (a pins row outside the locks, its file at
/// `path`) to the want of its source RPM, making that want when needed.
pub(super) fn add_binary(_ctx: &mut Ctx, variant: &Variant, wants: &mut Vec<Want>, name: &str, url: &str, path: &Path) -> Result<()> {
    let (srpm, licence) = source_of(Some(path), url);
    let file = srpm.with_context(|| format!("{} names no source RPM", path.display()))?;
    let asset_end = format!("--{}", sanitize_asset(&file));
    if let Some(want) = wants.iter_mut().find(|w| w.world == "fedora" && w.asset.ends_with(&asset_end)) {
        want.licences.extend(licence);
        want.packages.insert(name.to_string());
        return Ok(());
    }
    let mut want = Fedora::new(variant)?.want(&file).with_context(|| format!("{file} is not name-version-release.src.rpm"))?;
    want.licences.extend(licence);
    want.packages.insert(name.to_string());
    wants.push(want);
    Ok(())
}
