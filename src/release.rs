//! The combiner: a release product's ISO, written in its run directory from
//! its two parts (`crate::parts`): the system part (system tree,
//! rootfs image, installed initramfs, release set) and its overlay part. The
//! combiner links the parts' files into the run directory, builds the live
//! initramfs (small, never cached), verifies the release set and writes the
//! ISO with reciso. The live medium boots the target rootfs's own
//! systemd-boot. For the `release` product it then checks that the medium
//! carries no test hooks (`crate::release_media`) and writes the update
//! release next to the ISO (`crate::update_release::write`). The other live
//! products get a test initramfs (`recinit::TinyConfig::test_hooks`).

pub use crate::update_release::{begin as begin_release_source, select_allow_dirty};
use anyhow::{bail, ensure, Context, Result};
use distro_contract::{ProductId, Variant};
use distro_profile::InitSystem;
use std::fs;
use std::path::{Path, PathBuf};

use crate::kernel::{KERNEL_MODULES_DIR, KERNEL_RELEASE_PATH};
use crate::recipe::{recipe_work_dir, Invocation};

/// The most a release ISO may have: GitHub release assets stop at 2 GiB.
const MAX_ISO_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// What a live UKI boots into; each role is one UKI and one boot menu entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootRole {
    /// The default entry: the live system.
    Live,
    /// The live init's shell before the rootfs is mounted.
    Emergency,
    /// The live system with the kernel's debug output and the init system's:
    /// systemd's debug log, or OpenRC's verbose service messages.
    Debug,
}

impl BootRole {
    /// In boot menu order; the first is the default entry.
    pub const ALL: [BootRole; 3] = [Self::Live, Self::Emergency, Self::Debug];

    /// The role's word on the kernel command line.
    fn token(self) -> Option<&'static str> {
        match self {
            Self::Live => None,
            Self::Emergency => Some(recinit::live::CMDLINE_EMERGENCY),
            // The kernel's own parameter (debug console log level), which
            // systemd also reads (debug logging).
            Self::Debug => Some("debug"),
        }
    }

    fn menu_suffix(self) -> &'static str {
        match self {
            Self::Live => "",
            Self::Emergency => " (Emergency)",
            Self::Debug => " (Debug)",
        }
    }
}

/// Tokens on every boot of every variant: both consoles (the last named,
/// tty0, is `/dev/console`) and the audit trail from the first process with
/// room for its early records (auditd ships on both). No display mode: the
/// kernel uses each connector's preferred mode, and fbcon picks the 16x32
/// font on a large panel (`CONFIG_FONT_TER16x32`). A user who wants a fixed
/// mode adds `video=...` in the live boot menu's editor (the live menu
/// allows editing; the installed loader does not). A display that stays
/// black wants the safe-graphics entries: the live menu's companion entry,
/// and each installed root's own safe-graphics entry.
fn shared_tokens() -> [String; 4] {
    [
        format!("console={}", recinit::live::SERIAL_CONSOLE),
        "console=tty0".into(),
        "audit=1".into(),
        "audit_backlog_limit=8192".into(),
    ]
}

/// The quiet boot: only kernel errors on the console, and on systemd no
/// service status lines (OpenRC's service lines stay).
fn quiet_tokens(init: InitSystem) -> &'static [&'static str] {
    match init {
        InitSystem::Systemd => &[
            "loglevel=3",
            "systemd.show_status=0",
            "rd.systemd.show_status=0",
        ],
        InitSystem::Openrc => &["loglevel=3"],
    }
}

/// The kernel command line of a live boot in `role` (reciso puts the medium's
/// `root=LABEL=` before it): the shared tokens, the quiet ones (except for
/// the debug role), then the role's word. The debug role on OpenRC also sets
/// `EINFO_VERBOSE`, which the kernel hands to init as an environment variable
/// and OpenRC reads.
pub fn kernel_cmdline(init: InitSystem, role: BootRole) -> Vec<String> {
    let quiet: &[&str] = if role == BootRole::Debug {
        &[]
    } else {
        quiet_tokens(init)
    };
    shared_tokens()
        .into_iter()
        .chain(quiet.iter().map(|token| token.to_string()))
        .chain(role.token().map(str::to_string))
        .chain((role == BootRole::Debug && init == InitSystem::Openrc).then(|| "EINFO_VERBOSE=yes".to_string()))
        .collect()
}

