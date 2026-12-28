//! What the builder needs to know about each product besides the registry
//! (`distro_contract::ProductId`): one table, keyed by the product.

pub use distro_contract::ProductId;

/// How the builder lays out and assembles a product. Every product's rootfs
/// is the installable system of its flavour (`ProductId::flavour`), the
/// shared `system-<flavour>` part, and the product adds only its overlay, its
/// own `overlay-<product>` part (`crate::parts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProductBuild {
    /// The overlay directory beside the product's rootfs.
    pub overlay_dir: &'static str,
    /// The overlay sets up the live session (consoles, help, shutdown
    /// cleanup). A live product other than `release` also gets the test
    /// initramfs (serial test shell, sshd; `crate::release`).
    pub live_session: bool,
    /// The overlay also carries the install tools and the install screen,
    /// which runs on the variant's install consoles.
    pub install_screen: bool,
}

pub fn build(product: ProductId) -> ProductBuild {
    const LIVE: ProductBuild = ProductBuild {
        overlay_dir: "live-overlay",
        live_session: true,
        install_screen: false,
    };
    match product {
        ProductId::TestBaseRootfs => ProductBuild {
            live_session: false,
            ..LIVE
        },
        ProductId::TestLiveSsh => LIVE,
        ProductId::TestInstallBase => ProductBuild {
            install_screen: true,
            ..LIVE
        },
        // test-release is the release built from the same parts, with the
        // test initramfs.
        ProductId::Release | ProductId::TestRelease => ProductBuild {
            install_screen: true,
            ..LIVE
        },
        ProductId::TestInstalledBoot => ProductBuild {
            overlay_dir: "boot-overlay",
            live_session: false,
            install_screen: false,
        },
        // The container is the base system alone as an OCI image: no live
        // session, no install screen, no A/B, no recab. Its overlay stays
        // empty; the container filter packs the system tree directly.
        ProductId::Container => ProductBuild {
            overlay_dir: "container-overlay",
            live_session: false,
            install_screen: false,
        },
    }
}
