//! The sources pinned in this repository: the kernel tarball, the initramfs
//! busybox's sources, the recipes' pinned sources (a URL file, or `git
//! archive` of a pinned commit), and one `levitate-build-<commit12>.tar` per
//! release with the build scripts (os-recipes, variants, LICENSES and the
//! recipes submodule at its pinned commit), and the Bun runtime the install
//! TUI's `bun build --compile` binary links statically: Bun's source at the
//! tag `bun-toolchain.rhai` pins and oven-sh/WebKit at the commit that Bun
//! tree pins (JavaScriptCore is LGPL).

use anyhow::{Context, Result};
use distro_contract::profile::Libc;
use distro_contract::Variant;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use super::tarball::{self, Member};
use super::{extension, fetch, group, sanitize_asset, Ctx, Got, How, Want};
use crate::source_offer::{KERNEL_LICENSE, OWN};

/// The kernel.org tarball the variant's kernel pin names.
pub(super) fn kernel(variant: &Variant) -> Result<Vec<Want>> {
    let pin = crate::pipeline::kernel::pin(variant)?;
    let url = crate::pipeline::kernel::source_tarball_url(variant)?;
    let file = url.rsplit('/').next().unwrap_or(&url);
    Ok(vec![Want {
        group: group::KERNEL,
        world: "kernel",
        name: "linux".into(),
        version: pin.version.clone(),
        licences: BTreeSet::from([KERNEL_LICENSE.to_string()]),
        upstream: vec![url.clone()],
        asset: sanitize_asset(&format!("kernel--linux-{}.{}", pin.version, extension(file))),
        packages: BTreeSet::from([format!("linux-{}", pin.release)]),
        signature: None,
        how: How::Pinned { url, sha256: pin.sha256 },
    }])
}

/// The name of a git repository URL (`https://host/owner/name.git` -> `name`).
fn repo_name(url: &str) -> String {
    let last = url.trim_end_matches('/').rsplit('/').next().unwrap_or(url);
    let name = last.trim_end_matches(".git");
    let safe: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || "._-+".contains(c) { c } else { '-' }).collect();
    if safe.is_empty() { "repository".into() } else { safe }
}

/// The version in a download's file name (`musl-1.2.5.tar.gz` for source
/// `musl` gives `1.2.5`).
fn file_version(file: &str, key: &str) -> Option<String> {
    let ext = extension(file);
    let stem = file.strip_suffix(&format!(".{ext}")).unwrap_or(file);
    stem.strip_prefix(&format!("{key}-"))
        .filter(|rest| rest.chars().next().is_some_and(|c| c.is_ascii_digit()))
        .map(str::to_string)
}

/// The licence of each source of the initramfs busybox (`busybox-static.rhai`
/// SOURCES), per source: the binary is busybox linked statically with musl.
const BUSYBOX_LICENCES: [(&str, &str); 2] = [("busybox", "GPL-2.0-only"), ("musl", "MIT")];

