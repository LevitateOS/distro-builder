//! The source offer of a release: `SOURCES.txt`, written next to the ISO by
//! the release build, and the `LICENSES.txt` the system recipe puts into the
//! image (`/usr/share/doc/levitate/LICENSES.txt`). Both carry the same offer:
//! the complete corresponding source is published in the source store
//! (`LevitateOS/sources`, `crate::source_mirror`), and a written offer stays as
//! a second route (docs/release-engineering.md, section 12).
//!
//! `SOURCES.txt` is made from the build's `sources.json`
//! (`crate::source_mirror`): one row per mirrored file, in groups (the kernel,
//! the initramfs busybox, the recipes' pinned sources, the build scripts,
//! Recipe's Rocky runtime images, and the source packages of the base and
//! desktop locks), sorted and without any time or host in it. Every row names
//! the SHA-256 of its mirrored file and its address in the source store; a
//! licence no header states is written `unknown`, never guessed.

use anyhow::{ensure, Context, Result};
use distro_contract::profile::PackageBackend;
use distro_contract::Variant;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::pipeline::source::preseed_recipe;
use crate::recipe::rootfs_source::{lock_path, lock_rows, store_dir, LockRow};
use crate::source_mirror::{group, Collection, STORE_URL};
use distro_contract::profile::Flavour;

/// The list's file name, next to the ISO and as an asset of the release.
pub(crate) const FILE: &str = "SOURCES.txt";

/// The offer, word for word: the source store first, the written offer second.
pub(crate) const OFFER: &str = "The complete corresponding source of every program in this release is published \
at https://github.com/LevitateOS/sources, as listed with hashes in SOURCES.txt. It stays there while this release \
is offered for download and for at least three years after that. In addition, for the same period, we provide it \
on request to the project's issue tracker (https://github.com/LevitateOS/LevitateOS/issues) on a medium \
customarily used for software interchange, for no more than the cost of physically performing the distribution.";

pub(crate) const UNKNOWN: &str = "unknown";
pub(crate) const KOJI: &str = "https://kojipkgs.fedoraproject.org/packages";
pub(crate) const APORTS: &str = "https://gitlab.alpinelinux.org/alpine/aports/-/tree";
pub(crate) const KERNEL_LICENSE: &str = "GPL-2.0-only WITH Linux-syscall-note";
/// A source hosted under this owner is the project's own: its source is the
/// repository, not an upstream package.
pub(crate) const OWN: &str = "https://github.com/LevitateOS/";

/// The release the base lock names (`release()`): Fedora's number (`45`) or
/// Alpine's branch without its `v` (`3.24`).
pub(crate) fn lock_release(variant: &Variant) -> Result<String> {
    let base = lock_path(&preseed_recipe(variant, Flavour::Base))?;
    let text = fs::read_to_string(&base).with_context(|| format!("reading {}", base.display()))?;
    text.lines()
        .find_map(|line| line.trim().strip_prefix("fn release() {")?.strip_suffix('}'))
        .map(|value| value.trim().trim_matches('"').trim_start_matches('v').to_string())
        .filter(|value| !value.is_empty())
        .with_context(|| format!("{} has no release()", base.display()))
}

/// The packages' own world, as the lock names it: "Fedora 45 RPM",
/// "Rocky Linux 10.3 RPM", or "Alpine 3.25 APK".
fn package_world(variant: &Variant) -> Result<String> {
    let release = lock_release(variant)?;
    let upstream = variant
        .contract
        .sources
        .rootfs_source
        .base
        .upstream(variant.contract.profile.packages);
    Ok(match upstream {
        distro_contract::PackageUpstream::Fedora => format!("Fedora {release} RPM"),
        distro_contract::PackageUpstream::Rocky => format!("Rocky Linux {release} RPM"),
        distro_contract::PackageUpstream::Alpine => format!("Alpine {release} APK"),
    })
}

/// The web page of the licences of `variant`'s system.
fn licenses_url(variant: &Variant) -> &'static str {
    match variant.contract.identity.os_id.as_str() {
        "acornos" => "https://levitateos.org/acorn/licenses",
        "emberos" => "https://levitateos.org/ember/licenses",
        _ => "https://levitateos.org/licenses",
    }
}

