//! distro-builder's commands: one typed list, its one argument grammar, and the
//! arguments for each. The binary parses its arguments with [`parse`]; xtask builds
//! a [`Command`] and runs the binary with [`Command::to_args`], so both sides use
//! the same type.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use distro_contract::profile::Flavour;
use distro_contract::ProductId;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Build `product`'s release ISO for `distro` from its system and overlay
    /// parts, building or reusing each (`parts`); no other product is built.
    /// `exact`: Recipe and the part keys name the exact Recipe and Ginux bytes,
    /// so nothing built by other tool binaries is reused
    /// (`recipe::exact_identity`).
    ReleaseBuild {
        product: ProductId,
        distro: String,
        exact: bool,
        /// Compile our own tools and the TUI binary instead of reusing or
        /// downloading prebuilts (`prebuilt`); exact builds do so anyway.
        no_prebuilt: bool,
        /// The `release` product only: build from a tree with uncommitted
        /// changes; its manifest records `"dirty": true`.
        allow_dirty: bool,
        /// The `release` product only: write the ISO even though it carries
        /// test hooks (`release_media`), with a warning.
        allow_test_hooks: bool,
        /// The `release` product only: build with a kernel whose configuration
        /// lacks options of the variant's kconfig, with a warning
        /// (`kernel::check_release_kconfig`).
        allow_kconfig_drift: bool,
        /// Skip collecting the release's sources into the source store
        /// (`source_mirror`); its `sources.json` says so, and such an image
        /// cannot be published.
        no_sources: bool,
    },
    /// Print what collecting `distro`'s sources would fetch and what the store
    /// already holds, with the mirror URL each would get (`source_mirror`).
    SourcesPlan { distro: String },
    /// Collect `distro`'s sources into the store and write its `sources.json`
    /// (what a build does before its system part).
    SourcesCollect { distro: String },
    /// Collect the sources an older release's six-column `list` (its
    /// `SOURCES.txt`) names, with Recipe's runtime images listed from its
    /// `base` part (`base.tar.zst`), and write `sources.json` and
    /// `SOURCES-MIRROR.txt` to `output`, planned into `bucket-<os>-<serial>`.
    /// `tree` is a checkout of that release's commit with its submodules: its
    /// variant and runtime-image pins are read from there.
    SourcesBackfill {
        distro: String,
        serial: u64,
        list: PathBuf,
        base: PathBuf,
        tree: PathBuf,
        output: PathBuf,
    },
    /// Print the key of a prebuilt (`prebuilt::Key`): `family` is `tools`, `blood`,
    /// `tui`, `desktop-apps`, `display-server`, `login-screen`, `recsecret` or `core-utilities`,
    /// `name` a tool package, a Blood port, a TUI binary (`install-tui`) or, for the
    /// others, the distro; a TUI's libc comes from `distro`.
    PrebuiltKey {
        family: String,
        name: String,
        distro: Option<String>,
    },
    /// Upload the local cache entry of a prebuilt's current key to the prebuilt
    /// repository's release with `gh` (never replacing an asset that differs).
    PrebuiltPublish {
        family: String,
        name: String,
        distro: Option<String>,
    },
    /// Compress the Recipe runtime images the installed Recipe ships (the compiler image and
    /// the minimal image) and upload each to the prebuilt repository's release
    /// `recipe-runtime-<digest16>` with `gh`.
    PrebuiltPublishRuntime,
    /// Compile a prebuilt (no download, no ISO) into the local cache and print its key and
    /// cache directory: what CI publishes. Needs root, like every compile.
    PrebuiltBuild {
        family: String,
        name: String,
        distro: Option<String>,
    },
    /// Take a tool package the way an image build does and print its key, its cache
    /// directory and one line saying where it came from: the local cache, a download of
    /// `tools-<key16>` or `blood-<key16>`, or a compile (`PrebuiltBuild` always compiles). Like every
    /// Recipe invocation it runs where Build does.
    PrebuiltGet {
        family: String,
        name: String,
        distro: Option<String>,
    },
    /// Build the initramfs busybox-static from `tree` in `work`, through Recipe in
    /// Ginux (needs root, like every build), and copy the binary to `output`.
    BusyboxBuild {
        tree: PathBuf,
        work: PathBuf,
        output: PathBuf,
        cache: Option<PathBuf>,
        log: Option<PathBuf>,
    },
    /// Print every prebuilt part the builder knows, one `<family> <name> [--distro <id>]`
    /// per line.
    PrebuiltList,
    /// Prepare `product`'s rootfs source and overlay for `distro` in `output`:
    /// copies of its parts' trees.
    ProductPrepare {
        product: ProductId,
        distro: String,
        output: PathBuf,
    },
    /// Write both EROFS images of a prepared product.
    ProductErofs {
        prepared: PathBuf,
    },
    /// Pack a prepared `container` product's filtered tree as an OCI image
    /// layout tar (no ISO, no EROFS).
    ContainerPack {
        prepared: PathBuf,
    },
    /// Write a tool package's offline source tree to `output`.
    PrepareToolSource {
        package: String,
        output: PathBuf,
    },
    /// Write the third-party notice of the pinned uutils coreutils release again.
    UutilsNotice,
    /// Write the third-party notice of the pinned sudo-rs release again.
    SudoRsNotice,
    /// Run `distro`'s rootfs-source acquisition of `flavour`'s lock: the base
    /// lock, or the desktop lock (what the group recipes pin beyond the base,
    /// which fills the release medium's package cache); `refresh` acquires
    /// again.
    PreseedRootfsSource {
        distro: String,
        flavour: Flavour,
        refresh: bool,
    },
}

