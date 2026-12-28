//! The Rust core utilities (uutils coreutils) of the base systems: the release
//! `os-recipes/uutils-coreutils/metadata.rhai` pins, put into the base by the
//! package-effects step (`core-utilities.rhai`, which says what goes where).
//! LevitateOS and AcornOS take upstream's programs (`uutils-coreutils.rhai`
//! downloads them). Upstream's glibc program needs a newer glibc than Rocky Linux 10
//! has, so EmberOS's is compiled from the same commit in the compiler image
//! (`uutils-coreutils-build.rhai`) and kept as the prebuilt `core-utilities ember`
//! (`crate::prebuilt`): an image build downloads it and compiles only when it is
//! missing.
//!
//! The third-party notice of the three programs is a file in this repository,
//! `uutils-coreutils/THIRD-PARTY-LICENSES.txt`, which names the version it was made
//! for; [`payload`] refuses another one, and [`write_notice`] (`artifact
//! uutils-notice`) makes it again.
use anyhow::{ensure, Context, Result};
use distro_contract::profile::PackageBackend;
use distro_contract::{PackageUpstream, Variant};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::notices::{self, Notice};
use crate::process::Cmd;
use crate::recipe::Invocation;

const RECIPE: &str = "distro/builder/os-recipes/uutils-coreutils.rhai";
const BUILD_RECIPE: &str = "distro/builder/os-recipes/uutils-coreutils-build.rhai";
const METADATA: &str = "distro/builder/os-recipes/uutils-coreutils/metadata.rhai";
const NOTICE: &str = "distro/builder/os-recipes/uutils-coreutils/THIRD-PARTY-LICENSES.txt";
/// The upstream repository; the source offer names its commit.
pub(crate) const GIT: &str = "https://github.com/uutils/coreutils";
pub(crate) const LICENCE: &str = "MIT";
/// The two programs of the release: the target each is compiled for and the
/// cargo features upstream's release job (`.github/workflows/CICD.yml`) gives
/// it, on top of the default ones. The one EmberOS compiles has the glibc
/// program's features without `uudoc`, so it links no crate that one does not.
const BUILDS: [(&str, &[&str]); 2] = [
    ("x86_64-unknown-linux-gnu", &["feat_os_unix", "openssl", "uudoc"]),
    ("x86_64-unknown-linux-musl", &["feat_os_unix_musl"]),
];

/// The files of the prebuilt `core-utilities`: what [`BUILD_RECIPE`] gives, and the
/// third-party notice, since the published program goes out with its licences.
pub(crate) const PREBUILT_FILES: [&str; 3] = ["coreutils", "LICENSE", notices::NOTICE_FILE];

/// The pinned release of a program taken from its upstream (`metadata.rhai`).
pub(crate) struct Release {
    pub version: String,
    /// The commit of the release tag.
    pub commit: String,
    /// The Rust upstream compiled it with.
    pub rust: String,
}

impl Release {
    /// The uutils coreutils release.
    pub(crate) fn pinned(repo: &Path) -> Result<Self> {
        Self::read(repo, METADATA)
    }

    /// The release the pin `metadata` (relative to the repository) names.
    pub(crate) fn read(repo: &Path, metadata: &str) -> Result<Self> {
        let path = repo.join(metadata);
        let engine = rhai::Engine::new();
        let ast = engine
            .compile_file(path.clone())
            .map_err(|e| anyhow::anyhow!("{e}"))
            .with_context(|| format!("reading the pin in {}", path.display()))?;
        let text = |name: &str| {
            engine
                .call_fn::<String>(&mut rhai::Scope::new(), &ast, name, ())
                .map_err(|e| anyhow::anyhow!("{metadata} {name}: {e}"))
        };
        Ok(Self { version: text("version")?, commit: text("commit")?, rust: text("rust")? })
    }

    /// The notice's title, by which a notice of another version is refused.
    fn title(&self) -> String {
        format!("uutils coreutils {}", self.version)
    }
}

/// Where a variant's program comes from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Program {
    /// Upstream's release, for this C library (`LIBC` of [`RECIPE`]).
    Upstream(&'static str),
    /// Compiled by this project ([`BUILD_RECIPE`]).
    Compiled,
}

impl Program {
    pub(crate) fn of(variant: &Variant) -> Self {
        let backend = variant.contract.profile.packages;
        match (backend, variant.contract.sources.rootfs_source.base.upstream(backend)) {
            (PackageBackend::Rpm, PackageUpstream::Fedora) => Self::Upstream("glibc"),
            (PackageBackend::Apk, _) => Self::Upstream("musl"),
            (PackageBackend::Rpm, _) => Self::Compiled,
        }
    }
}