/// The release asset `SOURCES.txt` is published as.
fn sources_url(variant: &Variant) -> String {
    let identity = &variant.contract.identity;
    format!(
        "https://github.com/LevitateOS/releases/releases/download/{}-{}/{FILE}",
        identity.os_id, identity.release_serial
    )
}

/// The text of `/usr/share/doc/levitate/LICENSES.txt`: what the image says
/// about the licences of what it contains. The system recipe writes it.
pub(crate) fn licenses_text(variant: &Variant) -> Result<String> {
    let identity = &variant.contract.identity;
    let name = &identity.os_name;
    let world = package_world(variant)?;
    let texts = match variant.contract.profile.packages {
        PackageBackend::Rpm => {
            "The licence texts of the packages are in /usr/share/licenses, one folder for each package."
        }
        PackageBackend::Apk => {
            "Alpine's packages carry the name of their licence, not its text, so the texts are taken from \
             the source packages: /usr/share/licenses/<origin>/ holds each source package's licence and \
             copyright files (aports/ those of its Alpine build folder, <archive>/ those of each upstream \
             archive), and /usr/share/licenses/common/<identifier>/LICENSE the generic text of each declared \
             licence. /usr/share/licenses/INDEX.txt lists every package with its source package, its \
             licence and its licence folder, or why it has none."
        }
    };
    Ok(format!(
        "{name} {version}: licences and source code\n\
         \n\
         {name} is an independent operating system. It is built from {world} packages, from its own \
         programs and from a Linux kernel it builds from pinned kernel.org source.\n\
         \n\
         The system contains third-party software, each program under its own licence. {texts}\n\
         The licences of the project and of the software in the release: {licenses}\n\
         The project's own programs are in https://github.com/LevitateOS/LevitateOS.\n\
         \n\
         The complete corresponding source of everything in the release is published in the source store, \
         {store}. SOURCES.txt, an asset of this release, lists every source with its licence, the SHA-256 \
         of its file and its address in the store:\n{sources}\n\
         \n\
         Source and written offer\n\
         \n\
         {OFFER}\n",
        version = identity.os_version,
        licenses = licenses_url(variant),
        sources = sources_url(variant),
        store = STORE_URL,
    ))
}

/// Writes [`FILE`] and a copy of the build's `sources.json` (with the
/// licence facts the system part wrote) into the release's run directory `dir`.
pub(crate) fn write(variant: &Variant, dir: &Path) -> Result<()> {
    let repo = &variant.repo_root;
    let path = crate::source_mirror::collection_path(repo, &variant.id);
    let mut collection = Collection::read(&path).with_context(|| {
        "reading the build's source collection; the source step of `cargo xtask build` writes it, so build again"
    })?;
    ensure!(
        collection.distro == variant.id,
        "{} is the source collection of {}, not of {}; build again",
        path.display(),
        collection.distro,
        variant.id
    );
    collection.refresh_licences(repo);
    collection.write(&path)?;
    collection.write(&dir.join(crate::source_mirror::SOURCES_JSON))?;

    let identity = &variant.contract.identity;
    let title = format!(
        "SOURCES.txt: the source of {} {} (release serial {})",
        identity.os_name, identity.os_version, identity.release_serial
    );
    let intro = format!(
        "{} is built from {} packages, its own programs and a kernel built from pinned source. This list is \
         written by the release build from the pins the build used and the files it collected, sorted.",
        identity.os_name,
        package_world(variant)?
    );
    let upstream = variant
        .contract
        .sources
        .rootfs_source
        .base
        .upstream(variant.contract.profile.packages);
    let text = render(&title, &intro, &collection, variant.contract.profile.packages, upstream);
    let list = dir.join(FILE);
    distro_contract::runs::write_atomic(&list, text.as_bytes()).with_context(|| format!("writing {}", list.display()))?;
    crate::tprintln!("[release] wrote {FILE} ({} bytes) and {}", text.len(), crate::source_mirror::SOURCES_JSON);
    Ok(())
}