/// The pinned sources of the recipes that make up the release: the default
/// set's recipes and their dependencies and the display server (group
/// components), and the initramfs busybox (its own group). The project's own
/// repositories stay out.
pub(super) fn recipe_sources(ctx: &mut Ctx, variant: &Variant) -> Result<Vec<Want>> {
    let repo = &variant.repo_root;
    let dir = repo.join("recipes");
    let mut files: Vec<(PathBuf, bool)> = crate::default_set::closure(repo, &variant.contract.desktop.recipes)?
        .iter()
        .map(|name| (dir.join(format!("{name}.rhai")), false))
        .collect();
    files.extend(crate::display_server::recipe(variant).map(|file| (file, false)));
    files.push((repo.join(crate::release::BUSYBOX_RECIPE), true));
    let libc = match variant.contract.profile.libc {
        Libc::Glibc => "glibc",
        Libc::Musl => "musl",
    };
    let mut wants = Vec::new();
    for (file, busybox) in files {
        let folder = file.parent().context("a recipe has a folder")?;
        let declaration =
            levitate_recipe::needs::declaration(&file, Some(folder)).with_context(|| format!("reading {}", file.display()))?;
        let declared = &declaration.declared;
        let licence = declared.about.as_ref().and_then(|about| about["license"].as_str()).map(str::to_string);
        let recipe = declaration.name().to_string();
        let Some(version) = declaration.version().map(str::to_string) else {
            ctx.fail(
                &file.display().to_string(),
                "the recipe declares no PACKAGE.version, so its sources cannot be named in SOURCES.txt",
                "give the recipe a PACKAGE.version, then build again (or build with --no-sources; such a build cannot \
                 be published)",
            );
            continue;
        };
        let sources: Vec<_> = declared
            .sources
            .iter()
            .filter(|(name, _)| name.as_str() != levitate_recipe::declarations::PACKAGES_SOURCE)
            .filter(|(_, source)| source.libc.is_none_or(|l| l.as_str() == libc))
            .collect();
        for (key, source) in &sources {
            use levitate_recipe::declarations::Origin;
            let label = format!("{} source {key}", file.display());
            let licences: BTreeSet<String> = if busybox {
                match BUSYBOX_LICENCES.iter().find(|(name, _)| name == key) {
                    Some((_, licence)) => BTreeSet::from([licence.to_string()]),
                    None => {
                        let way = format!(
                            "name the licence of source {key} in BUSYBOX_LICENCES (distro/builder/src/source_mirror/others.rs)"
                        );
                        ctx.fail(&label, "the initramfs busybox source has no licence on record", &way);
                        continue;
                    }
                }
            } else {
                licence.iter().cloned().collect()
            };
            let (upstream, how, world, asset, entry_version) = match &source.origin {
                Origin::Url { url, sha256 } => {
                    let file = url.split(['?', '#']).next().unwrap_or(url).rsplit('/').next().unwrap_or(url);
                    let entry_version = if busybox {
                        match file_version(file, key) {
                            Some(found) => found,
                            None => {
                                let way = format!("name the file <{key}>-<version>.<extension> in the recipe's SOURCES URL");
                                ctx.fail(&label, &format!("{file} names no version of {key}"), &way);
                                continue;
                            }
                        }
                    } else {
                        version.clone()
                    };
                    let asset = format!("recipe--{recipe}-{key}-{entry_version}.{}", extension(file));
                    (url.clone(), How::Pinned { url: url.clone(), sha256: sha256.clone() }, "recipe", asset, entry_version)
                }
                Origin::Git { git, commit, .. } => {
                    let name = repo_name(git);
                    let short = &commit[..commit.len().min(12)];
                    let asset = format!("git--{name}-{short}.tar");
                    let how = How::Git { url: git.clone(), commit: commit.clone(), name: name.clone() };
                    (format!("git+{git}@{commit}"), how, "git", asset, version.clone())
                }
            };
            if upstream.trim_start_matches("git+").starts_with(OWN) {
                continue;
            }
            wants.push(Want {
                group: if busybox { group::BUSYBOX } else { group::RECIPES },
                world: if busybox { "busybox" } else { world },
                name: if busybox || sources.len() > 1 { format!("{recipe}/{key}") } else { recipe.clone() },
                version: entry_version,
                licences,
                upstream: vec![upstream],
                asset: sanitize_asset(&asset),
                packages: BTreeSet::from([if busybox { "initramfs busybox".to_string() } else { format!("recipe {recipe}") }]),
                signature: None,
                how,
            });
        }
    }
    Ok(wants)
}

const BUN_GIT: &str = "https://github.com/oven-sh/bun";
const WEBKIT_GIT: &str = "https://github.com/oven-sh/WebKit";
/// Where a Bun tree pins its WebKit commit (`WEBKIT_VERSION`): newer trees in
/// the first, older ones in the second.
const WEBKIT_PIN_FILES: [&str; 2] = ["scripts/build/deps/webkit.ts", "cmake/tools/SetupWebKit.cmake"];
/// WebKit's licences: JavaScriptCore and WebCore are LGPL-2.0-or-later, much
/// of the rest BSD-2-Clause.
const WEBKIT_LICENCE: &str = "LGPL-2.0-or-later AND BSD-2-Clause";

/// The bare cache clone of `url`: `.artifacts/cache/git/<name>-<url hash>.git`.
fn git_cache(repo: &Path, url: &str, name: &str) -> PathBuf {
    let hash = &fetch::sha256_bytes(url.as_bytes())[..12];
    repo.join(".artifacts/cache/git").join(format!("{name}-{hash}.git"))
}

/// The commit tag `tag` of `url` points at (the peeled commit of an annotated tag).
fn tag_commit(repo: &Path, url: &str, tag: &str) -> Result<String> {
    let peeled = format!("refs/tags/{tag}^{{}}");
    let plain = format!("refs/tags/{tag}");
    let text = fetch::git_text(repo, &["ls-remote", url, &plain, &peeled])?;
    let mut found = None;
    for line in text.lines() {
        let mut fields = line.split_whitespace();
        let (Some(commit), Some(name)) = (fields.next(), fields.next()) else { continue };
        if name == peeled {
            return Ok(commit.to_string());
        }
        if name == plain {
            found = Some(commit.to_string());
        }
    }
    found.with_context(|| format!("{url} has no tag {tag}"))
}