/// Where the rootfs ships systemd-boot's x86-64 EFI binary (the rootfs
/// producers require it; recab installs it on the installed ESP).
const SYSTEMD_BOOT_EFI: &str = "usr/lib/systemd/boot/efi/systemd-bootx64.efi";

/// Where the rootfs ships systemd's x86-64 EFI stub, which the ISO's UKIs are
/// built on (systemd-boot-unsigned on LevitateOS, systemd-efistub on AcornOS),
/// so they do not depend on the build machine.
const UKI_STUB_EFI: &str = "usr/lib/systemd/boot/efi/linuxx64.efi.stub";

/// The test tree beside a test medium's ISO, which its initramfs carries.
const TEST_HOOKS_TREE: &str = "test-hooks";

/// The recipe that produces the release's busybox binary.
pub(crate) const BUSYBOX_RECIPE: &str = "distro/builder/os-recipes/busybox-static.rhai";

/// What [`assemble`] made: the ISO, and the directories of the parts it was
/// combined from (for `parts::prune` to keep).
pub struct Assembled {
    pub iso: PathBuf,
    pub parts: Vec<PathBuf>,
}

/// Builds `product`'s release ISO in `dir`, its release run's directory, with
/// the kernel in `kernel` (`runs::kernel_dir`).
/// Every step's error names the step and the product.
pub fn assemble(
    variant: &Variant,
    product: ProductId,
    dir: &Path,
    kernel: &Path,
) -> Result<Assembled> {
    if !product.is_iso() {
        bail!("{product} is prepared, not built into a release ISO");
    }
    let contract = &variant.contract;
    let identity = &contract.identity;
    let names = &contract.artifacts;
    let build = crate::product::build(product);
    let id = &variant.id;
    let seq = crate::timeline::Seq::new();
    let step = |what: &str| {
        crate::tprintln!("[release:{product}:{id}] {what}");
        seq.step(what);
        format!("{what} for the {product} release of {id}")
    };

    let what = step("reading the kernel");
    let release = kernel_release(kernel).context(what)?;
    if product == ProductId::Release {
        crate::kernel::check_release_kconfig(variant, kernel)?;
    }
    let modules = kernel.join(KERNEL_MODULES_DIR).join(&release);
    if !modules.is_dir() {
        bail!(
            "the {release} kernel has no modules at {}",
            modules.display()
        );
    }
    if build.install_screen {
        crate::install_ux::check(&variant.repo_root)
            .with_context(|| format!("resolving the install screen's apps for {id}"))?;
    }

    let what = step("collecting the sources");
    if product == ProductId::Release {
        crate::source_mirror::build_step(variant).context(what)?;
    }
    let what = step("ensuring the system part");
    let system = crate::parts::system(variant, kernel).context(what)?;
    let what = step("ensuring the overlay part");
    // test-release links the release's overlay part (`parts_product`).
    let overlay = crate::parts::overlay(variant, product, &system).context(what)?;
    ensure!(
        system.record.inputs.get("kernel-release") == Some(&release),
        "the {} part {} was built for another kernel than {release}",
        system.kind,
        system.short_key()
    );

    let what = step("linking the parts into the release directory");
    (|| -> Result<()> {
        system.link_outputs(dir)?;
        overlay.link_outputs(dir)?;
        system.link_tree(&dir.join(crate::pipeline::products::ROOTFS_SOURCE_DIR))?;
        overlay.link_tree(&dir.join(build.overlay_dir))?;
        crate::pipeline::products::write_manifest(variant, product, dir)?;
        Ok(())
    })()
    .context(what)?;
    let rootfs = system.tree();
    let overlay_image = dir.join(&names.overlay);
    ensure!(
        overlay_image.is_file(),
        "the {} part {} has no {}",
        overlay.kind,
        overlay.short_key(),
        names.overlay
    );

    let what = step("acquiring busybox");
    let busybox = busybox(variant).context(what)?;

    // A live product other than `release` is test media: its initramfs gets
    // the test tree (serial test profile, sshd enabled) and the boot
    // injection reader. `release` and products without a live session get
    // the release /init.
    let test_hooks = if build.live_session && product != ProductId::Release {
        let what = step("writing the test tree");
        let tree = dir.join(TEST_HOOKS_TREE);
        (|| -> Result<()> {
            if fs::symlink_metadata(&tree).is_ok() {
                fs::remove_dir_all(&tree)?;
            }
            fs::create_dir_all(&tree)?;
            crate::pipeline::overlay::create_test_hooks(
                variant,
                &dir.join(build.overlay_dir),
                &tree,
            )
        })()
        .context(what)?;
        Some(tree)
    } else {
        None
    };

    let what = step("building the live initramfs");
    let initramfs_live = dir.join(&names.initramfs_live);
    // The system part carries the early-microcode archive beside its tree
    // (the published tree no longer holds the blobs); variants without one
    // build an image without microcode, as before.
    let microcode_path = dir.join(crate::microcode::OUTPUT);
    let microcode = if microcode_path.is_file() {
        Some(
            std::fs::read(&microcode_path)
                .with_context(|| format!("reading {}", microcode_path.display()))?,
        )
    } else {
        None
    };
    recinit::build_tiny_initramfs(
        &recinit::TinyConfig {
            modules_dir: modules.clone(),
            busybox_path: busybox.clone(),
            output: initramfs_live.clone(),
            iso_label: identity.iso_label.clone(),
            boot_banner: format!(
                "{} {} initramfs starting...",
                identity.os_name,
                product.title()
            ),
            test_hooks,
            microcode,
        },
        false,
    )
    .context(what)?;
    if microcode_path.is_file() {
        let what = step("checking the early CPU microcode");
        crate::microcode::require_built(&initramfs_live).context(what)?;
    } else if crate::microcode::expected(variant) {
        // These variants' system part always carries the archive (its `take`
        // bails without both vendors' packages); a missing file here would
        // silently ship a live ISO with no early microcode.
        bail!(
            "the {} system part has no {} beside its tree, so the live initramfs would carry no early CPU microcode",
            variant.id,
            microcode_path.display()
        );
    }
    crate::parts::check_kernel(&system, kernel)?;

    // The release set is the system part's; verify it as linked here, with
    // the tree it was built from, and take the ISO's members from it.
    let what = step("verifying the installed-system release set");
    let release_set =
        crate::release_manifest::verify(variant, &rootfs, dir).context(what.clone())?;
    {
        let manifest = release_set.manifest();
        ensure!(
            manifest.kernel.release == release,
            "{what}: the release set binds kernel {}, not {release}",
            manifest.kernel.release
        );
        ensure!(
            Some(&manifest.sources_sha256) == system.record.inputs.get("system-sources"),
            "{what}: the release set was built from other sources than the {} part's key",
            system.kind
        );
    }

    let what = step("writing the ISO");
    let iso = dir.join(names.iso(product));
    let menu = format!("{} {}", identity.os_name, product.title());
    let mut config = reciso::IsoConfig::new(
        release_set.kernel(),
        &initramfs_live,
        release_set.rootfs(),
        &identity.iso_label,
        &iso,
    );
    config.ukis = BootRole::ALL
        .into_iter()
        .map(|role| reciso::UkiSpec {
            name: format!("{menu}{}", role.menu_suffix()),
            extra_cmdline: kernel_cmdline(contract.profile.init, role).join(" "),
            filename: match role {
                BootRole::Live => names.live_uki.live.clone(),
                BootRole::Emergency => names.live_uki.emergency.clone(),
                BootRole::Debug => names.live_uki.debug.clone(),
            },
        })
        .collect();
    config.overlay_image = Some(overlay_image);
    config.os_release = Some(recuki::OsRelease::new(
        &identity.os_name,
        &identity.os_id,
        &identity.os_version,
    ));
    config.extra_files = vec![
        (
            release_set.initramfs(),
            recinit::live::INITRAMFS_INSTALLED_ISO_PATH.to_string(),
        ),
        (
            release_set.manifest_path(),
            distro_contract::release::MANIFEST.into(),
        ),
    ];
    config.systemd_boot = rootfs.join(SYSTEMD_BOOT_EFI);
    config.uki_stub = rootfs.join(UKI_STUB_EFI);
    config.secure_boot = secure_boot_sign().context(what.clone())?;
    if config.secure_boot.is_some() {
        crate::tprintln!("[release] signing the ISO's UKIs with the {SECURE_BOOT_CERT_ENV} key");
    }
    if product == ProductId::Release {
        shipped_loader_listed(
            &variant.repo_root,
            &identity.os_id,
            &identity.os_version,
            &config.systemd_boot,
        )
        .context(what.clone())?;
    }
    let iso =
        reciso::create_iso(&config, &|message| crate::tprintln!("  {message}")).context(what)?;
    if product == ProductId::Release {
        let size = fs::metadata(&iso)
            .with_context(|| format!("reading {}", iso.display()))?
            .len();
        ensure!(
            size <= MAX_ISO_BYTES,
            "{} is {:.2} GiB, over the 2 GiB a release asset may have; the package cache belongs in the release's \
             parts (distro/variants/{id}/distro.toml [[desktop.categories]]), so look for what else grew the system \
             image or the overlay (`ls -l` the run directory) and remove it",
            iso.display(),
            size as f64 / 1073741824.0
        );
    }

    // Release media carry no test hooks; `--allow-test-hooks` turns the
    // refusal into a warning.
    if product == ProductId::Release {
        let what = step("checking the release medium for test hooks");
        crate::release_media::check(variant, dir).context(what)?;
    }

    // The release medium's run directory is also the update release
    // (docs/release-engineering.md, section 3): the archives and the
    // unsigned release.json beside the ISO, for `cargo xtask release publish`.
    if product == ProductId::Release {
        let what = step("writing the update release beside the ISO");
        crate::update_release::write(
            variant,
            &rootfs,
            &release_set.kernel(),
            &release_set.initramfs(),
            dir,
        )
        .context(what)?;
    }
    seq.finish();

    print_summary(dir)?;
    Ok(Assembled {
        iso,
        parts: vec![system.dir.clone(), overlay.dir.clone()],
    })
}