/// The note under a group's title.
fn group_note(title: &str, backend: PackageBackend, upstream: distro_contract::PackageUpstream) -> &'static str {
    match title {
        group::KERNEL => {
            "The kernel, built by this project from the pinned kernel.org tarball \
             (distro/builder/os-recipes/kernel/metadata.rhai). Its configuration and build scripts are in the \
             build-scripts entry."
        }
        group::BUSYBOX => {
            "The busybox the live and the installed initramfs run, built from these pinned sources by \
             distro/builder/os-recipes/busybox-static.rhai. Its configuration and recipe are in the build-scripts \
             entry."
        }
        group::RECIPES => {
            "Components built or taken from a pinned source by a recipe (SOURCES of the default set's recipes \
             and their dependencies, and of the display server): the pinned file, or git archive of the pinned \
             commit. The Rust core utilities (uutils-coreutils: its own release on LevitateOS and AcornOS, compiled from the \
             same commit for EmberOS, as distro/builder/os-recipes/uutils-coreutils/metadata.rhai pins it): git archive of the \
             release's commit, and every crates.io package its Cargo.lock names (uutils-coreutils/crate/<name>). \
             The same for the sudo of LevitateOS and EmberOS (sudo-rs, distro/builder/os-recipes/sudo-rs/metadata.rhai). \
             LevitateOS's own programs are not listed: their source is \
             https://github.com/LevitateOS/LevitateOS and the repositories it names."
        }
        group::BUN => {
            "The Bun runtime the install TUI's single binary carries (bun build --compile links it statically): \
             Bun's source at the tag distro/builder/os-recipes/bun-toolchain.rhai pins, and oven-sh/WebKit \
             (JavaScriptCore, LGPL-2.0-or-later) at the commit that Bun tree pins in WEBKIT_VERSION, both as git \
             archive of the commit. Every other library Bun's build links statically, at \
             the commit or tag its tree pins (scripts/build/deps), as git archive of that commit, with the licence \
             Bun's LICENSE.md states for it (hdrhistogram and rust-argon2, which it leaves out, with their own \
             trees' licences), and the ICU source tarball WebKit's Linux release builds into its libraries, as \
             WebKit's Dockerfiles pin it. Every crates.io package Bun's Cargo.lock names (bun/crate/<name>), as \
             the .crate file checked against the lock's checksum, with the licence its Cargo.toml states (\"see \
             crate\" when it states none that can be read). SQLite is in Bun's own tree; simdutf is in WebKit's (Source/WTF/wtf/simdutf); \
             Bun's base64 is its own code (src/base64). Bun's LICENSE.md says how to relink Bun with a changed WebKit."
        }
        group::BUILD => {
            "The release's build scripts: git archive of the superproject commit for distro/builder/os-recipes, \
             distro/variants and LICENSES, and of the recipes/ submodule at the commit it records. They hold the \
             kernel's and busybox's configuration and every recipe that builds a component."
        }
        group::ROCKY => {
            "Recipe's two runtime images (usr/share/recipe/runtime/compiler.oci.tar and minimal.oci.tar): one Rocky \
             Linux source RPM for every binary RPM that went into them (the base rootfs's RPM database before any \
             pruning, and the RPMs merged into it; tools/recipe/bootstrap), each checked against the Rocky key \
             pinned in product-ci.json, and the Rust source of the toolchain they carry, checked against its \
             published SHA-256."
        }
        group::FEDORA if backend == PackageBackend::Rpm && upstream == distro_contract::PackageUpstream::Rocky => {
            "One entry for each source RPM of the base lock and the desktop lock \
             (distro/builder/os-recipes/sources), named by the SOURCERPM tag of the locked binary RPMs' own \
             headers, with the licence their LICENSE tag states. Each was fetched from Rocky Linux's vault or, \
             until the release reaches the vault, its current path (the BaseOS, AppStream or CRB source tree), its name, version and release checked, and its \
             signature checked against the Rocky Linux release key the lock generator trusts."
        }
        group::FEDORA if backend == PackageBackend::Rpm => {
            "One entry for each source RPM of the base lock and the desktop lock \
             (distro/builder/os-recipes/sources), named by the SOURCERPM tag of the locked binary RPMs' own \
             headers, with the licence their LICENSE tag states. Each was fetched from Fedora (Koji's signed copy, \
             the updates or release source tree, else Koji's unsigned copy), its name, version and release \
             checked, and its signature checked against the Fedora key the lock generator trusts; sources.json \
             records the copies that carry no signature."
        }
        group::ALPINE => {
            "One entry for each origin (source package) of the base lock and the desktop lock, read from the \
             locked APKs' .PKGINFO. Each mirrored file is a tar of the origin's aports folder at the commit the \
             packages name (APKBUILD, patches, init files), every upstream file its source= names, checked against \
             the APKBUILD's SHA-512, and a SOURCE-INFO file naming the commit and the URLs."
        }
        _ => "Sources of the release.",
    }
}

