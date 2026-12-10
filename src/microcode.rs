//! Early CPU microcode in front of the initramfs (LevitateOS): assemble the
//! uncompressed archive the kernel loads first from the variant's microcode
//! packages, and drop the raw blobs from the published tree. Late loading is
//! off in the kernel, so without this the microcode never loads; the copy in
//! the initramfs is the one the kernel uses. Other variants return None here
//! until their own lane wires their package paths.

use anyhow::{Context, Result};
use distro_contract::Variant;
use std::fs;
use std::io::{Read, Seek};
use std::path::Path;

/// The system part output beside the tree that carries the archive the live
/// initramfs is built with (the published tree no longer holds the blobs).
pub(crate) const OUTPUT: &str = "microcode.img";

/// Assemble the variant's early-microcode archive from the composed `rootfs`
/// and delete the raw blobs from it, returning the archive bytes. The tree's
/// receipt is recorded after this, so it never lists the removed files.
pub(crate) fn take(variant: &Variant, rootfs: &Path) -> Result<Option<Vec<u8>>> {
    if variant.id != "levitate" {
        return Ok(None);
    }
    let intel = rootfs.join("usr/lib/firmware/intel-ucode");
    let amd = rootfs.join("usr/lib/firmware/amd-ucode");
    if !intel.is_dir() {
        anyhow::bail!(
            "the {} rootfs has no {}: the base needs microcode_ctl for early CPU microcode",
            variant.id,
            intel.display()
        );
    }
    if !amd.is_dir() {
        anyhow::bail!(
            "the {} rootfs has no {}: the base needs amd-ucode-firmware for early CPU microcode",
            variant.id,
            amd.display()
        );
    }
    let intel_blobs =
        recinit::microcode::concat_dir(&intel).context("assembling the Intel microcode")?;
    let amd_blobs =
        recinit::microcode::concat_prefix(&amd, "microcode_amd").context("assembling the AMD microcode")?;
    let archive = recinit::microcode::early_archive(&[
        ("GenuineIntel", intel_blobs),
        ("AuthenticAMD", amd_blobs),
    ]);
    let mut rest = archive.as_slice();
    let vendors = recinit::microcode::parse_prefix(&mut rest).context("checking the assembled microcode")?;
    recinit::microcode::require_vendors(&vendors, OUTPUT)?;
    fs::remove_dir_all(&intel)
        .with_context(|| format!("removing {}", intel.display()))?;
    fs::remove_dir_all(&amd).with_context(|| format!("removing {}", amd.display()))?;
    Ok(Some(archive))
}

/// Fail unless `path` starts with an early-microcode archive for both vendors:
/// the check the builder runs on every initramfs it writes the prefix into.
pub(crate) fn require_built(path: &Path) -> Result<()> {
    let mut file =
        fs::File::open(path).with_context(|| format!("reading {}", path.display()))?;
    let mut magic = [0u8; 6];
    file.read_exact(&mut magic)
        .with_context(|| format!("reading {}", path.display()))?;
    if &magic != b"070701" {
        anyhow::bail!("{} has no early-microcode archive in front of its gzip stream", path.display());
    }
    file.rewind()
        .with_context(|| format!("reading {}", path.display()))?;
    let vendors = recinit::microcode::parse_prefix(&mut file)
        .with_context(|| format!("checking the microcode archive in {}", path.display()))?;
    recinit::microcode::require_vendors(&vendors, &path.display().to_string())?;
    Ok(())
}

/// The installed initramfs check: the whole installed format plus both
/// microcode vendors.
pub(crate) fn require_installed(path: &Path) -> Result<()> {
    let archive = recinit::installed::inspect_installed(path)
        .map_err(|error| anyhow::anyhow!("{}: {error}", path.display()))?;
    recinit::microcode::require_vendors(&archive.microcode, &path.display().to_string())?;
    Ok(())
}