/// The kernel's release (`kernel.release`, one line).
pub(crate) fn kernel_release(kernel: &Path) -> Result<String> {
    let path = kernel.join(KERNEL_RELEASE_PATH);
    let text = fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let release = text.strip_suffix('\n').unwrap_or(&text);
    if release.is_empty() || release.contains(char::is_whitespace) {
        bail!("{} does not hold one kernel release", path.display());
    }
    Ok(release.to_string())
}

/// Puts the kernel's modules into the system the ISO runs and installs,
/// beside the kernel it boots; without them no modular driver (WiFi's among
/// them) can load. The installed boot contract binds `/usr/lib/modules`.
/// Busybox's modprobe reads `/lib/modules`, including on Acorn where `/lib`
/// is a real directory rather than a link to `usr/lib`.
pub(crate) fn add_modules(rootfs: &Path, modules: &Path, release: &str) -> Result<()> {
    let dest = rootfs.join("usr/lib/modules").join(release);
    if fs::symlink_metadata(&dest).is_ok() {
        fs::remove_dir_all(&dest).with_context(|| format!("removing {}", dest.display()))?;
    }
    crate::copy_dir_recursive(modules, &dest)?;
    if !dest.join("modules.dep").is_file() {
        bail!(
            "the kernel's modules {} have no modules.dep",
            modules.display()
        );
    }
    if fs::symlink_metadata(rootfs.join("lib"))?.is_dir() {
        let legacy = rootfs.join("lib/modules").join(release);
        if let Ok(meta) = fs::symlink_metadata(&legacy) {
            if meta.is_dir() {
                fs::remove_dir_all(&legacy)?;
            } else {
                fs::remove_file(&legacy)?;
            }
        }
        fs::create_dir_all(legacy.parent().context("module directory has no parent")?)?;
        std::os::unix::fs::symlink(Path::new("../../usr/lib/modules").join(release), &legacy)?;
    }
    Ok(())
}

