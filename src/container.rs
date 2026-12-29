//! AcornOCI, the container system: the AcornOS base tree as a runnable OCI
//! image, with no A/B, no boot, no kernel, and no recab.
//!
//! The image reuses the shared `system` part (the same base the ISO
//! installs) and filters it at prepare time, so the part cache stays shared:
//! [`filter_tree`] removes what a container must not carry, names the system in
//! its os-release, then re-finalizes the tree's target metadata.
//! [`pack_oci`] writes the filtered tree as a
//! one-layer OCI image layout tar.
//!
//! What stays: `/bin/sh`, the CA bundle, Recipe (with its small runtime
//! image and the reference to the compiler image), and the base tools a
//! container needs. What goes: recab and its A/B state, the desktop GUI
//! programs, kernel modules and firmware, the bootloader/UKI bits, Recipe's
//! 1.3 GB compiler image (Recipe downloads it when a recipe needs it), and
//! `etc/hosts` (Recipe injects it into runs; an image must not contain it).

use anyhow::{Context, Result, ensure};
use distro_contract::Variant;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// The system's name, in its os-release and the image's labels.
pub const NAME: &str = "AcornOCI";

/// The system's page on the website.
const HOME_URL: &str = "https://levitateos.org/acornoci/";

/// Where to find help with it.
const SUPPORT_URL: &str = "https://levitateos.org/acornoci/docs/";

/// The uncompressed OCI layout tar beside the layout.
const LAYOUT_TAR: &str = "acornoci.oci.tar";

/// The container's account: the ordinary one `recmcp` and Recipe's per-account
/// store run as. Its home is a volume's worth of state (software, files, runs).
const ACCOUNT: &str = "acorn";
const ACCOUNT_ID: u32 = 1000;
const ACCOUNT_HOME: &str = "var/home/acorn";
/// The working folder, owned by the account (`WorkingDir` of the image).
const WORK: &str = "work";
/// The end of `PATH`, after every system folder, so that root never runs a
/// program of the account's in place of a system one.
const ACCOUNT_BIN: &str = "/var/home/acorn/.local/share/recipe/profile/bin";
/// Where `recipe --system` puts programs, first on `PATH` and in the order of
/// /etc/profile.d/recipe.sh: an engine's `exec` reads no profile. Only root
/// writes to them.
const SYSTEM_BINS: &str = "/var/lib/recipe/profile/bin:/usr/lib/recipe/profile/bin";

/// The system's own programs a container leaves out, as `own-programs.json` of
/// the base names them: their files go, their recipes and their places in the
/// list. No A/B and no recab at all (human decision 2026-12-13), no desktop, no
/// updates of a whole system, no boot loader and no virtual machine. Full
/// systems carry recmcp with its `system` feature and its system files; the
/// container has its own container-only recmcp (without the feature), installed
/// by `install_recmcp` after this filter.
const REMOVE_PROGRAMS: &[&str] =
    &["recab", "recab-gui", "updater-gui", "recupdate", "recboot", "recguest", "recmcp"];

/// Tree members a container must not carry, relative to the rootfs.
/// Missing members are left alone.
const REMOVE: &[&str] = &[
    // Recipe injects this into every run; an image must not contain it.
    "etc/hosts",
    // recab's A/B state, and the recab-started service it writes itself on
    // either init system.
    "usr/lib/recab",
    "usr/lib/systemd/system/recab-started.service",
    "etc/systemd/system/sysinit.target.wants/recab-started.service",
    "etc/init.d/recab-started",
    "etc/runlevels/boot/recab-started",
    // No kernel to boot: modules (plus Acorn's legacy `/lib` view of them).
    "usr/lib/modules",
    "lib/modules",
    // No hardware to drive from a container: firmware.
    "lib/firmware",
    "usr/lib/firmware",
    // Nor devices to name: udev's hardware database.
    "usr/lib/udev/hwdb.d",
    // Nor swap, radios, backlights, crash records or disks to look after:
    // AcornOS's services and jobs for them. The host's kernel says where a
    // container's crashes go.
    "etc/periodic/hourly/fstrim",
    "etc/init.d/zram-swap",
    "etc/runlevels/boot/zram-swap",
    "etc/runlevels/boot/swap",
    "etc/conf.d/rfkill",
    "etc/runlevels/boot/rfkill",
    "etc/init.d/backlight-state",
    "etc/runlevels/boot/backlight-state",
    "etc/init.d/pstore-save",
    "etc/runlevels/default/pstore-save",
    "usr/lib/sysctl.d/50-coredump.conf",
    "usr/libexec/crash-record",
    "etc/periodic/hourly/crash-record",
    "etc/conf.d/smartd",
    "etc/runlevels/default/smartd",
    // No bootloader: the systemd-boot binary and the UKI stub the ISO's UKIs
    // are built on.
    "usr/lib/systemd/boot/efi/systemd-bootx64.efi",
    "usr/lib/systemd/boot/efi/linuxx64.efi.stub",
    // Recipe's compiler image is 1.3 GB, nine tenths of the image (human
    // decision 2026-12-14). Recipe downloads it when a recipe needs it: the
    // `root-reference` stays, so it knows which image to fetch.
    "usr/share/recipe/runtime/compiler.oci.tar",
];