/// A usage error: the message to show above [`usage`]. The binary exits 2.
#[derive(Debug)]
pub struct Usage(pub String);

/// The grammar, for `--help` and usage errors.
pub fn usage() -> String {
    format!(
        "Usage: distro-builder --repo-root <dir> <command>\n\n\
         Commands:\n  \
         release build <product> <distro> [--exact] [--no-prebuilt] [--allow-dirty] [--allow-test-hooks] [--allow-kconfig-drift] [--no-sources]  build a release ISO from its cached parts ({releases}); --exact: reuse only what byte-identical Recipe and Ginux built, and use no prebuilt; --no-prebuilt: compile our tools and the TUI binary instead of reusing or downloading them; --allow-dirty: build the release product from a tree with uncommitted changes (its manifest records \"dirty\": true); --allow-test-hooks: write the release ISO even though it carries test hooks, with a warning; --allow-kconfig-drift: build the release product with a kernel built without options of the kconfig, with a warning; --no-sources: skip collecting the sources (sources.json says skipped; such an image cannot be published)\n  \
         sources plan <distro>                              print which sources the store holds and which a collection would fetch, with their mirror URLs\n  \
         sources collect <distro>                           collect a distro's sources into .artifacts/store and write .artifacts/sources/<distro>/sources.json\n  \
         sources backfill <distro> --serial <n> --list <SOURCES.txt> --base <base.tar.zst> --tree <checkout> --output <dir>  collect the sources an older release's six-column SOURCES.txt names (and its runtime images' from its base part), reading its variant and runtime pins from <checkout>, a checkout of that release's commit with its submodules; write sources.json and SOURCES-MIRROR.txt to <dir>\n  \
         product prepare <product> <distro> <dir>           prepare a product's rootfs and overlay ({products})\n  \
         busybox build <tree> <work> <output> [--cache <dir>] [--log <file>]  build busybox-static through Recipe in Ginux (needs root) and copy the binary to <output>\n  \
         transform build product-erofs <prepared_dir>       write a prepared product's EROFS images\n  \
         container pack <prepared_dir>                      pack a prepared container product's tree as an OCI layout tar\n  \
         artifact prepare-tool-source <package> <dir>       write a tool's offline source tree\n  \
         artifact uutils-notice                             write the third-party notice of the pinned uutils coreutils release again (needs the network and the rust-src of the Rust it names and of the compiler image's)\n  \
         artifact sudo-rs-notice                            write the third-party notice of the pinned sudo-rs release again (needs the network and the rust-src of the Rust it names)\n  \
         artifact preseed-rootfs-source <distro> [--desktop] [--refresh]  acquire a distro's base (or desktop) lock\n  \
         prebuilt key <tools|blood|tui|desktop-apps|display-server|login-screen|recsecret|core-utilities> <name> [--distro <id>]    print the key of a prebuilt (a tool package; an unpromoted Blood port; install-tui, which needs --distro; or desktop-apps/display-server/login-screen/core-utilities <distro>)\n  \
         prebuilt list                                      print every prebuilt part (<family> <name> [--distro <id>]), one per line\n  \
         prebuilt build <tools|blood|tui|desktop-apps|display-server|login-screen|recsecret|core-utilities> <name> [--distro <id>]  compile that part into the local cache (no download, no ISO; needs root) and print its key and cache directory\n  \
         prebuilt get <tools|blood> <name>                  take a tool package like an image build does (local cache, else download of tools-<key16> or blood-<key16>, else compile) and print its key, cache directory and where it came from\n  \
         prebuilt publish <tools|blood|tui|desktop-apps|display-server|login-screen|recsecret|core-utilities> <name> [--distro <id>]  upload the local cache entry of that key to the prebuilt repository's release with gh\n  \
         prebuilt publish-runtime                           compress the Recipe runtime images (compiler and minimal) and upload each to its release recipe-runtime-<digest16> with gh",
        releases = ProductId::list(ProductId::iso_products()),
        products = ProductId::list(ProductId::ALL),
    )
}

