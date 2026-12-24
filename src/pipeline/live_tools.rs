//! The workspace tools the products carry, built by
//! Recipe (static musl; only the TUI binary follows the libc), each at `usr/bin/<binary>`
//! (recagent's programs that no person runs at `usr/libexec/recagent/`).
use anyhow::{Context, Result};
use distro_contract::profile::{InitSystem, PrivilegeTool};
use distro_contract::Variant;
use std::path::Path;

/// Where a live tool goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToolLayer {
    /// The overlay of a product with the install screen: on its live medium
    /// only, never on a system it installs.
    Overlay,
    /// The system rootfs (test-base-rootfs): on every product and every system
    /// an ISO installs.
    Rootfs,
}

/// A binary of a workspace package (the package's own binary when `binary`
/// is `None`).
#[derive(Debug, Clone, Copy)]
pub(crate) struct LiveTool {
    pub(crate) package: &'static str,
    pub(crate) binary: Option<&'static str>,
    pub(crate) layer: ToolLayer,
    /// Carried only by the systems with sudo and systemd.
    pub(crate) sudo_and_systemd: bool,
    /// Carried only by OpenRC systems (AcornOS).
    pub(crate) openrc_only: bool,
}

impl LiveTool {
    /// Whether the variant's system carries the tool.
    pub(crate) fn carried_by(&self, variant: &Variant) -> bool {
        let profile = &variant.contract.profile;
        if self.openrc_only && profile.init != InitSystem::Openrc {
            return false;
        }
        !self.sudo_and_systemd
            || (profile.privilege == PrivilegeTool::Sudo && profile.init == InitSystem::Systemd)
    }
}

const fn tool(package: &'static str, binary: Option<&'static str>, layer: ToolLayer) -> LiveTool {
    LiveTool {
        package,
        binary,
        layer,
        sudo_and_systemd: false,
        openrc_only: false,
    }
}

/// The install tools, on the live medium only. Then recab, recipe (the
/// package manager of every system), recguest and recupdate (the release
/// checker, with its daily notice, its after-update check and the release
/// public keys) in the rootfs, so every system's base carries them and every
/// update replaces them. recmcp comes in that same rootfs layer for every
/// system, built with its `system` feature and the system files its init uses;
/// AcornOCI filters the base's recmcp out and installs its own container-only
/// build. recab is in the base of both install modes; only an
/// A/B install's boot step (`recsetup --boot ab`) writes and enables its
/// `recab-started` service, and on a mutable system every A/B command
/// refuses. recboot (the loader on the ESP, its fallback copy and the
/// firmware boot entry) is in the base of both install modes too, with its
/// `recboot-refresh` service enabled. recagent (the command that starts a
/// person's AI, its launcher with that socket and the stop switch's enabled, the
/// notice at login, and the check sudo's PAM stack asks, `os-recipes/sudo.rhai`) is in the base of the systems with sudo
/// and systemd. Last, the install screen's split pane.
pub(crate) const LIVE_TOOLS: &[LiveTool] = &[
    tool("recpart", None, ToolLayer::Overlay),
    tool("recstrap", None, ToolLayer::Overlay),
    tool("recstrap", Some("recfstab"), ToolLayer::Overlay),
    tool("recstrap", Some("recchroot"), ToolLayer::Overlay),
    tool("recstrap", Some("recsetup"), ToolLayer::Overlay),
    tool("recab", None, ToolLayer::Rootfs),
    tool("recboot", None, ToolLayer::Rootfs),
    tool("recboot", Some("recinit-boot"), ToolLayer::Rootfs),
    LiveTool { openrc_only: true, ..tool("recboot", Some("rec-power"), ToolLayer::Rootfs) },
    tool("recguest", None, ToolLayer::Rootfs),
    tool("levitate-recipe", None, ToolLayer::Rootfs),
    tool("recupdate", None, ToolLayer::Rootfs),
    tool("recmcp", None, ToolLayer::Rootfs),
    LiveTool { sudo_and_systemd: true, ..tool("recagent", None, ToolLayer::Rootfs) },
    LiveTool { sudo_and_systemd: true, ..tool("recagent", Some("recagent-check"), ToolLayer::Rootfs) },
    LiveTool { sudo_and_systemd: true, ..tool("recagent", Some("recagent-launcher"), ToolLayer::Rootfs) },
    LiveTool { sudo_and_systemd: true, ..tool("recagent", Some("recagent-start"), ToolLayer::Rootfs) },
    tool("install-split-pane", Some("install-split"), ToolLayer::Overlay),
];

/// Builds the tools of `layer` into `root`, the layer's tree: test-base-rootfs
/// takes the rootfs tools, test-install-base' overlay the others.
pub(crate) fn add_tools(variant: &Variant, root: &Path, layer: ToolLayer) -> Result<()> {
    let distro_id = &variant.id;
    for tool in LIVE_TOOLS.iter().filter(|tool| tool.layer == layer && tool.carried_by(variant)) {
        let tree = crate::recipe::tools::build_system_tool_tree(variant, tool.package, tool.binary)
            .with_context(|| format!("preparing {} for {distro_id}", tool.package))?;
        levitate_recipe::target::merge_tree(&tree, root)?;
    }
    Ok(())
}