/// File `path` of Bun's tree at `commit`: from the fetched tree, or when
/// planning (nothing big is downloaded) from GitHub's raw view of it.
fn bun_file(ctx: &Ctx, commit: &str, path: &str) -> Result<Option<String>> {
    if ctx.plan {
        return fetch::fetch_text(&format!("https://raw.githubusercontent.com/oven-sh/bun/{commit}/{path}"));
    }
    let cache = git_cache(ctx.repo, BUN_GIT, "bun");
    if let Some((_, reason)) = fetch::ensure_commits(&cache, BUN_GIT, &[commit.to_string()])?.first() {
        anyhow::bail!("commit {commit} of {BUN_GIT} could not be fetched: {reason}");
    }
    Ok(fetch::git_text(&cache, &["show", &format!("{commit}:{path}")]).ok())
}

/// The files of Bun's tree at `commit` under folder `dir` (paths from the
/// tree's root): from the fetched tree, or when planning from GitHub's API.
fn bun_list(ctx: &Ctx, commit: &str, dir: &str) -> Result<Vec<String>> {
    if ctx.plan {
        let url = format!("https://api.github.com/repos/oven-sh/bun/contents/{dir}?ref={commit}");
        let Some(text) = fetch::fetch_text(&url)? else { return Ok(Vec::new()) };
        let listed: serde_json::Value = serde_json::from_str(&text).with_context(|| format!("parsing {url}"))?;
        return Ok(listed
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|item| item["path"].as_str().map(str::to_string))
            .collect());
    }
    let cache = git_cache(ctx.repo, BUN_GIT, "bun");
    let text = fetch::git_text(&cache, &["ls-tree", "--name-only", commit, &format!("{dir}/")]).unwrap_or_default();
    Ok(text.lines().map(str::to_string).collect())
}

/// One library a Bun tree pins: its GitHub repository and the commit or tag.
struct BunDep {
    name: String,
    repo: String,
    pin: String,
    /// The pin file, for messages.
    file: String,
}

/// The first `"..."` string after `key` on a line of `text`.
fn quoted_after<'t>(text: &'t str, key: &str) -> Option<&'t str> {
    text.lines().find_map(|line| line.split_once(key).and_then(|(_, rest)| rest.split('"').nth(1)))
}

/// The value of `const NAME = "...";` in `text`.
fn ts_const<'t>(text: &'t str, name: &str) -> Option<&'t str> {
    let key = format!("const {name} =");
    text.lines().find_map(|line| line.split_once(key.as_str()).and_then(|(_, rest)| rest.split('"').nth(1)))
}

/// The library one `scripts/build/deps/<name>.ts` pins: `Ok(None)` for one
/// with no outside source (`in-tree`: it is in Bun's tree) or only headers
/// (`prebuilt` `*-headers`, nothing linked); `Err` when its pin cannot be read.
fn ts_dep(file: &str, text: &str) -> std::result::Result<Option<BunDep>, String> {
    let stem = file.rsplit('/').next().unwrap_or(file).trim_end_matches(".ts");
    let name = quoted_after(text, "name:").unwrap_or(stem).to_string();
    let Some((_, source)) = text.split_once("source:") else {
        return Err("it names no source".into());
    };
    let kind = quoted_after(source, "kind:").unwrap_or("");
    match kind {
        "in-tree" => return Ok(None),
        "prebuilt" if stem.ends_with("-headers") => return Ok(None),
        "github-archive" => {}
        other => return Err(format!("its source kind {other:?} is not one the source store reads (github-archive)")),
    }
    let repo = quoted_after(source, "repo:").ok_or("its source names no repo")?.to_string();
    let commit = source
        .lines()
        .find_map(|line| line.trim().strip_prefix("commit:"))
        .map(|value| value.trim().trim_end_matches(',').trim())
        .ok_or("its source names no commit")?;
    let pin = if let Some(literal) = commit.strip_prefix('"') {
        literal.trim_end_matches('"').to_string()
    } else {
        ts_const(text, commit).ok_or_else(|| format!("its commit {commit} is no const string in the file"))?.to_string()
    };
    Ok(Some(BunDep { name, repo, pin, file: file.to_string() }))
}

/// The library one older `cmake/targets/Build<Name>.cmake` pins
/// (`register_repository(... REPOSITORY <owner/name> COMMIT <commit>)`):
/// `Ok(None)` for a target with no repository.
fn cmake_dep(file: &str, text: &str) -> std::result::Result<Option<BunDep>, String> {
    let words: Vec<&str> = text.split_whitespace().collect();
    let after = |key: &str| words.iter().position(|w| *w == key).and_then(|i| words.get(i + 1)).map(|w| w.trim_matches(['"', ')']));
    let Some(repo) = after("REPOSITORY") else { return Ok(None) };
    let pin = after("COMMIT").or_else(|| after("TAG")).ok_or("it names a REPOSITORY but no COMMIT or TAG")?;
    let stem = file.rsplit('/').next().unwrap_or(file).trim_end_matches(".cmake");
    let name = stem.strip_prefix("Build").unwrap_or(stem).to_lowercase();
    Ok(Some(BunDep { name, repo: repo.to_string(), pin: pin.to_string(), file: file.to_string() }))
}

