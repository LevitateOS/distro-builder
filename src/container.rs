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

use anyhow::{Context, Result};
use distro_contract::Variant;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

/// The system's name, in its os-release and the image's labels.
const NAME: &str = "AcornOCI";

/// The system's page on the website.
const HOME_URL: &str = "https://levitateos.org/acornoci/";

/// The uncompressed OCI layout tar beside the layout.
const LAYOUT_TAR: &str = "acornoci.oci.tar";

/// Tree members a container must not carry, relative to the rootfs.
/// Missing members are left alone.
const REMOVE: &[&str] = &[
    // Recipe injects this into every run; an image must not contain it.
    "etc/hosts",
    // No A/B and no recab at all (human decision 2026-12-13): the binary, the
    // desktop GUI programs, their policies, the A/B state, and the
    // recab-started service on either init system.
    "usr/bin/recab",
    "usr/bin/recab-gui",
    "usr/bin/updater-gui",
    "usr/share/polkit-1/actions/org.levitateos.recab.policy",
    "usr/share/polkit-1/actions/org.levitateos.updater.policy",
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
    // No bootloader: the systemd-boot binary and the UKI stub the ISO's UKIs
    // are built on.
    "usr/lib/systemd/boot/efi/systemd-bootx64.efi",
    "usr/lib/systemd/boot/efi/linuxx64.efi.stub",
    // Recipe's compiler image is 1.3 GB, nine tenths of the image (human
    // decision 2026-12-14). Recipe downloads it when a recipe needs it: the
    // `root-reference` stays, so it knows which image to fetch.
    "usr/share/recipe/runtime/compiler.oci.tar",
];

/// Strip what a container must not carry from the prepared `rootfs` tree and
/// give it its own name, then re-finalize its target metadata from what is on
/// disk.
pub(crate) fn filter_tree(rootfs: &Path) -> Result<()> {
    for member in REMOVE {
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
        "usr/lib/systemd/boot/efi",
        "usr/lib/systemd/boot",
    ] {
        let path = rootfs.join(parent);
        if path.is_dir() && fs::read_dir(&path)?.next().is_none() {
            fs::remove_dir(&path).with_context(|| format!("removing {}", path.display()))?;
        }
    }
    name_os_release(rootfs)?;
    levitate_recipe::target::finalize(rootfs).context("finalizing the filtered container tree")?;
    Ok(())
}

/// Set `NAME` and `PRETTY_NAME` of the tree's os-release to [`NAME`]. `ID` stays
/// `acornos`: recipes (`ABOUT.systems`) and package pins are keyed by it.
fn name_os_release(rootfs: &Path) -> Result<()> {
    let path = rootfs.join("usr/lib/os-release");
    let text = fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let named: String = text
        .lines()
        .map(|line| match line.split_once('=') {
            Some((key @ ("NAME" | "PRETTY_NAME"), _)) => format!("{key}=\"{NAME}\"\n"),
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
            env: vec!["PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin".to_string()],
            cmd: vec!["/bin/sh".to_string()],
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
