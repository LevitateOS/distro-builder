//! Early CPU microcode in front of the initramfs: assemble the uncompressed
//! archive the kernel loads first from the variant's microcode packages, and
//! drop the raw blobs from the published tree. Late loading is off in the
//! kernel, so without this the microcode never loads; the copy in the initramfs
//! is the one the kernel uses.
//!
//! The variants lay the blobs out differently:
//! - LevitateOS (Fedora): `microcode_ctl` puts every Intel blob in
//!   `usr/lib/firmware/intel-ucode`.
//! - EmberOS (Rocky 10): `microcode_ctl` leaves that folder empty and its
//!   post-install script (`update_ucode`) fills it from
//!   `usr/share/microcode_ctl`; the builder runs no package scripts, so it
//!   follows Rocky's own default for early loading instead (see `intel_ember`).
//! - AcornOS (Alpine): `amd-ucode` and `intel-ucode` each ship a finished
//!   archive for one vendor in `/boot`; the two become one here.
//!
//! The RPM variants read AMD's blobs from `amd-ucode-firmware`.

use anyhow::{Context, Result, bail};
use distro_contract::Variant;
use std::fs;
use std::io::{Read, Seek};
use std::path::Path;

/// The system part output beside the tree that carries the archive the live
/// initramfs is built with (the published tree no longer holds the blobs).
pub(crate) const OUTPUT: &str = "microcode.img";

/// Whether the variant's system part must carry an early-microcode archive.
pub(crate) fn expected(variant: &Variant) -> bool {
    matches!(variant.id.as_str(), "levitate" | "ember" | "acorn" | "bloodloss")
}

/// Assemble the variant's early-microcode archive from the composed `rootfs`
/// and delete the raw blobs from it, returning the archive bytes. The tree's
/// receipt is recorded after this, so it never lists the removed files.
pub(crate) fn take(variant: &Variant, rootfs: &Path) -> Result<Option<Vec<u8>>> {
    if !expected(variant) {
        return Ok(None);
    }
    if variant.id == "acorn" {
        return take_acorn(rootfs).map(Some);
    }
    let amd = rootfs.join("usr/lib/firmware/amd-ucode");
    if !amd.is_dir() {
        bail!(
            "the {} rootfs has no {}: the base needs amd-ucode-firmware for early CPU microcode",
            variant.id,
            amd.display()
        );
    }
    let ember = variant.id == "ember";
    let intel_blobs = if ember {
        intel_ember(rootfs)?
    } else {
        let intel = rootfs.join("usr/lib/firmware/intel-ucode");
        if !intel.is_dir() {
            bail!(
                "the {} rootfs has no {}: the base needs microcode_ctl for early CPU microcode",
                variant.id,
                intel.display()
            );
        }
        recinit::microcode::concat_dir(&intel).context("assembling the Intel microcode")?
    };
    let amd_blobs = recinit::microcode::concat_prefix(&amd, "microcode_amd")
        .context("assembling the AMD microcode")?;
    let archive = assemble(intel_blobs, amd_blobs)?;
    fs::remove_dir_all(&amd).with_context(|| format!("removing {}", amd.display()))?;
    if ember {
        // Nothing else in the image reads the blobs under usr/share: there is
        // no dracut, no late loading, and update_ucode (which would link them
        // into /lib/firmware) runs only from the package's scriptlet. The
        // configs, readmes and the licence under usr/share/doc stay.
        let caveats = rootfs.join(EMBER_CAVEATS);
        for entry in
            fs::read_dir(&caveats).with_context(|| format!("reading {}", caveats.display()))?
        {
            let blobs = entry?.path().join("intel-ucode");
            if blobs.is_dir() {
                fs::remove_dir_all(&blobs)
                    .with_context(|| format!("removing {}", blobs.display()))?;
            }
        }
        let common = rootfs.join("usr/share/microcode_ctl/intel-ucode");
        if common.is_dir() {
            fs::remove_dir_all(&common)
                .with_context(|| format!("removing {}", common.display()))?;
        }
    }
    let intel = rootfs.join("usr/lib/firmware/intel-ucode");
    if intel.is_dir() {
        fs::remove_dir_all(&intel).with_context(|| format!("removing {}", intel.display()))?;
    }
    Ok(Some(archive))
}

/// One checked archive of both vendors' microcode.
fn assemble(intel: Vec<u8>, amd: Vec<u8>) -> Result<Vec<u8>> {
    let archive =
        recinit::microcode::early_archive(&[("GenuineIntel", intel), ("AuthenticAMD", amd)]);
    let mut rest = archive.as_slice();
    let vendors =
        recinit::microcode::parse_prefix(&mut rest).context("checking the assembled microcode")?;
    recinit::microcode::require_vendors(&vendors, OUTPUT)?;
    Ok(archive)
}