/// Letters and digits only, lower case: `lol-html` and `lolhtml` match.
fn squash(text: &str) -> String {
    text.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_lowercase()
}

/// Bun's LICENSE.md table of linked libraries: (names it can be known by,
/// licence as written), with markdown links reduced to their text.
fn licence_table(text: &str) -> Vec<(BTreeSet<String>, String)> {
    let plain = |cell: &str| {
        let mut out = String::new();
        let mut rest = cell;
        while let Some(start) = rest.find('[') {
            out.push_str(&rest[..start]);
            let Some(close) = rest[start..].find("](") else { break };
            out.push_str(&rest[start + 1..start + close]);
            rest = &rest[start + close..];
            rest = rest.find(')').map(|end| &rest[end + 1..]).unwrap_or("");
        }
        out.push_str(rest);
        out.replace('`', "").trim().to_string()
    };
    let mut rows = Vec::new();
    for line in text.lines().filter(|line| line.starts_with("| [")) {
        let cells: Vec<&str> = line.trim_matches('|').split('|').collect();
        let [library, licence, ..] = cells.as_slice() else { continue };
        let mut names = BTreeSet::new();
        if let Some(name) = library.split('`').nth(1) {
            names.insert(squash(name));
        }
        if let Some(url) = library.split("](").nth(1).and_then(|rest| rest.split(')').next()) {
            if let Some(path) = url.strip_prefix("https://github.com/") {
                let mut parts = path.split('/');
                if let (Some(_), Some(repo)) = (parts.next(), parts.next()) {
                    names.insert(squash(repo));
                }
            }
        }
        rows.push((names, plain(licence)));
    }
    rows
}

/// Licences of the Bun dependencies its LICENSE.md table leaves out, as
/// their own trees state them: HdrHistogram_c's LICENSE.txt (BSD-2-Clause,
/// or CC0 as public domain dedication) and rust-argon2's Cargo.toml
/// (`license = "MIT/Apache-2.0"`).
const BUN_DEP_LICENCES: [(&str, &str); 2] = [("hdrhistogram", "BSD-2-Clause OR CC0-1.0"), ("rust-argon2", "MIT OR Apache-2.0")];

/// The files of oven-sh/WebKit that build the ICU its Linux release bundles
/// (`ADD --checksum=sha256:<hex> <icu4c-*-sources.tgz>`): glibc, then musl.
const WEBKIT_ICU_FILES: [&str; 2] = ["Dockerfile", "Dockerfile.musl"];

/// The ICU source tarballs the WebKit release at `webkit` builds into its
/// Linux libraries, with their SHA-256: read from its Dockerfiles through
/// GitHub's raw view (the WebKit archive, mirrored too, holds the same
/// files and ICU's patch). Where they name `${ICU_VERSION}` and `${ICU_SHA256}`,
/// `icu/source.json` of the same tree has the values.
fn webkit_icu(webkit: &str) -> Result<Vec<(String, String)>> {
    let mut found: Vec<(String, String)> = Vec::new();
    let read = |file: &str| fetch::fetch_text(&format!("https://raw.githubusercontent.com/oven-sh/WebKit/{webkit}/{file}"));
    for file in WEBKIT_ICU_FILES {
        let Some(mut text) = read(file)? else { continue };
        if text.contains("${ICU_VERSION}") {
            let pin = read("icu/source.json")?.context("the Dockerfile names ${ICU_VERSION}, and there is no icu/source.json")?;
            let pin: serde_json::Value = serde_json::from_str(&pin).context("icu/source.json does not parse")?;
            for (name, key) in [("${ICU_VERSION}", "version"), ("${ICU_SHA256}", "sha256")] {
                text = text.replace(name, pin[key].as_str().with_context(|| format!("icu/source.json has no {key}"))?);
            }
        }
        for line in text.lines() {
            let Some(rest) = line.trim().strip_prefix("ADD --checksum=sha256:") else { continue };
            let mut words = rest.split_whitespace();
            let (Some(sha256), Some(source)) = (words.next(), words.next()) else { continue };
            let name = source.rsplit('/').next().unwrap_or(source);
            if name.starts_with("icu4c-") && !found.iter().any(|(u, _)| u == source) {
                found.push((source.to_string(), sha256.to_lowercase()));
            }
        }
    }
    Ok(found)
}

/// The `world` of a crates.io crate Bun links; its licence is read from the
/// downloaded crate after collection ([`crate_licences`]).
pub(super) const CRATE_WORLD: &str = "crate";
/// The licence column of a crate whose Cargo.toml states none that can be read.
const CRATE_LICENCE_UNREAD: &str = "see crate";
const CRATES_IO_INDEX: &str = "registry+https://github.com/rust-lang/crates.io-index";