impl Command {
    /// The binary's arguments for this command on the checkout at `repo_root`.
    pub fn to_args(&self, repo_root: &Path) -> Vec<OsString> {
        let mut args: Vec<OsString> = vec!["--repo-root".into(), repo_root.into()];
        let mut push = |words: &[&dyn AsRef<std::ffi::OsStr>]| {
            args.extend(words.iter().map(|word| word.as_ref().to_os_string()));
        };
        match self {
            Self::ReleaseBuild {
                product,
                distro,
                exact,
                no_prebuilt,
                allow_dirty,
                allow_test_hooks,
                allow_kconfig_drift,
                no_sources,
            } => {
                push(&[&"release", &"build", &product.name(), distro]);
                if *exact {
                    push(&[&"--exact"]);
                }
                if *no_prebuilt {
                    push(&[&"--no-prebuilt"]);
                }
                if *allow_dirty {
                    push(&[&"--allow-dirty"]);
                }
                if *allow_test_hooks {
                    push(&[&crate::release_media::ALLOW_FLAG]);
                }
                if *allow_kconfig_drift {
                    push(&[&crate::kernel::ALLOW_KCONFIG_DRIFT_FLAG]);
                }
                if *no_sources {
                    push(&[&"--no-sources"]);
                }
            }
            Self::SourcesPlan { distro } => push(&[&"sources", &"plan", distro]),
            Self::SourcesCollect { distro } => push(&[&"sources", &"collect", distro]),
            Self::SourcesBackfill {
                distro,
                serial,
                list,
                base,
                tree,
                output,
            } => push(&[
                &"sources",
                &"backfill",
                distro,
                &"--serial",
                &serial.to_string(),
                &"--list",
                list,
                &"--base",
                base,
                &"--tree",
                tree,
                &"--output",
                output,
            ]),
            Self::PrebuiltList => push(&[&"prebuilt", &"list"]),
            Self::PrebuiltPublishRuntime => push(&[&"prebuilt", &"publish-runtime"]),
            Self::PrebuiltKey {
                family,
                name,
                distro,
            }
            | Self::PrebuiltBuild {
                family,
                name,
                distro,
            }
            | Self::PrebuiltGet {
                family,
                name,
                distro,
            }
            | Self::PrebuiltPublish {
                family,
                name,
                distro,
            } => {
                let verb = match self {
                    Self::PrebuiltKey { .. } => "key",
                    Self::PrebuiltBuild { .. } => "build",
                    Self::PrebuiltGet { .. } => "get",
                    _ => "publish",
                };
                push(&[&"prebuilt", &verb, family, name]);
                if let Some(distro) = distro {
                    push(&[&"--distro", distro]);
                }
            }
            Self::BusyboxBuild {
                tree,
                work,
                output,
                cache,
                log,
            } => {
                push(&[&"busybox", &"build", tree, work, output]);
                if let Some(cache) = cache {
                    push(&[&"--cache", cache]);
                }
                if let Some(log) = log {
                    push(&[&"--log", log]);
                }
            }
            Self::ProductPrepare {
                product,
                distro,
                output,
            } => push(&[&"product", &"prepare", &product.name(), distro, output]),
            Self::ProductErofs { prepared } => {
                push(&[&"transform", &"build", &"product-erofs", prepared])
            }
            Self::ContainerPack { prepared } => {
                push(&[&"container", &"pack", prepared])
            }
            Self::PrepareToolSource { package, output } => {
                push(&[&"artifact", &"prepare-tool-source", package, output])
            }
            Self::UutilsNotice => push(&[&"artifact", &"uutils-notice"]),
            Self::SudoRsNotice => push(&[&"artifact", &"sudo-rs-notice"]),
            Self::PreseedRootfsSource {
                distro,
                flavour,
                refresh,
            } => {
                push(&[&"artifact", &"preseed-rootfs-source", distro]);
                if *flavour == Flavour::Desktop {
                    push(&[&"--desktop"]);
                }
                if *refresh {
                    push(&[&"--refresh"]);
                }
            }
        }
        args
    }
}