/// The static busybox the initramfs run, from its recipe (`busybox_build`
/// on the checkout).
pub fn busybox(variant: &Variant) -> Result<PathBuf> {
    let repo = &variant.repo_root;
    busybox_build(repo, repo, &recipe_work_dir(repo, &variant.id)?, None, None)
}

/// Builds busybox-static from the build scripts under `tree`: the checkout
/// `repo`, or an unpacked `levitate-build-<commit12>.tar`, which holds the
/// same `distro/builder/os-recipes`. The recipe gets its committed
/// configuration, expected applet list and musl patches from `tree` (inputs
/// `config`, `applets`, `musl_patches`), and the applets recinit's inits run
/// as `init_applets`, a file this writes into `work` from recinit's own
/// lists. It runs in the Recipe work folder `work`. `cache`
/// replaces the builder's download store as Recipe's offline cache
/// (`<cache>/sha256/<hex>`); `log` takes what the run prints.
pub fn busybox_build(
    repo: &Path,
    tree: &Path,
    work: &Path,
    cache: Option<&Path>,
    log: Option<&Path>,
) -> Result<PathBuf> {
    let recipe = tree.join(BUSYBOX_RECIPE);
    let recipes = recipe
        .parent()
        .context("the busybox recipe path has no folder")?;
    let mut applets: Vec<&str> = recinit::INSTALL_INIT_APPLETS
        .iter()
        .chain(recinit::LIVE_INIT_APPLETS)
        .chain(recinit::TEST_HOOKS_APPLETS)
        .copied()
        .collect();
    applets.sort_unstable();
    applets.dedup();
    let init_applets = work.join("busybox-init-applets.txt");
    fs::create_dir_all(work).with_context(|| format!("creating {}", work.display()))?;
    fs::write(
        &init_applets,
        format!(
            "# The busybox applets recinit's inits run (INSTALL_INIT_APPLETS, LIVE_INIT_APPLETS, TEST_HOOKS_APPLETS).\n{}\n",
            applets.join("\n")
        ),
    )
    .with_context(|| format!("writing {}", init_applets.display()))?;
    let mut invocation = Invocation::new(repo, "install", &recipe, work)
        .jobs(crate::recipe::default_build_jobs())
        .recipes_path(recipes)
        .input("config", &recipes.join("busybox/config"))
        .input("applets", &recipes.join("busybox/applets.expected"))
        .input("init_applets", &init_applets)
        .input("musl_patches", &recipes.join("busybox/musl-patches"));
    if let Some(cache) = cache {
        invocation = invocation.env("RECIPE_CACHE_DIR", cache);
    }
    if let Some(log) = log {
        invocation = invocation.log_file(log);
    }
    invocation.run()?.file("busybox")
}

