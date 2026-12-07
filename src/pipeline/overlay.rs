//! The live session a live product's overlay sets up, made by Recipe's
//! `os-recipes/live-overlay.rhai`, and the test tree a test medium's
//! initramfs adds to it (`os-recipes/test-hooks.rhai`). Nothing here or there
//! writes the rootfs.
use anyhow::{Context, Result};
use std::fs;
use std::path::{Path, PathBuf};

use distro_contract::profile::InitSystem;
use distro_contract::{ProductId, Variant};
use serde::Serialize;

use crate::guest::{self, Value};

/// The live session of a live product: the `config` input of
/// `os-recipes/live-overlay.rhai`, which reads these fields by name.
#[derive(Debug, Serialize)]
pub(crate) struct LiveSession {
    /// The `/etc/issue` banner is `<os_name> <label>`, with `hint` under it.
    os_name: String,
    label: &'static str,
    hint: &'static str,
    /// The line under `hint`: sshd is off, and how to start it.
    ssh_hint: String,
    init: InitSystem,
    /// The consoles that run the install screen, `launcher`; root logs in
    /// without asking on every other one.
    consoles: Vec<String>,
    launcher: Option<String>,
    /// Where recinit's live init keeps the boot medium mounted.
    live_media_dir: &'static str,
    /// The overlay's payload role file (recinit's payload-role protocol).
    role_file: &'static str,
    role: &'static str,
}

impl LiveSession {
    /// `product`'s session, from the variant's live and install-screen config.
    pub(crate) fn new(variant: &Variant, product: ProductId) -> Self {
        let contract = &variant.contract;
        let build = crate::product::build(product);
        let install_screen = build.install_screen;
        Self {
            os_name: contract.identity.os_name.clone(),
            label: product.title(),
            hint: crate::install_ux::LIVE_LOGIN_HINT,
            ssh_hint: crate::install_ux::live_ssh_hint(contract.profile.init),
            init: contract.profile.init,
            consoles: if install_screen {
                crate::install_ux::consoles()
            } else {
                Vec::new()
            },
            launcher: install_screen.then(|| format!("/{}", crate::install_ux::LAUNCHER)),
            live_media_dir: recinit::live::LIVE_MEDIA_DIR,
            role_file: recinit::live::PAYLOAD_ROLE_FILE,
            role: recinit::live::ROLE_OVERLAY,
        }
    }
}

/// Writes `session`'s overlay into `overlay` (an empty directory beside
/// `rootfs`, the system it goes on).
pub(crate) fn create_live_overlay(
    variant: &Variant,
    session: &LiveSession,
    rootfs: &Path,
    overlay: &Path,
) -> Result<()> {
    let repo = &variant.repo_root;
    let parent = overlay.parent().unwrap_or(overlay);
    let inputs = tempfile::tempdir_in(parent)
        .with_context(|| format!("creating the live overlay's inputs under {}", parent.display()))?;
    let write = |name: &str, text: String| -> Result<PathBuf> {
        let path = inputs.path().join(name);
        fs::write(&path, text).with_context(|| format!("writing {}", path.display()))?;
        Ok(path)
    };
    let config = write("config", serde_json::to_string(session)?)?;
    let values = [
        ("OS_NAME", Value::Text(&session.os_name)),
        ("LIVE_MEDIA_DIR", Value::Word(session.live_media_dir)),
        ("SSH_HINT", Value::Text(&session.ssh_hint)),
        ("INSTALL_SCREEN", Value::Word(crate::install_ux::LAUNCHER)),
    ];
    let mut invocation = crate::recipe::Invocation::new(
        repo,
        "install",
        repo.join("distro/builder/os-recipes/live-overlay.rhai"),
        crate::recipe::recipe_work_dir(repo, &variant.id)?.join("live-overlay"),
    )
    .input("config", &config)
    .input("shadow", &rootfs.join("etc/shadow"));
    for (input, file) in [
        ("shell_ux", &guest::LIVE_SHELL),
        ("live_help", &guest::LIVE_HELP),
        ("shutdown_cleanup", &guest::LIVE_SHUTDOWN_CLEANUP),
    ] {
        let path = write(input, guest::render(file, &values)?)?;
        invocation = invocation.input(input, &path);
    }
    let result = invocation.run().context("preparing the live overlay with Recipe")?;
    levitate_recipe::target::merge_tree(&result.directory("overlay")?, overlay)
}

/// The test tree: the `config` input of `os-recipes/test-hooks.rhai`.
#[derive(Debug, Serialize)]
struct TestHooks {
    init: InitSystem,
    services: &'static [&'static str],
}

/// Writes `variant`'s test tree into `tree` (an empty directory): the
/// serial test profile and the enable links of `release_media::TEST_SERVICES`. A test
/// initramfs carries it (`recinit::TinyConfig::test_hooks`); release media
/// never do.
///
/// It also carries the test medium's own `/etc/issue` and `live-help`: the
/// overlay's (`overlay`, the live overlay tree it goes on) with the "SSH is
/// off" line replaced by [`crate::install_ux::TEST_SSH_LINE`].
pub(crate) fn create_test_hooks(variant: &Variant, overlay: &Path, tree: &Path) -> Result<()> {
    let repo = &variant.repo_root;
    let parent = tree.parent().unwrap_or(tree);
    let inputs = tempfile::tempdir_in(parent)
        .with_context(|| format!("creating the test tree's inputs under {}", parent.display()))?;
    let write = |name: &str, text: String| -> Result<PathBuf> {
        let path = inputs.path().join(name);
        fs::write(&path, text).with_context(|| format!("writing {}", path.display()))?;
        Ok(path)
    };
    let config = write(
        "config",
        serde_json::to_string(&TestHooks {
            init: variant.contract.profile.init,
            services: crate::release_media::TEST_SERVICES,
        })?,
    )?;
    // The serial test protocol's guest profile; recqemu owns the protocol.
    let serial_profile = write("serial_profile", recqemu::serial::protocol::guest_profile())?;
    let result = crate::recipe::Invocation::new(
        repo,
        "install",
        repo.join("distro/builder/os-recipes/test-hooks.rhai"),
        crate::recipe::recipe_work_dir(repo, &variant.id)?.join("test-hooks"),
    )
    .input("config", &config)
    .input("serial_profile", &serial_profile)
    .run()
    .context("preparing the test tree with Recipe")?;
    levitate_recipe::target::merge_tree(&result.directory("hooks")?, tree)?;

    let hint = crate::install_ux::live_ssh_hint(variant.contract.profile.init);
    for (file, mode) in [(ISSUE_FILE, 0o644), (LIVE_HELP_FILE, 0o755)] {
        let source = overlay.join(file);
        let text = fs::read_to_string(&source)
            .with_context(|| format!("reading the live overlay's {}", source.display()))?;
        anyhow::ensure!(
            text.contains(&hint),
            "the live overlay's {} has no SSH line ('{hint}') for the test medium to replace",
            source.display()
        );
        let target = tree.join(file);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
        }
        fs::write(&target, text.replace(&hint, crate::install_ux::TEST_SSH_LINE))
            .with_context(|| format!("writing {}", target.display()))?;
        fs::set_permissions(&target, <fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(mode))
            .with_context(|| format!("setting the mode of {}", target.display()))?;
    }
    Ok(())
}

/// The live overlay's issue text and quick help (`os-recipes/live-overlay.rhai`).
const ISSUE_FILE: &str = "etc/issue";
const LIVE_HELP_FILE: &str = "usr/local/bin/live-help";