/// The text of a source list (`SOURCES.txt`, and the backfill's
/// `SOURCES-MIRROR.txt`): `title`, the offer, the store and the commits,
/// `intro`, the columns, then one group per kind of source. Data lines have
/// seven tab-separated columns: name, version, licence, upstream URL,
/// SHA-256 of the mirrored file, mirror URL (a split file: its part URLs,
/// comma-joined) and the binary packages built from it (comma-joined).
pub(crate) fn render(
    title: &str,
    intro: &str,
    collection: &Collection,
    backend: PackageBackend,
    upstream: distro_contract::PackageUpstream,
) -> String {
    let mut text = format!("{title}\n\n{OFFER}\n\nSource store: {STORE_URL}\n");
    if !collection.superproject.is_empty() {
        text.push_str(&format!(
            "Built from the LevitateOS superproject at commit {} and its recipes/ submodule at commit {}.\n",
            collection.superproject, collection.recipes
        ));
    }
    text.push_str(&format!(
        "{intro}\n\
         Every row names one file in the source store, the complete source of that row.\n\
         Columns, separated by a tab: name, version, licence (as the package states it; several binary packages of \
         one source may state several; unknown when no header states one), upstream URL, SHA-256 of the mirrored \
         file, mirror URL (a file split in parts: the part URLs, comma-joined), the binary packages built from it.\n"
    ));
    if collection.skipped {
        text.push_str(
            "This build was made with --no-sources: no source was collected, so it lists none and cannot be \
             published.\n",
        );
    }
    for exception in &collection.exceptions {
        text.push_str(&format!(
            "# Source exception ({}): {}: the pin says SHA-512 {}, the published file is {}; {}\n",
            exception.date, exception.file, exception.expected_sha512, exception.actual_sha512, exception.reason
        ));
    }
    for line in &collection.missing {
        text.push_str(&format!("Not collected: {line}\n"));
    }
    let mut groups: BTreeMap<usize, (&str, Vec<&crate::source_mirror::Entry>)> = BTreeMap::new();
    for entry in &collection.entries {
        let rank = group::ORDER.iter().position(|g| *g == entry.group).unwrap_or(group::ORDER.len());
        groups.entry(rank).or_insert_with(|| (entry.group.as_str(), Vec::new())).1.push(entry);
    }
    for (_, (title, mut entries)) in groups {
        entries.sort_by(|a, b| (&a.name, &a.version, &a.asset).cmp(&(&b.name, &b.version, &b.asset)));
        text.push_str(&format!("\n[{title}] {} entries\n# {}\n", entries.len(), group_note(title, backend, upstream)));
        for entry in entries {
            let licences = if entry.licences.is_empty() { UNKNOWN.to_string() } else { entry.licences.join("; ") };
            text.push_str(&format!(
                "{}\t{}\t{licences}\t{}\t{}\t{}\t{}\n",
                entry.name,
                entry.version,
                entry.upstream.first().map(String::as_str).unwrap_or(UNKNOWN),
                entry.sha256,
                entry.mirror_url,
                entry.packages.join(",")
            ));
        }
    }
    text
}

/// The base lock's and the desktop lock's rows (the packages the system and
/// the default set are made of), each package once.
pub(crate) fn lock_packages(variant: &Variant) -> Result<Vec<LockRow>> {
    let mut seen = BTreeSet::new();
    let mut rows = Vec::new();
    for flavour in [Flavour::Base, Flavour::Desktop] {
        for row in lock_rows(&preseed_recipe(variant, flavour))? {
            if seen.insert(row.id.clone()) {
                rows.push(row);
            }
        }
    }
    Ok(rows)
}

/// A locked package's file in the download store, when the store has it.
pub(crate) fn stored(variant: &Variant, row: &LockRow) -> Option<PathBuf> {
    Some(store_dir(&variant.repo_root).join(&row.sha256)).filter(|path| path.is_file())
}