/// Lists the run directory's files with their sizes.
fn print_summary(dir: &Path) -> Result<()> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir).with_context(|| format!("listing {}", dir.display()))? {
        let entry = entry?;
        let metadata = entry.metadata()?;
        if metadata.is_file() {
            files.push((
                entry.file_name().to_string_lossy().into_owned(),
                metadata.len(),
            ));
        }
    }
    files.sort();
    let width = files.iter().map(|(name, _)| name.len()).max().unwrap_or(0);
    crate::tprintln!("Artifacts in {}:", dir.display());
    for (name, bytes) in files {
        crate::tprintln!(
            "  {name:<width$}  {:>8.1} MiB",
            bytes as f64 / (1024.0 * 1024.0)
        );
    }
    Ok(())
}

/// The variable that lets a release go out with a loader `shipped-loaders`
/// does not list.
const UNLISTED_LOADER_ENV: &str = "LEVITATE_ALLOW_UNLISTED_LOADER";

/// The variables that hand `release build` the Secure Boot signing key (design
/// 12, phase 2). The owner creates the key and keeps it; the build only reads
/// it by path, and no key is ever stored or generated here. Both or neither:
/// when both are unset the release is unsigned, exactly as today.
pub const SECURE_BOOT_KEY_ENV: &str = "LEVITATE_SECURE_BOOT_KEY";
pub const SECURE_BOOT_CERT_ENV: &str = "LEVITATE_SECURE_BOOT_CERT";