/// The crates.io packages of a Bun tree's `Cargo.lock`, as
/// `(name, version, checksum)`; every one, build, dev and every target alike.
/// `Err` for a registry package without a checksum.
fn lock_crates(text: &str) -> std::result::Result<Vec<(String, String, String)>, String> {
    let lock: toml::Value = toml::from_str(text).map_err(|error| format!("Cargo.lock does not parse: {error}"))?;
    let mut crates = Vec::new();
    for package in lock.get("package").and_then(|p| p.as_array()).into_iter().flatten() {
        let field = |key: &str| package.get(key).and_then(|v| v.as_str());
        if field("source") != Some(CRATES_IO_INDEX) {
            continue;
        }
        let (Some(name), Some(version)) = (field("name"), field("version")) else {
            return Err("a crates.io package in Cargo.lock has no name or version".into());
        };
        let checksum = field("checksum").ok_or_else(|| format!("crate {name} {version} has no checksum in Cargo.lock"))?;
        crates.push((name.to_string(), version.to_string(), checksum.to_lowercase()));
    }
    Ok(crates)
}

/// The wants of a `Cargo.lock`'s crates ([`lock_crates`]), named `<prefix>/crate/<name>`.
fn crate_wants(
    crates: Vec<(String, String, String)>,
    group: &'static str,
    prefix: &str,
    packages: &BTreeSet<String>,
) -> Vec<Want> {
    crates
        .into_iter()
        .map(|(name, version, checksum)| {
            let url = format!("https://static.crates.io/crates/{name}/{name}-{version}.crate");
            Want {
                group,
                world: CRATE_WORLD,
                name: format!("{prefix}/crate/{name}"),
                version: version.clone(),
                licences: BTreeSet::new(),
                upstream: vec![url.clone()],
                asset: sanitize_asset(&format!("crate--{name}-{version}.crate")),
                packages: packages.clone(),
                signature: None,
                how: How::Pinned { url, sha256: checksum },
            }
        })
        .collect()
}

/// The Rust core utilities (`crate::core_utilities`).
pub(super) fn core_utilities(ctx: &Ctx) -> Result<Vec<Want>> {
    use crate::core_utilities::{Release, GIT, LICENCE};
    let release = Release::pinned(ctx.repo)?;
    let used_by = format!("uutils coreutils {} (the base's core utilities)", release.version);
    upstream_program(ctx, GIT, &release, "uutils-coreutils", LICENCE, used_by)
}

/// sudo-rs (`crate::sudo_rs`).
pub(super) fn sudo(ctx: &Ctx, variant: &Variant) -> Result<Vec<Want>> {
    use crate::sudo_rs::{applies, pinned, GIT, LICENCE};
    if !applies(variant) {
        return Ok(Vec::new());
    }
    let release = pinned(ctx.repo)?;
    let used_by = format!("sudo-rs {} (the base's sudo)", release.version);
    upstream_program(ctx, GIT, &release, "sudo-rs", LICENCE, used_by)
}

/// A Rust program the base takes from its upstream's release: the source at the
/// release's commit, as a `git archive` tar, and every crate its `Cargo.lock`
/// names.
fn upstream_program(
    ctx: &Ctx,
    git: &str,
    release: &crate::core_utilities::Release,
    name: &str,
    licence: &str,
    used_by: String,
) -> Result<Vec<Want>> {
    let commit = &release.commit;
    let lock = if ctx.plan {
        let raw = git.replace("https://github.com/", "https://raw.githubusercontent.com/");
        fetch::fetch_text(&format!("{raw}/{commit}/Cargo.lock"))?
            .with_context(|| format!("{git} has no Cargo.lock at {commit}"))?
    } else {
        fetch::git_text(&commit_cache(ctx.repo, git, commit, name)?, &["show", &format!("{commit}:Cargo.lock")])?
    };
    let crates = lock_crates(&lock).map_err(|reason| anyhow::anyhow!("{name} {}: {reason}", release.version))?;
    let packages = BTreeSet::from([used_by]);
    let mut wants = vec![Want {
        group: group::RECIPES,
        world: "git",
        name: name.into(),
        version: release.version.clone(),
        licences: BTreeSet::from([licence.to_string()]),
        upstream: vec![format!("git+{git}@{commit}")],
        asset: sanitize_asset(&format!("git--{name}-{}.tar", &commit[..12])),
        packages: packages.clone(),
        signature: None,
        how: How::Git { url: git.into(), commit: commit.clone(), name: name.into() },
    }];
    wants.extend(crate_wants(crates, group::RECIPES, name, &packages));
    Ok(wants)
}