/// Also not carried: recupdate's state, `recinit-boot` (a file of the base, not
/// of recboot's package), Recipe's root effects recipe (a container root has no whole-root caches to
/// rebuild), the desktop wallpapers and the keyboard maps
/// with the console services that load them. Their links are listed too, so
/// nothing dangles. `usr/share/levitate/release-keys` stays: it is Recipe's own
/// check of a release.
const REMOVE_TOOLS: &[&str] = &[
    "var/lib/recupdate",
    "usr/bin/recinit-boot",
    // recagent stays: it is the container's own first process (`recagent
    // serve`), so OpenRC's service for it and what is for desktops go.
    "etc/init.d/recagent",
    "etc/runlevels/default/recagent",
    "etc/xdg/autostart/recagent-notice.desktop",
    "usr/share/polkit-1/actions/org.levitateos.recagent.policy",
    "usr/lib/recipe/effects.rhai",
    "usr/share/wallpapers",
    "usr/share/keymaps",
    "etc/init.d/loadkeys",
    "etc/init.d/loadkmap",
    "etc/init.d/save-keymaps",
    "etc/conf.d/loadkeys",
    "etc/conf.d/loadkmap",
];

/// Compile recmcp, the container's MCP server, through its recipe
/// (`os-recipes/recmcp.rhai`, a pinned commit of LevitateOS/recmcp) and add
/// its payload to the container tree: `/usr/bin/recmcp` and its licence files.
/// It is built without the `system` feature: the container's recmcp is the
/// container's program, not a full system's server. The base's full-system
/// recmcp and its system files were removed by [`filter_tree`] before this.
fn install_recmcp(variant: &Variant, rootfs: &Path) -> Result<()> {
    let repo = &variant.repo_root;
    let recipe = repo.join("distro/builder/os-recipes/recmcp.rhai");
    let work = crate::recipe::recipe_work_dir(repo, &variant.id)?.join("container-recmcp");
    let payload = crate::recipe::Invocation::new(repo, "install", &recipe, work)
        .jobs(crate::recipe::default_build_jobs())
        .discard_superseded()
        .run()
        .context("compiling recmcp for AcornOCI")?
        .directory("payload")?;
    anyhow::ensure!(
        payload.join("usr/bin/recmcp").is_file(),
        "the recmcp recipe built no usr/bin/recmcp"
    );
    levitate_recipe::target::merge_tree(&payload, rootfs)
        .context("adding recmcp to the AcornOCI tree")
}