/// The package-effects step's inputs `coreutils` (the program and upstream's
/// licence) and `coreutils_notice`.
pub(crate) fn payload(repo: &Path, variant: &Variant, work: &Path) -> Result<[(&'static str, PathBuf); 2]> {
    let notice = checked_notice(repo)?;
    let program = match Program::of(variant) {
        Program::Upstream(libc) => Invocation::new(repo, "install", repo.join(RECIPE), work.join("uutils-coreutils"))
            .define("LIBC", libc)
            .run()
            .context("downloading the uutils coreutils release")?
            .directory("payload")?,
        Program::Compiled => compiled(repo, variant)?,
    };
    Ok([("coreutils", program), ("coreutils_notice", notice)])
}

/// The notice, after checking that it was made for the pinned release and for the
/// Rust of the compiler image, whose standard library EmberOS's program links.
fn checked_notice(repo: &Path) -> Result<PathBuf> {
    let release = Release::pinned(repo)?;
    let notice = repo.join(NOTICE);
    let text = fs::read_to_string(&notice).with_context(|| format!("reading {}", notice.display()))?;
    let std = format!("Rust standard library {}", notices::pinned_rust_version(repo)?);
    ensure!(
        text.lines().next().is_some_and(|line| line.ends_with(&format!(": {}", release.title())))
            && text.lines().any(|line| line == std),
        "{NOTICE} is not the notice of {} with the {std}; write it again: \
         cargo run -p distro-builder -- --repo-root . artifact uutils-notice",
        release.title()
    );
    Ok(notice)
}

/// The folder with the program this project compiles for `variant`: from the
/// prebuilt cache, a download or a compile (`crate::prebuilt::obtain`).
fn compiled(repo: &Path, variant: &Variant) -> Result<PathBuf> {
    use crate::prebuilt::{obtain, Family};
    let obtained = obtain(
        repo,
        Family::CoreUtilities,
        &variant.id,
        || prebuilt_key(repo, variant),
        &PREBUILT_FILES,
        || BTreeMap::from([(GIT.to_string(), Release::pinned(repo).map(|r| r.commit).unwrap_or_default())]),
        || compile(repo),
    )?;
    Ok(obtained.path("coreutils")?.parent().context("the program has a folder")?.to_path_buf())
}

fn compile(repo: &Path) -> Result<Vec<(String, PathBuf)>> {
    let notice = checked_notice(repo)?;
    let payload = Invocation::new(
        repo,
        "install",
        repo.join(BUILD_RECIPE),
        repo.join(".artifacts/work/uutils-coreutils-build"),
    )
    .jobs(std::thread::available_parallelism().map_or(1, |n| n.get()).clamp(1, 16))
    .discard_superseded()
    .run()
    .context("compiling uutils coreutils")?
    .directory("payload")?;
    Ok(PREBUILT_FILES
        .iter()
        .map(|name| {
            let path = if *name == notices::NOTICE_FILE { notice.clone() } else { payload.join(name) };
            (name.to_string(), path)
        })
        .collect())
}

/// `prebuilt build core-utilities <distro>`: compiles the program into the local cache.
pub(crate) fn build_cache(repo: &Path, variant: &Variant) -> Result<()> {
    compiles(variant)?;
    compiled(repo, variant)?;
    Ok(())
}

fn compiles(variant: &Variant) -> Result<()> {
    ensure!(
        Program::of(variant) == Program::Compiled,
        "{} takes its core utilities from upstream's release; there is nothing to compile for it",
        variant.id
    );
    Ok(())
}

/// The key of the program compiled for `variant`: the build recipe with the pin it
/// imports (the source's commit, and by its `Cargo.lock` every crate), the image it
/// runs in (the Rust, the C compiler and the glibc) and the notice beside it.
pub(crate) fn prebuilt_key(repo: &Path, variant: &Variant) -> Result<crate::prebuilt::Key> {
    compiles(variant)?;
    let recipe = repo.join(BUILD_RECIPE);
    let mut fields = vec![
        ("family", crate::prebuilt::Family::CoreUtilities.name().to_string()),
        ("distro", variant.id.clone()),
        ("recipe", crate::compose::recipe_identity(repo, &recipe)?),
        ("notice", crate::prebuilt::file_digest(&repo.join(NOTICE))?),
    ];
    fields.extend(crate::recipe::RunImages::of(repo, &[&recipe])?.key_fields(repo, "compiler_image", "minimal_image")?);
    fields.push(("behaviour", crate::prebuilt::behaviour()));
    Ok(crate::prebuilt::Key::new(&fields))
}

/// The fields the payload adds to the configured tree's key.
pub(crate) fn key_fields(repo: &Path, variant: &Variant) -> Result<Vec<(String, String)>> {
    let (program, recipe) = match Program::of(variant) {
        Program::Upstream(libc) => (libc, crate::compose::recipe_identity(repo, &repo.join(RECIPE))?),
        Program::Compiled => ("compiled", prebuilt_key(repo, variant)?.hex),
    };
    Ok(vec![
        ("coreutils".into(), program.into()),
        ("coreutils-recipe".into(), recipe),
        ("coreutils-notice".into(), crate::prebuilt::file_digest(&repo.join(NOTICE))?),
    ])
}

/// Writes the notice of the pinned release again: the crates its two programs
/// link, from the `Cargo.lock` of the tagged source, the Rust standard library
/// and musl of the Rust it was compiled with, and the OpenSSL the glibc
/// program links statically; then the standard library of the compiler image's
/// Rust, for the program compiled from the same source for EmberOS. Needs the
/// network, and both Rusts' `rust-src`.
pub fn write_notice(repo: &Path) -> Result<PathBuf> {
    let release = Release::pinned(repo)?;
    let temp = tempfile::tempdir().context("creating a folder for the uutils source")?;
    let manifest = fetch_source(repo, GIT, &release, "uutils-coreutils", temp.path())?;

    let mut notice = Notice::new(release.title());
    notice.note("uutils coreutils' own licence (MIT) is installed beside this file as LICENSE.");
    notice.note("This notice covers the glibc program (LevitateOS) and the musl program (AcornOS) of the release,");
    notice.note("and the program compiled from the release's source for EmberOS, which uses the system's OpenSSL.");
    for (target, features) in BUILDS {
        let metadata = notices::workspace_metadata(&manifest, None, target, features)?;
        notice.add_linked(repo, &metadata, &["coreutils"])?;
        if features.contains(&"openssl") {
            notice.add_openssl_src(&metadata)?;
        }
    }
    add_std(repo, &mut notice, &release.rust)?;
    notice.add_musl_for(repo, &release.rust)?;
    add_std(repo, &mut notice, &notices::pinned_rust_version(repo)?)?;
    let path = repo.join(NOTICE);
    fs::write(&path, notice.render()).with_context(|| format!("writing {}", path.display()))?;
    Ok(path)
}

/// Puts the source of `release` of `git` into `temp`, with its crates in cargo's
/// cache, and returns its `Cargo.toml`.
pub(crate) fn fetch_source(repo: &Path, git: &str, release: &Release, name: &str, temp: &Path) -> Result<PathBuf> {
    let archive = temp.join("source.tar");
    let source = temp.join("source");
    fs::create_dir(&source)?;
    crate::source_mirror::archive_commit(repo, git, &release.commit, name, &archive)?;
    Cmd::new("tar")
        .args(["-x", "--strip-components=1", "-f"])
        .arg(&archive)
        .arg("-C")
        .arg(&source)
        .error_msg(format!("unpacking the source of {name}"))
        .run()?;
    let manifest = source.join("Cargo.toml");
    Cmd::new("cargo")
        .args(["fetch", "--locked", "--manifest-path"])
        .arg(&manifest)
        .dir(&source)
        .error_msg(format!("downloading the crates of {name} (cargo fetch --locked)"))
        .run()?;
    Ok(manifest)
}

/// Adds the standard library of Rust `rust`, which the program was compiled with.
pub(crate) fn add_std(repo: &Path, notice: &mut Notice, rust: &str) -> Result<()> {
    // That Rust's `rust-src` does not vendor the crates std links.
    let library = notices::rust_src_library(rust)?.0;
    Cmd::new("cargo")
        .args(["fetch", "--locked", "--manifest-path"])
        .arg(library.join("Cargo.toml"))
        .dir(&library)
        .env("RUSTC_BOOTSTRAP", "1")
        .error_msg(format!("downloading the crates of Rust {rust}'s standard library (cargo fetch --locked)"))
        .run()?;
    notice.add_rust_std_version(repo, rust)
}