/// The licence a downloaded `.crate` (a gzip tar of `<name>-<version>/`)
/// states in its Cargo.toml: `license`, else `license-file` as
/// `LicenseRef-file:<path>`.
fn crate_licence(path: &Path, name: &str, version: &str) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(std::io::BufReader::new(file)));
    let wanted = format!("{name}-{version}/Cargo.toml");
    for entry in archive.entries().ok()? {
        let mut entry = entry.ok()?;
        if entry.path().ok()?.to_string_lossy() != wanted {
            continue;
        }
        let mut text = String::new();
        std::io::Read::read_to_string(&mut entry, &mut text).ok()?;
        let manifest: toml::Value = toml::from_str(&text).ok()?;
        let package = manifest.get("package")?;
        if let Some(licence) = package.get("license").and_then(|v| v.as_str()).filter(|l| !l.trim().is_empty()) {
            return Some(licence.trim().replace('/', " OR "));
        }
        return package.get("license-file").and_then(|v| v.as_str()).map(|f| format!("LicenseRef-file:{f}"));
    }
    None
}

/// Fills the licence of every collected crate entry from its crate's
/// Cargo.toml; one that states none that can be read gets "see crate".
pub(super) fn crate_licences(repo: &Path, entries: &mut [super::Entry]) {
    for entry in entries.iter_mut().filter(|e| e.world == CRATE_WORLD) {
        let name = entry.name.rsplit('/').next().unwrap_or(&entry.name).to_string();
        let licence = crate_licence(&repo.join(&entry.store), &name, &entry.version);
        entry.licences = vec![licence.unwrap_or_else(|| CRATE_LICENCE_UNREAD.to_string())];
    }
}

/// Pin files that could not be read: `(file, reason)`.
type Unreadable = Vec<(String, String)>;

/// Every library a Bun tree pins for static linking but WebKit (named
/// separately): the `scripts/build/deps/*.ts` files `index.ts` imports, else
/// an older tree's `cmake/targets/Build*.cmake`. A file whose pin cannot be
/// read is in the second list.
fn bun_deps(ctx: &Ctx, bun: &str) -> Result<(Vec<BunDep>, Unreadable)> {
    let mut deps = Vec::new();
    let mut unreadable = Vec::new();
    if let Some(index) = bun_file(ctx, bun, "scripts/build/deps/index.ts")? {
        for line in index.lines().filter(|line| line.trim_start().starts_with("import ")) {
            let Some(module) = line.split(" from \"./").nth(1).and_then(|rest| rest.split('"').next()) else { continue };
            if module == "webkit.ts" {
                continue;
            }
            let file = format!("scripts/build/deps/{module}");
            match bun_file(ctx, bun, &file)? {
                Some(text) => match ts_dep(&file, &text) {
                    Ok(dep) => deps.extend(dep),
                    Err(reason) => unreadable.push((file, reason)),
                },
                None => unreadable.push((file, "index.ts imports it but the tree has no such file".into())),
            }
        }
        return Ok((deps, unreadable));
    }
    let files = bun_list(ctx, bun, "cmake/targets")?;
    anyhow::ensure!(!files.is_empty(), "Bun {bun} has neither scripts/build/deps/index.ts nor cmake/targets");
    for file in files.iter().filter(|f| f.ends_with(".cmake") && !f.ends_with("BuildWebKit.cmake")) {
        let Some(text) = bun_file(ctx, bun, file)? else { continue };
        match cmake_dep(file, &text) {
            Ok(dep) => deps.extend(dep),
            Err(reason) => unreadable.push((file.clone(), reason)),
        }
    }
    Ok((deps, unreadable))
}

/// The WebKit commit a pin file states: the 40-hex word on its `WEBKIT_VERSION` line.
fn webkit_commit(text: &str) -> Option<String> {
    text.lines().filter(|line| line.contains("WEBKIT_VERSION")).find_map(|line| {
        line.split(|c: char| !c.is_ascii_hexdigit())
            .find(|word| word.len() == 40)
            .map(str::to_lowercase)
    })
}