/// Strip what a container must not carry from the prepared `rootfs` tree and
/// give it its own name, then re-finalize its target metadata from what is on
/// disk.
pub(crate) fn filter_tree(variant: &Variant, rootfs: &Path) -> Result<()> {
    let receipt = levitate_recipe::system::read_receipt(rootfs).context("reading the base record of the container tree")?;
    let list = receipt.own.as_ref().context("the base names none of the system's own programs")?;
    let mut members: Vec<String> = REMOVE.iter().chain(REMOVE_TOOLS).map(|member| member.to_string()).collect();
    for name in REMOVE_PROGRAMS {
        // A headless base has no apps.
        let Some(program) = list.program(name) else { continue };
        // `poweroff` and `reboot` of the base are links to rec-power: it stays, as the base's.
        members.extend(program.files.iter().filter(|file| *file != "usr/bin/rec-power").cloned());
        members.push(format!("usr/share/licenses/{name}"));
        members.push(format!("{}/{name}.rhai", levitate_recipe::sources::RELEASE_RECIPES));
    }
    for member in &members {
        let path = rootfs.join(member);
        match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error).with_context(|| format!("reading {}", path.display())),
            Ok(meta) => {
                if meta.is_dir() && !meta.file_type().is_symlink() {
                    fs::remove_dir_all(&path).with_context(|| format!("removing {}", path.display()))?;
                } else {
                    fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))?;
                }
            }
        }
    }
    // Drop parent directories left empty by the removals above.
    for parent in [
        "etc/systemd/system/sysinit.target.wants",
        "etc/runlevels/boot",
        "etc/systemd/system/timers.target.wants",
        "etc/xdg/autostart",
        "usr/lib/systemd/boot/efi",
        "usr/lib/systemd/boot",
        "etc/codex",
        "etc/profile.d",
    ] {
        let path = rootfs.join(parent);
        if path.is_dir() && fs::read_dir(&path)?.next().is_none() {
            fs::remove_dir(&path).with_context(|| format!("removing {}", path.display()))?;
        }
    }
    prune_base_record(rootfs, receipt)?;
    name_os_release(rootfs)?;
    add_account(rootfs)?;
    install_recmcp(variant, rootfs)?;
    levitate_recipe::target::finalize(rootfs).context("finalizing the filtered container tree")?;
    Ok(())
}

/// Make Recipe's record of the base (`usr/lib/recipe/system.json`, written by
/// `record-base` on the whole system) name only what is still in the tree.
/// `recipe --system installed` reads the record alone, so it keeps listing the
/// base either way; the record is pruned so that it does not claim firmware,
/// modules and the tools removed above (a later `apply-release` or a check of
/// the base would otherwise look for them). So is the list of the system's own
/// programs. `receipt` is that record as it was before anything was removed.
fn prune_base_record(rootfs: &Path, mut receipt: levitate_recipe::system::Receipt) -> Result<()> {
    use levitate_recipe::{own_programs, system, target};
    let there = |path: &str| match target::resolve_member(rootfs, Path::new(path)) {
        Ok(resolved) => fs::symlink_metadata(resolved).is_ok(),
        Err(_) => true,
    };
    let list = receipt.own.as_mut().context("the base names none of the system's own programs")?;
    list.programs.retain(|program| !REMOVE_PROGRAMS.contains(&program.name.as_str()));
    for program in &mut list.programs {
        program.files.retain(|path| there(path));
    }
    crate::own_programs::write_list(rootfs, list)?;
    receipt.packages.retain(|name, _| !REMOVE_PROGRAMS.contains(&name.as_str()));
    let (sha256, _) = file_sha256(&rootfs.join(own_programs::LIST))?;
    receipt
        .packages
        .get_mut(system::BASE_PACKAGE)
        .and_then(|base| base.files.get_mut(own_programs::LIST))
        .context("the base's record does not name the list of the system's own programs")?
        .sha256 = Some(sha256);
    for package in receipt.packages.values_mut() {
        package.files.retain(|path, _| there(path));
    }
    system::write_receipt(rootfs, &receipt).context("writing the base record of the container tree")
}

