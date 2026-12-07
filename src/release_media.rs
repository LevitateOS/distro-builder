//! The gate on release media: a `release` ISO must carry no test hooks
//! (docs/production-readiness-designs/11-live-media-hardening.md). The
//! combiner runs it on every `release` ISO it writes, and `cargo xtask
//! release publish` again before uploading. Test media (`test-release` and the
//! other test products) carry the hooks on purpose and are never checked.

use anyhow::{bail, Context, Result};
use distro_contract::{ProductId, Variant};
use std::path::Path;
use std::process::Command;

/// The services a test medium's live session starts, by their init-system
/// names: sshd, which the harness logs in to with the key it injects. Test
/// media enable them through their test tree; release media start none. The
/// harness's live checks (`test-live-ssh.sh`) take the same list.
pub const TEST_SERVICES: &[&str] = &["sshd"];

/// The override's flag, the same on `cargo xtask build release` and on
/// `cargo xtask release publish`.
pub const ALLOW_FLAG: &str = "--allow-test-hooks";

static ALLOW: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Lets this build write a release ISO that carries test hooks
/// (`--allow-test-hooks`): the gate warns instead of failing.
pub fn select_allow_test_hooks() {
    ALLOW.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// Every test hook the release run directory `dir` carries, each naming the
/// file and the hook; empty for clean release media. It reads what the
/// release ISO boots: each live UKI inside the ISO (its kernel command line
/// and the initramfs in its `.initrd` section) and the overlay EROFS image the
/// ISO ships (the run directory's copy of `/live/<overlay>`).
pub fn findings(variant: &Variant, dir: &Path) -> Result<Vec<String>> {
    let names = &variant.contract.artifacts;
    let mut found = Vec::new();

    let iso = dir.join(names.iso(ProductId::Release));
    let ukis = tempfile::tempdir().context("creating a folder for the live UKIs")?;
    for name in [&names.live_uki.live, &names.live_uki.emergency, &names.live_uki.debug] {
        let inside = format!("/{}/{name}", reciso::UKI_EFI_DIR);
        let out = ukis.path().join(name);
        let status = Command::new("xorriso")
            .args(["-osirrox", "on", "-indev"])
            .arg(&iso)
            .args(["-extract", &inside])
            .arg(&out)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .context("running xorriso to read the live UKIs")?;
        if !status.success() || !out.is_file() {
            bail!("{} has no {inside} (xorriso: {status})", iso.display());
        }
        let at = format!("{}:{inside}", iso.display());
        let cmdline = recuki::read_cmdline(&out)?;
        if let Some(word) = cmdline.split_whitespace().find(|word| word.starts_with("video=")) {
            found.push(format!("{at}: the command line forces a display mode ({word})"));
        }
        let initrd = recuki::read_section(&out, ".initrd")?
            .with_context(|| format!("{at} has no .initrd section, so its live initramfs cannot be checked"))?;
        let what = format!("{at} .initrd");
        for hook in recinit::live::test_hook_findings_in(&what, initrd.as_slice())
            .with_context(|| format!("reading the live initramfs in {what}"))?
        {
            found.push(format!("{what}: {hook}"));
        }
    }

    let overlay = Erofs(dir.join(&names.overlay));
    if !overlay.0.is_file() {
        bail!("{} has no overlay image {}", dir.display(), names.overlay);
    }
    for hook in overlay_findings(&overlay)? {
        found.push(format!("{}:/{hook}", overlay.0.display()));
    }
    Ok(found)
}

/// The test hooks in a live overlay: the serial test profile, and sshd
/// (any `sshd*` unit: `sshd.service`, `sshd.socket`, `sshd@.service`)
/// enabled in any systemd `.wants` directory or any OpenRC runlevel. Each
/// finding is the path inside the overlay, without its leading slash.
fn overlay_findings(overlay: &Erofs) -> Result<Vec<String>> {
    let mut found = Vec::new();
    let profile = "etc/profile.d/99-serial-test.sh";
    if overlay.exists(profile)? {
        found.push(format!("{profile}: the serial test profile"));
    }
    let mut enabling = Vec::new();
    for units in ["etc/systemd/system", "usr/lib/systemd/system"] {
        for (name, is_dir) in overlay.list(units)?.unwrap_or_default() {
            if is_dir && name.ends_with(".wants") {
                enabling.push(format!("{units}/{name}"));
            }
        }
    }
    for (name, is_dir) in overlay.list("etc/runlevels")?.unwrap_or_default() {
        if is_dir {
            enabling.push(format!("etc/runlevels/{name}"));
        }
    }
    for parent in enabling {
        for (name, _) in overlay.list(&parent)?.unwrap_or_default() {
            if name.starts_with("sshd") {
                found.push(format!("{parent}/{name}: sshd enabled in the live session"));
            }
        }
    }
    Ok(found)
}

/// An EROFS image, read with erofs-utils' `dump.erofs` (no mount, no root).
struct Erofs(std::path::PathBuf);

impl Erofs {
    /// `dump.erofs` on `path` (relative to the image root), with `--ls` when
    /// `list`; `None` when the image has no such path.
    fn dump(&self, path: &str, list: bool) -> Result<Option<String>> {
        let mut command = Command::new("dump.erofs");
        command.arg(format!("--path=/{path}"));
        if list {
            command.arg("--ls");
        }
        let output = command
            .arg(&self.0)
            .output()
            .context("running dump.erofs (erofs-utils) to read the overlay image")?;
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        if !stdout.starts_with("Path :") {
            let stderr = String::from_utf8_lossy(&output.stderr);
            if stderr.contains("read inode failed") || stderr.contains("No such file") {
                return Ok(None);
            }
            bail!(
                "dump.erofs could not read /{path} in {} ({}): {}",
                self.0.display(),
                output.status,
                stderr.trim()
            );
        }
        Ok(Some(stdout))
    }

    fn exists(&self, path: &str) -> Result<bool> {
        Ok(self.dump(path, false)?.is_some())
    }

    /// The entries of the directory `path` with whether each is a directory;
    /// `None` when the image has no such path.
    fn list(&self, path: &str) -> Result<Option<Vec<(String, bool)>>> {
        let Some(text) = self.dump(path, true)? else { return Ok(None) };
        let mut entries = Vec::new();
        // The table follows its header line, `NID TYPE FILENAME`.
        let table = text.lines().skip_while(|line| !line.trim_start().starts_with("NID ")).skip(1);
        for line in table {
            let mut words = line.split_whitespace();
            let (Some(_nid), Some(kind)) = (words.next(), words.next()) else { continue };
            let name = words.collect::<Vec<_>>().join(" ");
            if name.is_empty() || name == "." || name == ".." {
                continue;
            }
            // dump.erofs prints the file type (EROFS_FT_*): 2 is a directory.
            entries.push((name, kind == "2"));
        }
        Ok(Some(entries))
    }
}

/// The gate's text for `findings`, with the facts and the way forward.
pub fn refusal(variant: &Variant, findings: &[String]) -> String {
    format!(
        "Release media must not carry test hooks. Found:\n  - {}\nRebuild with `cargo xtask build release {}`. To \
         publish anyway, pass `{ALLOW_FLAG}`; the release notes must then say so.",
        findings.join("\n  - "),
        variant.id
    )
}

/// Fails unless the release ISO in `dir` is clean, or warns when the
/// override was given (`select_allow_test_hooks`). Returns whether the
/// medium carries test hooks.
pub fn check(variant: &Variant, dir: &Path) -> Result<bool> {
    let found = findings(variant, dir)?;
    if found.is_empty() {
        return Ok(false);
    }
    if ALLOW.load(std::sync::atomic::Ordering::SeqCst) {
        crate::tprintln!("warning: {ALLOW_FLAG}: {}", refusal(variant, &found));
        return Ok(true);
    }
    bail!("{}", refusal(variant, &found))
}