/// Bun's source at the tag `bun-toolchain.rhai` pins and oven-sh/WebKit at the
/// commit that tree pins, as `git archive` tars.
pub(super) fn bun(ctx: &mut Ctx, repo: &Path) -> Result<Vec<Want>> {
    let recipe = repo.join(crate::tui_binary::BUN_RECIPE);
    let folder = recipe.parent().context("a recipe has a folder")?;
    let declaration =
        levitate_recipe::needs::declaration(&recipe, Some(folder)).with_context(|| format!("reading {}", recipe.display()))?;
    let version = declaration.version().with_context(|| format!("{} has no PACKAGE version", recipe.display()))?.to_string();
    let tag = format!("bun-v{version}");
    let bun = tag_commit(ctx.repo, BUN_GIT, &tag)?;
    let mut webkit = None;
    for path in WEBKIT_PIN_FILES {
        if let Some(text) = bun_file(ctx, &bun, path)? {
            webkit = webkit_commit(&text);
            if webkit.is_some() {
                break;
            }
        }
    }
    let webkit = webkit.with_context(|| {
        format!("Bun {tag} ({bun}) states no WEBKIT_VERSION commit in {}", WEBKIT_PIN_FILES.join(" or "))
    })?;
    let (deps, unreadable) = bun_deps(ctx, &bun)?;
    let table = licence_table(&bun_file(ctx, &bun, "LICENSE.md")?.unwrap_or_default());
    let packages = BTreeSet::from(["the install TUI's Bun runtime (bun build --compile)".to_string()]);
    let git = |url: &str, name: &str, commit: &str, version: String, licence: &str| Want {
        group: group::BUN,
        world: "git",
        name: name.to_string(),
        version,
        licences: BTreeSet::from([licence.to_string()]),
        upstream: vec![format!("git+{url}@{commit}")],
        asset: sanitize_asset(&format!("git--{name}-{}.tar", &commit[..12])),
        packages: packages.clone(),
        signature: None,
        how: How::Git { url: url.to_string(), commit: commit.to_string(), name: name.to_string() },
    };
    let mut wants = vec![
        git(BUN_GIT, "bun", &bun, version.clone(), crate::tui_binary::BUN_LICENCE),
        git(WEBKIT_GIT, "WebKit", &webkit, format!("{} (pinned by {tag})", &webkit[..12]), WEBKIT_LICENCE),
    ];
    let way = |file: &str| {
        ctx.way(&format!(
            "read the pin in {file} of Bun {tag} by hand and teach the parser in distro/builder/src/source_mirror/others.rs \
             (bun_deps) its form"
        ))
    };
    let mut failures = Vec::new();
    for (file, reason) in unreadable {
        failures.push((format!("bun {tag} dependency {file}"), reason, way(&file)));
    }
    for dep in deps {
        let url = format!("https://github.com/{}", dep.repo);
        let commit = if dep.pin.len() == 40 && dep.pin.bytes().all(|b| b.is_ascii_hexdigit()) {
            dep.pin.to_lowercase()
        } else {
            match tag_commit(ctx.repo, &url, &dep.pin) {
                Ok(commit) => commit,
                Err(error) => {
                    failures.push((format!("bun {tag} dependency {}", dep.name), format!("{error:#} ({})", dep.file), way(&dep.file)));
                    continue;
                }
            }
        };
        let keys = BTreeSet::from([squash(&dep.name), squash(&repo_name(&url))]);
        let licence = table
            .iter()
            .find(|(names, _)| !names.is_disjoint(&keys))
            .map(|(_, licence)| licence.clone())
            .or_else(|| BUN_DEP_LICENCES.iter().find(|(name, _)| *name == dep.name).map(|(_, licence)| licence.to_string()));
        let version = if commit.starts_with(&dep.pin.to_lowercase()) { commit[..12].to_string() } else { dep.pin.clone() };
        let mut want = git(&url, &repo_name(&url), &commit, version, "");
        want.name = format!("bun/{}", dep.name);
        want.licences = licence.into_iter().collect();
        wants.push(want);
    }
    match bun_file(ctx, &bun, "Cargo.lock").map(|text| text.map(|text| lock_crates(&text))) {
        Ok(Some(Ok(crates))) => wants.extend(crate_wants(crates, group::BUN, "bun", &packages)),
        // A tree from before Bun's Rust rewrite has no Cargo.lock and links no crates.
        Ok(None) => {}
        Ok(Some(Err(reason))) => failures.push((format!("bun {tag} Cargo.lock"), reason, way("Cargo.lock"))),
        Err(error) => failures.push((format!("bun {tag} Cargo.lock"), format!("{error:#}"), way("Cargo.lock"))),
    }
    match webkit_icu(&webkit) {
        Ok(found) if !found.is_empty() => {
            for (url, sha256) in found {
                let file = url.rsplit('/').next().unwrap_or(&url).to_string();
                // icu4c-78.3-sources.tgz
                let version = file.trim_start_matches("icu4c-").split("-sources").next().unwrap_or(&file).to_string();
                wants.push(Want {
                    group: group::BUN,
                    world: "recipe",
                    name: "bun/icu4c".into(),
                    version: version.clone(),
                    licences: BTreeSet::from(["Unicode-3.0".to_string()]),
                    upstream: vec![url.clone()],
                    asset: sanitize_asset(&format!("recipe--bun-icu4c-{version}.{}", extension(&file))),
                    packages: packages.clone(),
                    signature: None,
                    how: How::Pinned { url, sha256 },
                });
            }
        }
        Ok(_) => failures.push((
            format!("bun {tag} ICU"),
            format!("WebKit {} names no icu4c source tarball in {}", &webkit[..12], WEBKIT_ICU_FILES.join(" or ")),
            way("the WebKit Dockerfiles"),
        )),
        Err(error) => failures.push((format!("bun {tag} ICU"), format!("{error:#}"), way("the WebKit Dockerfiles"))),
    }
    for (label, reason, way) in failures {
        ctx.fail(&label, &reason, &way);
    }
    Ok(wants)
}