/// The repo root and command from the binary's arguments (without `argv[0]`).
pub fn parse(args: &[String]) -> Result<(PathBuf, Command), Usage> {
    let usage = |message: String| Err(Usage(message));
    let [flag, root, rest @ ..] = args else {
        return usage("the first argument must be --repo-root <dir>".into());
    };
    if flag != "--repo-root" {
        return usage(format!("expected --repo-root <dir>, got '{flag}'"));
    }
    let repo = PathBuf::from(root);
    if !repo.join("distro/variants").is_dir() {
        return usage(format!(
            "'{root}' is not a LevitateOS checkout (it has no distro/variants)"
        ));
    }
    let distro = |name: &str| {
        let known = distro_contract::distro_ids(&repo);
        if known.iter().any(|id| id == name) {
            Ok(name.to_string())
        } else {
            Err(Usage(format!(
                "unsupported distro '{name}'; expected one of: {}",
                known.join(", ")
            )))
        }
    };
    let product = |name: &str| {
        ProductId::from_name(name).ok_or_else(|| {
            Usage(format!(
                "unsupported product '{name}'; expected one of: {}",
                ProductId::list(ProductId::ALL)
            ))
        })
    };
    let words: Vec<&str> = rest.iter().map(String::as_str).collect();
    let command = match words.as_slice() {
        ["release", "build", name, id, flags @ ..]
            if flags.iter().all(|flag| {
                ["--exact", "--no-prebuilt", "--allow-dirty", "--no-sources", crate::release_media::ALLOW_FLAG, crate::kernel::ALLOW_KCONFIG_DRIFT_FLAG].contains(flag)
            }) =>
        {
            let product = product(name)?;
            if !product.is_iso() && product != ProductId::Container {
                return usage(format!(
                    "'{product}' is prepared, not built into a release ISO; release products: {} (container: acorn only)",
                    ProductId::list(ProductId::iso_products())
                ));
            }
            Command::ReleaseBuild {
                product,
                distro: distro(id)?,
                exact: flags.contains(&"--exact"),
                no_prebuilt: flags.contains(&"--no-prebuilt"),
                allow_dirty: flags.contains(&"--allow-dirty"),
                allow_test_hooks: flags.contains(&crate::release_media::ALLOW_FLAG),
                allow_kconfig_drift: flags.contains(&crate::kernel::ALLOW_KCONFIG_DRIFT_FLAG),
                no_sources: flags.contains(&"--no-sources"),
            }
        }
        ["sources", "plan", id] => Command::SourcesPlan { distro: distro(id)? },
        ["sources", "collect", id] => Command::SourcesCollect { distro: distro(id)? },
        ["sources", "backfill", id, "--serial", serial, "--list", list, "--base", base, "--tree", tree, "--output", output] => {
            Command::SourcesBackfill {
                distro: distro(id)?,
                serial: serial
                    .parse()
                    .map_err(|_| Usage(format!("--serial takes a release serial number, not '{serial}'")))?,
                list: list.into(),
                base: base.into(),
                tree: tree.into(),
                output: output.into(),
            }
        }
        ["prebuilt", "list"] => Command::PrebuiltList,
        ["prebuilt", "publish-runtime"] => Command::PrebuiltPublishRuntime,
        ["prebuilt", verb @ ("key" | "build" | "get" | "publish"), family, name, flags @ ..] => {
            if crate::prebuilt::Family::parse(family).is_none() {
                return usage(format!(
                    "unsupported prebuilt family '{family}'; expected one of: {}",
                    crate::prebuilt::Family::NAMES
                ));
            }
            let selected = if crate::prebuilt::Family::parse(family).is_some_and(|f| f.per_distro()) {
                // The desktop apps' and the display server's name is the distro itself.
                distro(name)?;
                if !flags.is_empty() {
                    return usage(format!("prebuilt {family} takes the distro as its name and no flags"));
                }
                None
            } else {
                match flags {
                    [] => None,
                    ["--distro", id] => Some(distro(id)?),
                    _ => return usage("expected --distro <id>".into()),
                }
            };
            let (family, name) = (family.to_string(), name.to_string());
            match *verb {
                "key" => Command::PrebuiltKey { family, name, distro: selected },
                "build" => Command::PrebuiltBuild { family, name, distro: selected },
                "get" => Command::PrebuiltGet { family, name, distro: selected },
                _ => Command::PrebuiltPublish { family, name, distro: selected },
            }
        }
        ["busybox", "build", tree, work, output, flags @ ..] => {
            let mut cache = None;
            let mut log = None;
            let mut flags = flags.iter();
            while let Some(flag) = flags.next() {
                match *flag {
                    "--cache" => {
                        cache = Some(flags.next().ok_or_else(|| Usage("--cache takes a folder".into()))?.into());
                    }
                    "--log" => {
                        log = Some(flags.next().ok_or_else(|| Usage("--log takes a file".into()))?.into());
                    }
                    other => return usage(format!("unknown busybox build flag '{other}'")),
                }
            }
            Command::BusyboxBuild {
                tree: tree.into(),
                work: work.into(),
                output: output.into(),
                cache,
                log,
            }
        }
        ["product", "prepare", name, id, output] => Command::ProductPrepare {
            product: product(name)?,
            distro: distro(id)?,
            output: output.into(),
        },
        ["transform", "build", "product-erofs", prepared] => Command::ProductErofs {
            prepared: prepared.into(),
        },
        ["container", "pack", prepared] => Command::ContainerPack {
            prepared: prepared.into(),
        },
        ["artifact", "prepare-tool-source", package, output] => Command::PrepareToolSource {
            package: package.to_string(),
            output: output.into(),
        },
        ["artifact", "uutils-notice"] => Command::UutilsNotice,
        ["artifact", "sudo-rs-notice"] => Command::SudoRsNotice,
        ["artifact", "preseed-rootfs-source", id, flags @ ..]
            if flags
                .iter()
                .all(|flag| ["--desktop", "--refresh"].contains(flag)) =>
        {
            Command::PreseedRootfsSource {
                distro: distro(id)?,
                flavour: if flags.contains(&"--desktop") {
                    Flavour::Desktop
                } else {
                    Flavour::Base
                },
                refresh: flags.contains(&"--refresh"),
            }
        }
        _ => return usage(format!("unknown command '{}'", words.join(" "))),
    };
    Ok((repo, command))
}
