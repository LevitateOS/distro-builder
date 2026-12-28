//! sudo-rs, the sudo of LevitateOS and EmberOS: the release
//! `os-recipes/sudo-rs/metadata.rhai` pins, downloaded by `sudo-rs.rhai` and put
//! in the place of the distribution's C sudo by the package-effects step
//! (`sudo.rhai`, which says what goes where). AcornOS has Alpine's package of it
//! beside doas, and takes only the settings of the AI mark from here.
//!
//! The programs are upstream's, so their third-party notice is a file in this
//! repository, `sudo-rs/THIRD-PARTY-LICENSES.txt`, which names the version it was
//! made for; [`payload`] refuses another one, and [`write_notice`] (`artifact
//! sudo-rs-notice`) makes it again.
use anyhow::{ensure, Context, Result};
use distro_contract::profile::PackageBackend;
use distro_contract::Variant;
use std::fs;
use std::path::{Path, PathBuf};

use crate::core_utilities::{self, Release};
use crate::notices::{self, Notice};
use crate::recipe::Invocation;

const RECIPE: &str = "distro/builder/os-recipes/sudo-rs.rhai";
const METADATA: &str = "distro/builder/os-recipes/sudo-rs/metadata.rhai";
const NOTICE: &str = "distro/builder/os-recipes/sudo-rs/THIRD-PARTY-LICENSES.txt";
/// The sudoers file of the person's AI mark, which the package-effects step
/// installs and the agent-mark scenario uses.
const AGENT_MARK: &str = "distro/builder/os-recipes/sudo-rs/agent-mark.sudoers";
/// The upstream repository; the source offer names its commit.
pub(crate) const GIT: &str = "https://github.com/trifectatechfoundation/sudo-rs";
pub(crate) const LICENCE: &str = "Apache-2.0 OR MIT";
/// The target upstream compiles the release for and the cargo features it gives
/// it (`util/build-release.sh`).
const TARGET: &str = "x86_64-unknown-linux-gnu";
const FEATURES: [&str; 2] = ["pam-login", "apparmor"];

/// Whether the variant's sudo is the release pinned here.
pub(crate) fn applies(variant: &Variant) -> bool {
    variant.contract.profile.packages == PackageBackend::Rpm
}

pub(crate) fn pinned(repo: &Path) -> Result<Release> {
    Release::read(repo, METADATA)
}

fn title(release: &Release) -> String {
    format!("sudo-rs {}", release.version)
}

/// The package-effects step's inputs `sudo` (the programs, their manual pages and
/// upstream's licences), `sudo_notice` and `sudo_agent_mark`; the last alone where the
/// variant's sudo is a package.
pub(crate) fn payload(repo: &Path, variant: &Variant, work: &Path) -> Result<Vec<(&'static str, PathBuf)>> {
    if !applies(variant) {
        return Ok(vec![("sudo_agent_mark", repo.join(AGENT_MARK))]);
    }
    let release = pinned(repo)?;
    let notice = repo.join(NOTICE);
    let text = fs::read_to_string(&notice).with_context(|| format!("reading {}", notice.display()))?;
    ensure!(
        text.lines().next().is_some_and(|line| line.ends_with(&format!(": {}", title(&release)))),
        "{NOTICE} is not the notice of {}; write it again: \
         cargo run -p distro-builder -- --repo-root . artifact sudo-rs-notice",
        title(&release)
    );
    let programs = Invocation::new(repo, "install", repo.join(RECIPE), work.join("sudo-rs"))
        .run()
        .context("downloading the sudo-rs release")?
        .directory("payload")?;
    Ok(vec![("sudo", programs), ("sudo_notice", notice), ("sudo_agent_mark", repo.join(AGENT_MARK))])
}

/// The fields the payload adds to the configured tree's key.
pub(crate) fn key_fields(repo: &Path, variant: &Variant) -> Result<Vec<(String, String)>> {
    if !applies(variant) {
        return Ok(vec![("sudo-agent-mark".into(), crate::prebuilt::file_digest(&repo.join(AGENT_MARK))?)]);
    }
    Ok(vec![
        ("sudo-recipe".into(), crate::compose::recipe_identity(repo, &repo.join(RECIPE))?),
        ("sudo-notice".into(), crate::prebuilt::file_digest(&repo.join(NOTICE))?),
        ("sudo-agent-mark".into(), crate::prebuilt::file_digest(&repo.join(AGENT_MARK))?),
    ])
}

/// Writes the notice of the pinned release again: the crates its programs link,
/// from the `Cargo.lock` of the tagged source, and the standard library of the
/// Rust it was compiled with. Needs the network, and that Rust's `rust-src`.
pub fn write_notice(repo: &Path) -> Result<PathBuf> {
    let release = pinned(repo)?;
    let temp = tempfile::tempdir().context("creating a folder for the sudo-rs source")?;
    let manifest = core_utilities::fetch_source(repo, GIT, &release, "sudo-rs", temp.path())?;
    let mut notice = Notice::new(title(&release));
    notice.note("sudo-rs' own licences (Apache-2.0 or MIT, and COPYRIGHT) are installed beside this file.");
    notice.add_linked(repo, &notices::workspace_metadata(&manifest, None, TARGET, &FEATURES)?, &["sudo-rs"])?;
    core_utilities::add_std(repo, &mut notice, &release.rust)?;
    let path = repo.join(NOTICE);
    fs::write(&path, notice.render()).with_context(|| format!("writing {}", path.display()))?;
    Ok(path)
}