/// `name-version-release.src.rpm` of a koji URL
/// (`packages/<source name>/<version>/<release>/...`), which names the source
/// RPM exactly.
pub(crate) fn koji_srpm(url: &str) -> Option<String> {
    let rest = url.strip_prefix(KOJI)?.strip_prefix('/')?;
    let mut parts = rest.split('/');
    let (name, version, release) = (parts.next()?, parts.next()?, parts.next()?);
    Some(format!("{name}-{version}-{release}.src.rpm"))
}

/// `(name, version, release)` of `name-version-release.src.rpm`.
pub(crate) fn split_srpm(srpm: &str) -> Option<(String, String, String)> {
    let stem = srpm.strip_suffix(".src.rpm")?;
    let mut parts = stem.rsplitn(3, '-');
    let (release, version, name) = (parts.next()?, parts.next()?, parts.next()?);
    Some((name.into(), version.into(), release.into()))
}

/// The source RPM and the licence an RPM's own header states. Reads the lead,
/// the signature header and the main header only.
pub(crate) fn rpm_header(path: &Path) -> Result<(String, Option<String>)> {
    const SOURCERPM: u32 = 1044;
    const LICENSE: u32 = 1014;
    let mut tags = rpm_tags(path, &[SOURCERPM, LICENSE], false)?;
    let srpm = tags.remove(&SOURCERPM).filter(|s| s.ends_with(".src.rpm")).context("the header has no SOURCERPM")?;
    Ok((srpm, tags.remove(&LICENSE)))
}

/// The string tags `wanted` of an RPM's main header (those it has). With
/// `source`, the lead must say it is a source RPM.
pub(crate) fn rpm_tags(path: &Path, wanted: &[u32], source: bool) -> Result<BTreeMap<u32, String>> {
    let mut file = BufReader::new(fs::File::open(path).with_context(|| format!("opening {}", path.display()))?);
    let mut lead = [0u8; 96];
    file.read_exact(&mut lead).context("reading the RPM lead")?;
    ensure!(lead[..4] == [0xed, 0xab, 0xee, 0xdb], "{} is not an RPM", path.display());
    ensure!(!source || lead[6..8] == [0, 1], "{} is not a source RPM", path.display());
    read_section(&mut file, true).context("reading the signature header")?;
    let (index, data) = read_section(&mut file, false).context("reading the main header")?;
    let string = |wanted: u32| -> Option<String> {
        let (_, _, offset, _) = index.iter().find(|entry| entry.0 == wanted)?;
        let rest = data.get(*offset as usize..)?;
        let end = rest.iter().position(|b| *b == 0)?;
        Some(String::from_utf8_lossy(&rest[..end]).into_owned())
    };
    Ok(wanted.iter().filter_map(|tag| string(*tag).map(|value| (*tag, value))).collect())
}

/// One RPM header index entry: (tag, type, offset, count).
pub(crate) type IndexEntry = (u32, u32, u32, u32);

/// One RPM header section: its index entries (tag, type, offset, count) and
/// data; `pad` skips the padding to 8 bytes the signature header has.
pub(crate) fn read_section(file: &mut impl Read, pad: bool) -> Result<(Vec<IndexEntry>, Vec<u8>)> {
    let mut intro = [0u8; 16];
    file.read_exact(&mut intro)?;
    ensure!(intro[..3] == [0x8e, 0xad, 0xe8], "not an RPM header");
    let count = u32::from_be_bytes(intro[8..12].try_into()?) as usize;
    let size = u32::from_be_bytes(intro[12..16].try_into()?) as usize;
    ensure!(count <= 1 << 16 && size <= 64 << 20, "implausible RPM header");
    let mut index = vec![0u8; count * 16];
    file.read_exact(&mut index)?;
    let mut data = vec![0u8; size];
    file.read_exact(&mut data)?;
    if pad {
        let mut skip = vec![0u8; (8 - (count * 16 + size) % 8) % 8];
        file.read_exact(&mut skip)?;
    }
    let word = |bytes: &[u8]| u32::from_be_bytes(bytes.try_into().expect("four bytes"));
    let entries = index
        .as_chunks::<16>()
        .0
        .iter()
        .map(|e| (word(&e[0..4]), word(&e[4..8]), word(&e[8..12]), word(&e[12..16])))
        .collect();
    Ok((entries, data))
}

/// The `key = value` lines of an APK's `.PKGINFO` (the first of a repeated
/// key). Read with the host's `tar`, which the build already needs.
pub(crate) fn apk_info(path: &Path) -> Result<BTreeMap<String, String>> {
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
