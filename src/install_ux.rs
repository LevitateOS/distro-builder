//! The live ISO's install screen, from login to the split pane.
//!
//! The screen is the same on every variant (`distro_contract::install_ux`): a
//! root shell and the docs side by side in the split pane, and the helper
//! install apps as commands typed in that shell. On each console it lists, getty
//! starts the launcher in place of login (the live overlay writes those getty
//! lines). The launcher runs the split pane with a root shell on the left and the
//! docs on the right, and becomes a root login shell when the screen ends. A serial console runs the screen only when
//! the boot-injection payload sets `SERIAL_KEY=1`; otherwise it gets the shell
//! straight away.
//!
//! Everything goes into the test-install-base overlay (the layer `pipeline/products.rs` adds
//! for a product with `install_screen`), never into the system rootfs below it, which
//! has no use for the install screen. Paths are relative to a layer's root.

use anyhow::{bail, Context, Result};
use distro_contract::install_ux::{APPS, BIN_DIR, CONSOLES, DOCS, DOCS_PAGE, DOCS_PANE, SHELL};
use distro_contract::{LookContract, Profile};
use std::path::Path;

use crate::artifact::filesystem::write_file;
use crate::tui_apps::{TuiApp, Workspace};

pub use distro_contract::install_ux::{
    LAUNCHER, PROBE_PREFIX, SERIAL_KEY, SMOKE_ENV, SMOKE_OK as SPLIT_SMOKE_OK, SPLIT,
};

/// The line under the live `/etc/issue` banner. Every live console logs root
/// in without a password (the install screen's too), so the hint says so;
/// the install tests treat it as the live serial console being ready.
pub const LIVE_LOGIN_HINT: &str = "root is logged in on every console (no password)";

/// The line under [`LIVE_LOGIN_HINT`] in `/etc/issue` and in `live-help`:
/// the live session runs no SSH server, and how to start one for an install
/// over the network. A root password does not work over SSH (OpenSSH's
/// default `PermitRootLogin prohibit-password`), so the way in is a key.
pub fn live_ssh_hint(init: distro_contract::profile::InitSystem) -> String {
    let start = match init {
        distro_contract::profile::InitSystem::Systemd => "systemctl start sshd",
        distro_contract::profile::InitSystem::Openrc => "rc-service sshd start",
    };
    format!(
        "SSH is off. To install over the network: put your public key in \
         /root/.ssh/authorized_keys, then run `{start}`."
    )
}

/// What a test medium's `/etc/issue` and `live-help` say in place of
/// [`live_ssh_hint`]: its test tree starts sshd and lets in the key from the
/// boot injection medium.
pub const TEST_SSH_LINE: &str =
    "Test medium: sshd runs and takes the key from the BOOT_INJECT boot injection medium.";

/// The screen's apps, resolved from the workspace.
pub struct Screen<'a> {
    pub docs: &'a TuiApp,
    /// The other apps, commands for the shell beside the docs.
    pub extra: Vec<&'a TuiApp>,
}

impl<'a> Screen<'a> {
    /// The screen's apps in `workspace`. Each must exist, the docs must take the
    /// distro's name by a declared flag and declare how a page is opened.
    pub fn resolve(workspace: &'a Workspace) -> Result<Self> {
        let screen = Self {
            docs: workspace.app(DOCS)?,
            extra: APPS.iter().map(|name| workspace.app(name)).collect::<Result<_>>()?,
        };
        if screen.docs.distro_args.os_name.is_none() {
            bail!(
                "the install screen tells {} the distro's name: its package.json must \
                 declare levitate.distroArgs.osName",
                screen.docs.name,
            );
        }
        screen.docs.page_arg()?;
        Ok(screen)
    }

    /// Every app the screen's TUI binary carries.
    pub fn apps(&self) -> Vec<&'a TuiApp> {
        [self.docs].into_iter().chain(self.extra.iter().copied()).collect()
    }

    /// The pane commands on `os_name`: a root login shell on the left, and the
    /// docs, at their page, on the right.
    pub fn panes(&self, os_name: &str) -> Result<[Vec<String>; 2]> {
        let mut docs = vec![format!("/{BIN_DIR}/{}", self.docs.name)];
        docs.extend(self.docs.distro_argv(os_name, SHELL));
        docs.extend([DOCS_PANE.to_string(), self.docs.page_arg()?.to_string(), DOCS_PAGE.to_string()]);
        Ok([vec![SHELL.to_string(), "-l".to_string()], docs])
    }
}

