//! The workspace tools the products carry, built by
//! Recipe (static musl; only the TUI binary follows the libc), each at `usr/bin/<binary>`.
use anyhow::{Context, Result};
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
}

const fn tool(package: &'static str, binary: Option<&'static str>, layer: ToolLayer) -> LiveTool {
    LiveTool {
        package,
        binary,
        layer,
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
/// `recboot-refresh` service enabled. Last, the install screen's split pane.
pub(crate) const LIVE_TOOLS: &[LiveTool] = &[
    tool("recpart", None, ToolLayer::Overlay),
    tool("recstrap", None, ToolLayer::Overlay),
    tool("recstrap", Some("recfstab"), ToolLayer::Overlay),
    tool("recstrap", Some("recchroot"), ToolLayer::Overlay),
    tool("recstrap", Some("recsetup"), ToolLayer::Overlay),
    tool("recab", None, ToolLayer::Rootfs),
    tool("recboot", None, ToolLayer::Rootfs),
    tool("recguest", None, ToolLayer::Rootfs),
    tool("levitate-recipe", None, ToolLayer::Rootfs),
    tool("recupdate", None, ToolLayer::Rootfs),
    tool("recmcp", None, ToolLayer::Rootfs),
    tool("install-split-pane", Some("install-split"), ToolLayer::Overlay),
];

/// Builds the tools of `layer` into `root`, the layer's tree: test-base-rootfs
/// takes the rootfs tools, test-install-base' overlay the others.
pub(crate) fn add_tools(variant: &Variant, root: &Path, layer: ToolLayer) -> Result<()> {
    let distro_id = &variant.id;
    for tool in LIVE_TOOLS.iter().filter(|tool| tool.layer == layer) {
        let tree = crate::recipe::tools::build_system_tool_tree(variant, tool.package, tool.binary)
            .with_context(|| format!("preparing {} for {distro_id}", tool.package))?;
        levitate_recipe::target::merge_tree(&tree, root)?;
    }
    Ok(())
}