/// [`take`] for AcornOS: the microcode of Alpine's two archives, which leave
/// the tree.
fn take_acorn(rootfs: &Path) -> Result<Vec<u8>> {
    let intel = rootfs.join("boot/intel-ucode.img");
    let amd = rootfs.join("boot/amd-ucode.img");
    let member = |image: &Path, vendor: &str| -> Result<Vec<u8>> {
        let bytes = fs::read(image).with_context(|| {
            format!(
                "reading {}: the base needs amd-ucode and intel-ucode for early CPU microcode",
                image.display()
            )
        })?;
        newc_member(&bytes, &format!("kernel/x86/microcode/{vendor}.bin"))
            .map(<[u8]>::to_vec)
            .with_context(|| {
                format!(
                    "{} is not a newc archive with {vendor}'s microcode",
                    image.display()
                )
            })
    };
    let archive = assemble(
        member(&intel, "GenuineIntel")?,
        member(&amd, "AuthenticAMD")?,
    )?;
    for image in [&intel, &amd] {
        fs::remove_file(image).with_context(|| format!("removing {}", image.display()))?;
    }
    Ok(archive)
}

/// The data of the member `wanted` of the uncompressed newc archive `archive`.
fn newc_member<'a>(archive: &'a [u8], wanted: &str) -> Option<&'a [u8]> {
    let mut rest = archive;
    loop {
        let header = rest
            .get(..110)
            .filter(|header| header.starts_with(b"070701"))?;
        let field = |at: usize| {
            usize::from_str_radix(std::str::from_utf8(&header[at..at + 8]).ok()?, 16).ok()
        };
        let (size, name_size) = (field(54)?, field(94)?);
        let name = rest.get(110..110 + name_size)?.strip_suffix(b"\0")?;
        // The name and the data each end on a multiple of four bytes.
        let data = (110 + name_size).next_multiple_of(4);
        if name == wanted.as_bytes() {
            return rest.get(data..data + size);
        }
        if name == b"TRAILER!!!" {
            return None;
        }
        rest = rest.get((data + size).next_multiple_of(4)..)?;
    }
}

const EMBER_CAVEATS: &str = "usr/share/microcode_ctl/ucode_with_caveats";

/// Rocky 10's Intel blobs, chosen as `microcode_ctl`'s own early-load default
/// (`/usr/libexec/microcode_ctl/check_caveats -e` for a current kernel, and the
/// dracut module that acts on it) chooses them:
/// - `intel`: the main set, every blob under `intel/intel-ucode`; its
///   `kernel_early` lines name only RHEL 7 kernels, so it is on for any kernel
///   we run.
/// - `intel-06-8f-08`: on (it only requires `intel`). Its blob is the same
///   signature as the one in `intel` but a newer revision (0x2c000435 against
///   0x2b0005c0); dracut puts this directory first, so the loader meets it
///   first and it is also the highest revision. It replaces the `intel` one.
/// - `intel-06-4f-01` (Broadwell-EP/EX): left out. Its config says
///   `disable early late`: a microcode update on that model can hang the
///   system, and Rocky ships it off unless an administrator forces it.
///
/// Any other caveat folder (a later package may add one) fails the build, so
/// a new caveat is judged by a person instead of being taken or dropped
/// silently.
fn intel_ember(rootfs: &Path) -> Result<Vec<u8>> {
    let caveats = rootfs.join(EMBER_CAVEATS);
    if !caveats.is_dir() {
        bail!(
            "the ember rootfs has no {}: the base needs microcode_ctl for early CPU microcode",
            caveats.display()
        );
    }
    for entry in fs::read_dir(&caveats).with_context(|| format!("reading {}", caveats.display()))? {
        let name = entry?.file_name();
        if !["intel", "intel-06-8f-08", "intel-06-4f-01"]
            .iter()
            .any(|k| name == *k)
        {
            bail!(
                "{} holds a microcode caveat this builder has not judged: {}; read its config and readme, then add it to intel_ember in distro/builder/src/microcode.rs",
                caveats.display(),
                name.to_string_lossy()
            );
        }
    }
    let stage = tempfile::tempdir().context("creating the Intel microcode staging folder")?;
    for dir in ["intel", "intel-06-8f-08"] {
        let from = caveats.join(dir).join("intel-ucode");
        if !from.is_dir() {
            bail!("the ember rootfs has no {}", from.display());
        }
        for entry in fs::read_dir(&from).with_context(|| format!("reading {}", from.display()))? {
            let entry = entry?;
            // The later directory wins by name: the 06-8f-08 revision.
            fs::copy(entry.path(), stage.path().join(entry.file_name()))
                .with_context(|| format!("copying {}", entry.path().display()))?;
        }
    }
    recinit::microcode::concat_dir(stage.path()).context("assembling the Intel microcode")
}

/// Fail unless `path` starts with an early-microcode archive for both vendors:
/// the check the builder runs on every initramfs it writes the prefix into.
pub(crate) fn require_built(path: &Path) -> Result<()> {
    let mut file = fs::File::open(path).with_context(|| format!("reading {}", path.display()))?;
    let mut magic = [0u8; 6];
    file.read_exact(&mut magic)
        .with_context(|| format!("reading {}", path.display()))?;
    if &magic != b"070701" {
        anyhow::bail!(
            "{} has no early-microcode archive in front of its compressed stream",
            path.display()
        );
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