/// Add the account [`ACCOUNT`] (uid and gid 1000, locked password, in `wheel`, so that
/// recagent may give its AI root of the container) with its home and the working folder, both `0755` and owned by it.
///
/// The layer takes owners from the tree's target metadata, never from the disk
/// (the build is not root), so the two folders get entries there; `finalize`
/// keeps entries it already has, and the tar writer emits their numeric uid and
/// gid, mode `0755` (no setuid, setgid or sticky bit: Recipe refuses a package
/// output folder that has one).
fn add_account(rootfs: &Path) -> Result<()> {
    use levitate_recipe::target::{self, Entry};
    let append = |file: &str, line: String| -> Result<()> {
        let path = rootfs.join(file);
        let mut text = fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&line);
        text.push('\n');
        fs::write(&path, text).with_context(|| format!("writing {}", path.display()))
    };
    let taken = |file: &str, column: usize, value: &str| -> Result<bool> {
        let path = rootfs.join(file);
        let text = fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
        Ok(text.lines().any(|line| line.split(':').nth(column) == Some(value)))
    };
    let id = ACCOUNT_ID.to_string();
    anyhow::ensure!(
        !taken("etc/passwd", 0, ACCOUNT)? && !taken("etc/passwd", 2, &id)? && !taken("etc/group", 0, ACCOUNT)? && !taken("etc/group", 2, &id)?,
        "the container tree already has an account named {ACCOUNT} or the id {ACCOUNT_ID}"
    );
    append("etc/passwd", format!("{ACCOUNT}:x:{id}:{id}:{ACCOUNT}:/{ACCOUNT_HOME}:/bin/sh"))?;
    append("etc/group", format!("{ACCOUNT}:x:{id}:"))?;
    let groups = rootfs.join("etc/group");
    let mut wheel = 0;
    let text: String = fs::read_to_string(&groups)?
        .lines()
        .map(|line| {
            if !line.starts_with("wheel:") {
                return format!("{line}\n");
            }
            wheel += 1;
            format!("{line}{}{ACCOUNT}\n", if line.ends_with(':') { "" } else { "," })
        })
        .collect();
    anyhow::ensure!(wheel == 1, "the container tree has {wheel} groups wheel, not one");
    fs::write(&groups, text).with_context(|| format!("writing {}", groups.display()))?;
    // Locked: no password can match `!`; the account is reached by id, not by login.
    append("etc/shadow", format!("{ACCOUNT}:!:20000:0:99999:7:::"))?;
    for file in ["etc/subuid", "etc/subgid"] {
        if rootfs.join(file).exists() {
            append(file, format!("{ACCOUNT}:100000:65536"))?;
        }
    }
    let mut manifest = target::load(rootfs)?;
    for folder in [ACCOUNT_HOME, WORK] {
        let path = rootfs.join(folder);
        fs::create_dir_all(&path).with_context(|| format!("creating {}", path.display()))?;
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
        }
        manifest.entries.insert(
            folder.to_string(),
            Entry {
                kind: "dir".into(),
                mode: 0o755,
                uid: ACCOUNT_ID,
                gid: ACCOUNT_ID,
                user: None,
                group: None,
                xattrs: BTreeMap::new(),
                link: None,
                sha256: None,
            },
        );
    }
    target::save(rootfs, &manifest)
}

/// Set `NAME` and `PRETTY_NAME` of the tree's os-release to [`NAME`], `HOME_URL`
/// and `SUPPORT_URL` to their constants, and `REC_DESKTOP` to `none` (a container
/// has no desktop). Each only where its line exists. `ID` stays `acornos`:
/// recipes (`ABOUT.systems`) and package pins are keyed by it.
fn name_os_release(rootfs: &Path) -> Result<()> {
    let path = rootfs.join("usr/lib/os-release");
    let text = fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let named: String = text
        .lines()
        .map(|line| match line.split_once('=') {
            Some((key @ ("NAME" | "PRETTY_NAME"), _)) => format!("{key}=\"{NAME}\"\n"),
            Some(("HOME_URL", _)) => format!("HOME_URL=\"{HOME_URL}\"\n"),
            Some(("SUPPORT_URL", _)) => format!("SUPPORT_URL=\"{SUPPORT_URL}\"\n"),
            Some(("REC_DESKTOP", _)) => "REC_DESKTOP=none\n".to_string(),
            _ => format!("{line}\n"),
        })
        .collect();
    fs::write(&path, named).with_context(|| format!("writing {}", path.display()))
}

/// What [`pack_oci`] wrote.
pub struct Packed {
    /// The layout tar beside the prepared directory's layout.
    pub tar: PathBuf,
    /// The OCI manifest digest (hex), the image's identity.
    pub digest: String,
    /// The layer's bytes.
    pub layer_bytes: u64,
}