/// `git archive` of `commit` of `url` as `git--<name>-<commit12>.tar`, from a
/// bare cache clone `.artifacts/cache/git/<name>-<url hash>.git`.
pub(super) fn git_archive(ctx: &mut Ctx, url: &str, commit: &str, name: &str) -> Result<Got> {
    let temp = ctx.store.temp()?;
    archive_into(ctx.repo, url, commit, name, temp.reopen()?)?;
    let (sha256, size) = ctx.store.add(temp)?;
    Ok(Got { sha256, size, signature: None, upstream: vec![format!("git+{url}@{commit}")] })
}

/// The bare cache clone of `url` with `commit` in it.
fn commit_cache(repo: &Path, url: &str, commit: &str, name: &str) -> Result<PathBuf> {
    let cache = git_cache(repo, url, name);
    if let Some((_, reason)) = fetch::ensure_commits(&cache, url, &[commit.to_string()])?.first() {
        anyhow::bail!("commit {commit} of {url} could not be fetched: {reason}");
    }
    Ok(cache)
}

/// Writes the `git archive` tar of `commit` of `url` (a folder `<name>-<commit12>`) to `out`.
pub(super) fn archive_into(repo: &Path, url: &str, commit: &str, name: &str, out: std::fs::File) -> Result<()> {
    let cache = commit_cache(repo, url, commit, name)?;
    let prefix = format!("--prefix={name}-{}/", &commit[..commit.len().min(12)]);
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(&cache)
        .args(["archive", "--format=tar", &prefix, commit])
        .stdout(out)
        .output()
        .context("running git archive")?;
    anyhow::ensure!(output.status.success(), "git archive of {commit} failed: {}", String::from_utf8_lossy(&output.stderr).trim());
    Ok(())
}

/// The build scripts of the release.
pub(super) struct BuildTar {
    superproject: String,
    builder: String,
    recipes: String,
}

/// The want of `levitate-build-<commit12>.tar` for the superproject's `HEAD`.
pub(super) fn build_tar(repo: &Path) -> Result<Want> {
    let (superproject, recipes) = super::commits(repo)?;
    let builder = super::gitlink(repo, &superproject, "distro/builder")?;
    let short = superproject[..12].to_string();
    Ok(Want {
        group: group::BUILD,
        world: "build",
        name: "levitate-build".into(),
        version: short.clone(),
        licences: BTreeSet::new(),
        upstream: vec![format!("https://github.com/LevitateOS/LevitateOS/tree/{superproject}")],
        asset: sanitize_asset(&format!("build--levitate-build-{short}.tar")),
        packages: BTreeSet::from(["build scripts".to_string()]),
        signature: None,
        how: How::Build(BuildTar { superproject, builder, recipes }),
    })
}

/// Writes the build tar: `levitate-build-<commit12>/` holding
/// `distro/variants` and `LICENSES` of the superproject commit,
/// `distro/builder/os-recipes` of the builder submodule's commit and
/// `recipes/` of the recipes submodule's commit, deterministic.
pub(super) fn write_build_tar(ctx: &mut Ctx, spec: &BuildTar) -> Result<Got> {
    let repo = ctx.repo;
    let top = format!("levitate-build-{}/", &spec.superproject[..12]);
    let mut members: Vec<Member> = Vec::new();
    let archive = |dir: &Path, commit: &str, paths: &[&str], prefix: &str| -> Result<Vec<Member>> {
        let mut args = vec!["archive", "--format=tar", commit];
        args.extend(paths.iter().copied());
        let stream = fetch::git(dir, &args).with_context(|| format!("git archive of {commit} in {}", dir.display()))?;
        tarball::read_members(stream.as_slice(), prefix)
    };
    members.extend(archive(repo, &spec.superproject, &["distro/variants", "LICENSES"], &top)?);
    members.extend(archive(&repo.join("distro/builder"), &spec.builder, &["os-recipes"], &format!("{top}distro/builder/"))?);
    members.extend(archive(&repo.join("recipes"), &spec.recipes, &[], &format!("{top}recipes/"))?);
    let temp = ctx.store.temp()?;
    tarball::write(members, std::io::BufWriter::new(temp.as_file()))?;
    let (sha256, size) = ctx.store.add(temp)?;
    Ok(Got { sha256, size, signature: None, upstream: Vec::new() })
}