/// Fails, before anything is built, if the screen's apps don't resolve.
pub(crate) fn check(repo_root: &Path) -> Result<()> {
    Screen::resolve(&Workspace::load(repo_root)?).map(drop)
}

/// The consoles whose getty starts the launcher.
pub(crate) fn consoles() -> Vec<String> {
    CONSOLES.iter().map(|console| console.to_string()).collect()
}

/// The split pane's colours: `--look ROLE=#RRGGBB` for each role it draws with, from
/// the DARK palette always: the pane hosts terminal apps, which are dark on both distros
/// (the mode a variant starts in is for its desktop and website). Roles, not names: the key bar is
/// `surface` (as the apps' own key bars) with `text_muted` labels, keycaps `text` on `rule`, a pane's
/// notice `warn`, and a dimmed pane fades toward `surface`.
fn split_look_args(look: &LookContract) -> Vec<String> {
    let palette = &look.dark;
    [
        ("surface", &palette.surface),
        ("text", &palette.text),
        ("text_muted", &palette.text_muted),
        ("rule", &palette.rule),
        ("warn", &palette.warn),
    ]
    .into_iter()
    .flat_map(|(role, hex)| ["--look".to_string(), format!("{role}={hex}")])
    .collect()
}

/// Writes the install screen into `overlay`: the TUI apps and the launcher. The
/// split pane must already be there; `rootfs` is the root the overlay goes on.
pub(crate) fn write_payload(
    repo_root: &Path,
    rootfs: &Path,
    overlay: &Path,
    os_name: &str,
    profile: &Profile,
    look: &LookContract,
) -> Result<()> {
    if !overlay.join(SPLIT).is_file() {
        bail!(
            "the install screen needs /{SPLIT}: the builder's live tools \
             (pipeline/live_tools.rs) must carry install-split-pane's install-split"
        );
    }

    let workspace = Workspace::load(repo_root)?;
    let screen = Screen::resolve(&workspace)?;
    let apps = screen.apps();
    for app in &apps {
        for tool in &app.tools {
            let shipped = crate::pipeline::live_tools::LIVE_TOOLS
                .iter()
                .any(|live| live.binary.unwrap_or(live.package) == tool);
            if !shipped {
                bail!(
                    "the install screen's app '{}' runs {tool}, but the live tools don't ship \
                     a binary called that: add it to the builder's live tools \
                     (pipeline/live_tools.rs)",
                    app.name
                );
            }
        }
    }
    crate::tui_binary::install(
        repo_root,
        rootfs,
        overlay,
        crate::tui_binary::INSTALL_BINARY,
        profile.libc,
        &apps,
    )
        .context("building the install screen's TUI apps")?;

    let [shell, docs] = screen.panes(os_name)?;
    let look_args = split_look_args(look);
    let serial: Vec<String> = CONSOLES
        .iter()
        .filter(|console| console.starts_with("ttyS"))
        .map(|console| format!("/dev/{console}"))
        .collect();
    use crate::guest::Value::{Argv, Word};
    let split = format!("/{SPLIT}");
    let launcher = crate::guest::render(
        &crate::guest::INSTALL_UX,
        &[
            ("SHELL", Word(SHELL)),
            ("LEFT", Argv(&shell)),
            ("SPLIT", Word(&split)),
            ("LOOK", Argv(&look_args)),
            ("DOCS_ARGV", Argv(&docs)),
            ("SERIAL_CONSOLES", Argv(&serial)),
            ("SERIAL_KEY", Word(SERIAL_KEY)),
            ("BOOT_INJECTION_ENV", Word(recinit::live::BOOT_INJECTION_ENV)),
            ("PROBE", Word(PROBE_PREFIX)),
            ("SMOKE", Word(SMOKE_ENV)),
        ],
    )?;
    write_file(&overlay.join(LAUNCHER), launcher, 0o755)
}