/// Pack the filtered `rootfs` tree as a one-layer OCI image layout:
/// `layout/` (oci-layout, index.json, blobs) and the uncompressed layout tar
/// [`LAYOUT_TAR`] next to the prepared directory, plus a `.digest` file
/// holding the manifest digest. Returns the tar and the digest.
pub fn pack_oci(variant: &Variant, rootfs: &Path, prepared_dir: &Path) -> Result<Packed> {
    let layout = prepared_dir.join("container-layout");
    if fs::symlink_metadata(&layout).is_ok() {
        fs::remove_dir_all(&layout).with_context(|| format!("removing {}", layout.display()))?;
    }
    // The layer: the tree's reproducible tar stream (sorted names, numeric
    // owners, epoch mtime), written to a temp file first so its digest is
    // known before the config names it.
    let tmp = prepared_dir.join(".container-layer.tmp");
    if fs::symlink_metadata(&tmp).is_ok() {
        fs::remove_file(&tmp)?;
    }
    {
        let file = fs::File::create(&tmp).with_context(|| format!("creating {}", tmp.display()))?;
        let mut writer = std::io::BufWriter::with_capacity(1 << 20, file);
        levitate_recipe::target::write_tar(rootfs, &mut writer)
            .context("writing the container layer")?;
        writer.flush()?;
        writer.get_mut().sync_all()?;
    }
    let (layer_digest, layer_bytes) = file_sha256(&tmp)?;
    fs::create_dir_all(layout.join("blobs/sha256"))
        .with_context(|| format!("creating {}", layout.display()))?;
    let blob = layout.join("blobs/sha256").join(&layer_digest);
    if fs::hard_link(&tmp, &blob).is_err() {
        fs::copy(&tmp, &blob).with_context(|| format!("copying {} to {}", tmp.display(), blob.display()))?;
    }
    fs::remove_file(&tmp)?;

    let identity = &variant.contract.identity;
    let mut labels = BTreeMap::new();
    labels.insert(
        "org.opencontainers.image.title".to_string(),
        NAME.to_string(),
    );
    labels.insert(
        "org.opencontainers.image.description".to_string(),
        format!(
            "{NAME}: musl, busybox and Recipe for container engines, built from Alpine packages and the {} base; single root, no A/B, no boot.",
            identity.os_name
        ),
    );
    labels.insert("org.opencontainers.image.vendor".to_string(), "LevitateOS".to_string());
    labels.insert("org.opencontainers.image.url".to_string(), HOME_URL.to_string());
    labels.insert("org.opencontainers.image.version".to_string(), identity.os_version.clone());
    labels.insert(
        "org.levitateos.release-serial".to_string(),
        identity.release_serial.to_string(),
    );
    let config = serde_json::to_vec(&OciConfig {
        architecture: "amd64",
        os: "linux",
        config: OciContainerConfig {
            env: vec![format!(
                "PATH={SYSTEM_BINS}:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:{ACCOUNT_BIN}"
            )],
            cmd: vec!["/bin/sh".to_string()],
            // No `User`: derived images expect to start as root, and recmcp
            // changes to the account itself.
            working_dir: format!("/{WORK}"),
            labels,
        },
        rootfs: OciRootfs {
            fs_type: "layers",
            diff_ids: vec![format!("sha256:{layer_digest}")],
        },
    })?;
    let config_digest = hex(&Sha256::digest(&config));
    let manifest = serde_json::to_vec(&OciManifest {
        schema_version: 2,
        media_type: "application/vnd.oci.image.manifest.v1+json",
        config: OciDescriptor {
            media_type: "application/vnd.oci.image.config.v1+json",
            digest: format!("sha256:{config_digest}"),
            size: config.len() as u64,
        },
        layers: vec![OciDescriptor {
            media_type: "application/vnd.oci.image.layer.v1.tar",
            digest: format!("sha256:{layer_digest}"),
            size: layer_bytes,
        }],
    })?;
    let manifest_digest = hex(&Sha256::digest(&manifest));
    let index = serde_json::to_vec(&OciIndex {
        schema_version: 2,
        manifests: vec![OciIndexEntry {
            media_type: "application/vnd.oci.image.manifest.v1+json",
            digest: format!("sha256:{manifest_digest}"),
            size: manifest.len() as u64,
            platform: OciPlatform { architecture: "amd64", os: "linux" },
        }],
    })?;
    let oci_layout = br#"{"imageLayoutVersion":"1.0.0"}"#;
    let write_new = |path: &Path, bytes: &[u8]| -> Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .with_context(|| format!("cannot create {}", path.display()))?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    };
    write_new(&layout.join("blobs/sha256").join(&config_digest), &config)?;
    write_new(&layout.join("blobs/sha256").join(&manifest_digest), &manifest)?;
    write_new(&layout.join("index.json"), &index)?;
    write_new(&layout.join("oci-layout"), oci_layout)?;

    // The layout tar: exactly the members Ginux's own CLI writes, normalized.
    let mut names = vec![layer_digest.clone(), config_digest, manifest_digest.clone()];
    names.sort();
    names.dedup();
    let tar_path = prepared_dir.join(LAYOUT_TAR);
    if fs::symlink_metadata(&tar_path).is_ok() {
        fs::remove_file(&tar_path)?;
    }
    {
        let file = fs::File::create(&tar_path).with_context(|| format!("creating {}", tar_path.display()))?;
        let mut builder = tar::Builder::new(std::io::BufWriter::with_capacity(1 << 20, file));
        let header = |kind: tar::EntryType, mode: u32, size: u64| {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(kind);
            header.set_mode(mode);
            header.set_size(size);
            header.set_uid(0);
            header.set_gid(0);
            header.set_mtime(0);
            header
        };
        builder.append_data(&mut header(tar::EntryType::Regular, 0o644, oci_layout.len() as u64), "oci-layout", oci_layout.as_slice())?;
        builder.append_data(&mut header(tar::EntryType::Regular, 0o644, index.len() as u64), "index.json", index.as_slice())?;
        for directory in ["blobs/", "blobs/sha256/"] {
            builder.append_data(&mut header(tar::EntryType::Directory, 0o755, 0), directory, std::io::empty())?;
        }
        for name in &names {
            let path = layout.join("blobs/sha256").join(name);
            let file = fs::File::open(&path).with_context(|| format!("reading {}", path.display()))?;
            let size = file.metadata()?.len();
            builder.append_data(&mut header(tar::EntryType::Regular, 0o644, size), format!("blobs/sha256/{name}"), file)?;
        }
        builder.into_inner()?.flush()?;
    }
    let digest_path = prepared_dir.join(format!("{LAYOUT_TAR}.digest"));
    fs::write(&digest_path, format!("{manifest_digest}\n"))
        .with_context(|| format!("writing {}", digest_path.display()))?;
    Ok(Packed { tar: tar_path, digest: manifest_digest, layer_bytes })
}