/// The Secure Boot signing key for this build, or `None` when neither
/// variable is set (unsigned, as today). One variable without the other, or a
/// path that is not a file, refuses the build.
pub(crate) fn secure_boot_sign() -> Result<Option<recuki::SecureBootSign>> {
    let key = std::env::var_os(SECURE_BOOT_KEY_ENV).map(PathBuf::from);
    let cert = std::env::var_os(SECURE_BOOT_CERT_ENV).map(PathBuf::from);
    match (key, cert) {
        (None, None) => Ok(None),
        (Some(key), Some(cert)) => {
            for (what, path) in [("key", &key), ("certificate", &cert)] {
                if !path.is_file() {
                    bail!(
                        "{what} {p} does not exist",
                        what = match what {
                            "key" => SECURE_BOOT_KEY_ENV,
                            _ => SECURE_BOOT_CERT_ENV,
                        },
                        p = path.display()
                    );
                }
            }
            Ok(Some(recuki::SecureBootSign {
                private_key: key,
                certificate: cert,
            }))
        }
        _ => bail!(
            "{SECURE_BOOT_KEY_ENV} and {SECURE_BOOT_CERT_ENV} go together: \
set both to sign the release's UKIs and systemd-boot, or neither to build unsigned"
        ),
    }
}

/// A release's systemd-boot must be in `tools/recboot/shipped-loaders` for
/// its OS: recboot counts only listed loaders (and its own copies) as this
/// OS's, so an unlisted one on an ESP would look like another system's after
/// the next update. Refuses with the line to add; `LEVITATE_ALLOW_UNLISTED_LOADER=1`
/// goes on with a warning.
fn shipped_loader_listed(repo: &Path, os_id: &str, os_version: &str, loader: &Path) -> Result<()> {
    use sha2::{Digest, Sha256};
    let bytes = fs::read(loader).with_context(|| format!("reading {}", loader.display()))?;
    let sum = format!("{:x}", Sha256::digest(&bytes));
    let list_path = repo.join("tools/recboot/shipped-loaders");
    let list = fs::read_to_string(&list_path)
        .with_context(|| format!("reading {}", list_path.display()))?;
    let listed = list
        .lines()
        .map(str::trim)
        .filter(|l| !l.starts_with('#'))
        .any(|l| {
            let mut words = l.split_whitespace();
            words.next().is_some_and(|s| s.eq_ignore_ascii_case(&sum))
                && words.next() == Some(os_id)
        });
    if listed {
        return Ok(());
    }
    let version = String::from_utf8_lossy(&bytes)
        .split("LoaderInfo: systemd-boot ")
        .nth(1)
        .and_then(|rest| rest.split(" ####").next())
        .unwrap_or("unknown")
        .to_string();
    let file = loader
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let line = format!("{sum} {os_id} {os_version} {file} {version}");
    if std::env::var(UNLISTED_LOADER_ENV).is_ok_and(|v| v == "1") {
        crate::tprintln!(
            "[release] warning: {} is not in {}; {UNLISTED_LOADER_ENV}=1 lets it through. Installed systems will treat it as another system's loader. Line: {line}",
            loader.display(),
            list_path.display()
        );
        return Ok(());
    }
    bail!(
        "the release's systemd-boot ({}) is not in {}, so installed systems would treat it as another system's loader. \
Append this line, commit it, and build again (the base carries recboot with the list):\n  {line}\n\
{UNLISTED_LOADER_ENV}=1 builds the release anyway",
        loader.display(),
        list_path.display()
    )
}
