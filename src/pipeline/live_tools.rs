//! The workspace tools the products carry, built by
//! Recipe (static musl; only the TUI binary follows the libc), each at `usr/bin/<binary>`
//! (recagent's programs that no person runs at `usr/libexec/recagent/`).
use anyhow::{Context, Result};
use distro_contract::profile::InitSystem;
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
    /// Carried only by OpenRC systems (AcornOS).
    pub(crate) openrc_only: bool,
}

impl LiveTool {
    /// Whether the variant's system carries the tool.
    pub(crate) fn carried_by(&self, variant: &Variant) -> bool {
        !self.openrc_only || variant.contract.profile.init == InitSystem::Openrc
    }
}

const fn tool(package: &'static str, binary: Option<&'static str>, layer: ToolLayer) -> LiveTool {
    LiveTool {
        package,
        binary,
        layer,
        openrc_only: false,
    }
}

/// The install tools and the install screen's split pane, on the live medium
/// only. The others are the system's own programs, in every system's base and
/// each a package (`crate::own_programs`), so every release replaces them and
/// an update can bring one by itself: recab, recboot, recguest, recipe,
/// recupdate, recmcp (built with its `system` feature) and recagent; AcornOCI keeps
/// recipe and recagent, and
/// has a build of recmcp without that feature. recab is in the
/// base of both install modes; only an A/B install's boot step (`recsetup
/// --boot ab`) writes and enables its `recab-started` service, and on a mutable
/// system every A/B command refuses. recinit-boot is built with recboot and
/// belongs to the base itself.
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
    tool("recagent", None, ToolLayer::Rootfs),
    tool("recagent", Some("recagent-check"), ToolLayer::Rootfs),
    tool("recagent", Some("recagent-launcher"), ToolLayer::Rootfs),
    tool("recagent", Some("recagent-start"), ToolLayer::Rootfs),
    tool("install-split-pane", Some("install-split"), ToolLayer::Overlay),
];

/// Builds the live medium's tools into `overlay`.
pub(crate) fn add_tools(variant: &Variant, overlay: &Path) -> Result<()> {
    let distro_id = &variant.id;
    for tool in LIVE_TOOLS.iter().filter(|tool| tool.layer == ToolLayer::Overlay && tool.carried_by(variant)) {
        let tree = crate::recipe::tools::build_system_tool_tree(variant, tool.package, tool.binary)
            .with_context(|| format!("preparing {} for {distro_id}", tool.package))?;
        levitate_recipe::target::merge_tree(&tree, overlay)?;
    }
    Ok(())
}