/// Read the OCI layout tar and return the `sha256:<hex>` digest of its image
/// manifest. The manifest blob must hash to the digest index.json names, and
/// its length must match the descriptor. This verifies the archive itself,
/// without trusting a sidecar digest file.
pub fn oci_manifest_digest(tar: &Path) -> Result<String> {
    let mut file = fs::File::open(tar).with_context(|| format!("opening {}", tar.display()))?;
    let mut header = [0u8; 512];
    let mut layout_seen = false;
    let mut index_seen = false;
    let mut expected: Option<(String, u64)> = None;
    let mut manifest_digest: Option<String> = None;
    let mut manifest_bytes: Option<Vec<u8>> = None;
    loop {
        let mut filled = 0;
        while filled < header.len() {
            let n = file.read(&mut header[filled..])?;
            if n == 0 {
                break;
            }
            filled += n;
        }
        if filled == 0 {
            break;
        }
        ensure!(filled == header.len(), "{} ends inside a tar header", tar.display());
        if header.iter().all(|&b| b == 0) {
            break;
        }
        let field = |range: std::ops::Range<usize>| -> String {
            let end = header[range.clone()].iter().position(|&b| b == 0).unwrap_or(range.len());
            String::from_utf8_lossy(&header[range.start..range.start + end]).to_string()
        };
        let name = field(0..100);
        let size_text = field(124..136);
        let size = if size_text.trim().is_empty() {
            0u64
        } else {
            u64::from_str_radix(size_text.trim(), 8)
                .with_context(|| format!("{}: bad tar size '{size_text}' for {name}", tar.display()))?
        };
        let padded = size.div_ceil(512) * 512;
        let typeflag = header[156];
        let read_entry = name == "oci-layout"
            || name == "index.json"
            || expected.as_ref().is_some_and(|(blob, _)| *blob == name);
        if !read_entry || typeflag == b'5' {
            file.seek(SeekFrom::Current(padded as i64))?;
            continue;
        }
        let mut data = vec![0u8; size as usize];
        file.read_exact(&mut data)
            .with_context(|| format!("{}: reading {name}", tar.display()))?;
        if padded > size {
            file.seek(SeekFrom::Current((padded - size) as i64))?;
        }
        match name.as_str() {
            "oci-layout" => {
                let text = String::from_utf8_lossy(&data);
                ensure!(
                    text.contains("imageLayoutVersion"),
                    "{}: oci-layout names no imageLayoutVersion",
                    tar.display()
                );
                layout_seen = true;
            }
            "index.json" => {
                let index: serde_json::Value = serde_json::from_slice(&data)
                    .with_context(|| format!("{}: index.json is not JSON", tar.display()))?;
                let manifests = index["manifests"]
                    .as_array()
                    .context("index.json has no manifests array")?;
                ensure!(!manifests.is_empty(), "index.json names no manifest");
                let descriptor = &manifests[0];
                let digest = descriptor["digest"]
                    .as_str()
                    .context("index.json's manifest has no digest")?;
                let hex = digest
                    .strip_prefix("sha256:")
                    .filter(|h| h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit()))
                    .with_context(|| format!("index.json names an unsupported manifest digest '{digest}'"))?
                    .to_ascii_lowercase();
                let size = descriptor["size"]
                    .as_u64()
                    .context("index.json's manifest has no size")?;
                expected = Some((format!("blobs/sha256/{hex}"), size));
                manifest_digest = Some(hex);
                index_seen = true;
            }
            _ => {
                if let Some((blob, size)) = &expected {
                    if *blob == name {
                        ensure!(
                            data.len() as u64 == *size,
                            "{}: {name} has {} bytes but index.json says {size}",
                            tar.display(),
                            data.len()
                        );
                        manifest_bytes = Some(data);
                    }
                }
            }
        }
        if manifest_bytes.is_some() {
            break;
        }
    }
    ensure!(layout_seen, "{} has no oci-layout", tar.display());
    ensure!(index_seen, "{} has no index.json", tar.display());
    let manifest_bytes = manifest_bytes.with_context(|| {
        format!(
            "{} does not hold the manifest blob its index.json names",
            tar.display()
        )
    })?;
    let computed = hex(&Sha256::digest(&manifest_bytes));
    let declared = manifest_digest.expect("index_seen set manifest digest");
    ensure!(
        computed == declared,
        "{}: index.json names manifest sha256:{declared}, whose blob hashes to sha256:{computed}",
        tar.display()
    );
    Ok(format!("sha256:{computed}"))
}

fn file_sha256(path: &Path) -> Result<(String, u64)> {
    use std::io::Read;
    let mut file = fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1 << 20];
    let mut bytes = 0u64;
    loop {
        let n = file.read(&mut buffer).with_context(|| format!("reading {}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
        bytes += n as u64;
    }
    Ok((hex(&hasher.finalize()), bytes))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[derive(serde::Serialize)]
struct OciConfig {
    architecture: &'static str,
    os: &'static str,
    config: OciContainerConfig,
    rootfs: OciRootfs,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "PascalCase")]
struct OciContainerConfig {
    env: Vec<String>,
    cmd: Vec<String>,
    working_dir: String,
    labels: BTreeMap<String, String>,
}

#[derive(serde::Serialize)]
struct OciRootfs {
    #[serde(rename = "type")]
    fs_type: &'static str,
    diff_ids: Vec<String>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct OciDescriptor {
    media_type: &'static str,
    digest: String,
    size: u64,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct OciManifest {
    schema_version: u32,
    media_type: &'static str,
    config: OciDescriptor,
    layers: Vec<OciDescriptor>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct OciIndex {
    schema_version: u32,
    manifests: Vec<OciIndexEntry>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct OciIndexEntry {
    media_type: &'static str,
    digest: String,
    size: u64,
    platform: OciPlatform,
}

#[derive(serde::Serialize)]
struct OciPlatform {
    architecture: &'static str,
    os: &'static str,
}
