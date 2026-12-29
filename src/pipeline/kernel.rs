//! The kernel of a variant, owned here: its pin (read from the kernel recipe),
//! the bundle layout, its kconfig, and the one Recipe invocation that installs
//! or checks it. xtask and the release build call these functions.

use anyhow::{bail, Context, Result};
use distro_contract::Variant;
use std::path::{Path, PathBuf};

use crate::recipe::{recipe_work_dir, Invocation, RecipeResult};
use distro_contract::runs::kernel_dir;

/// The kernel recipes, relative to the repo root.
const RECIPES: &str = "distro/builder/os-recipes";
/// The pins and the bundle rules both kernel recipes import.
const METADATA: &str = "kernel/metadata.rhai";
/// The kernel configuration every variant shares; the variant's own `kconfig`
/// (options of its kernel line only) is applied after it.
const SHARED_KCONFIG: &str = "distro/variants/_shared/kconfig";

/// `kernel.release` under the kernel output directory.
pub const KERNEL_RELEASE_PATH: &str = "kernel-build/include/config/kernel.release";
/// The kernel image under the kernel output directory.
pub const KERNEL_IMAGE_PATH: &str = "staging/boot/vmlinuz";
/// The directory under the kernel output directory that holds `<kernel.release>/`
/// with the modules (`/usr/lib/modules` in the image).
pub const KERNEL_MODULES_DIR: &str = "staging/usr/lib/modules";

/// A variant's kernel as `kernel/metadata.rhai` pins it.
#[derive(Debug, Clone)]
pub struct KernelPin {
    /// The kernel.org version, e.g. `6.12.116`.
    pub version: String,
    /// `-<variant id>`.
    pub localversion: String,
    /// The exact `kernel.release` the pin builds: version and localversion.
    pub release: String,
    /// The sha256 of the version's kernel.org source tarball.
    pub sha256: String,
}

/// Where `install` gets the kernel.
#[derive(Debug, Clone)]
pub enum Source {
    /// The published prebuilt bundle (`linux-prebuilt.rhai`).
    Prebuilt,
    /// A source build (`linux.rhai`, over `linux-source.rhai` and
    /// `linux-compile.rhai`).
    Compile,
}

/// What `.artifacts/kernel/<id>/current` holds.
#[derive(Debug, Clone)]
pub enum KernelStatus {
    /// The pinned kernel; its release.
    Ready(String),
    /// No kernel, and why.
    Missing(String),
    /// A kernel that is not the pinned one, and why.
    Mismatch(String),
}

/// The kernel recipes' Rhai: the pin table and the bundle rules, evaluated with
/// the few Recipe helpers they use (Recipe itself is not needed for these).
struct Metadata {
    engine: rhai::Engine,
    ast: rhai::AST,
}

impl Metadata {
    fn load(repo_root: &Path) -> Result<Self> {
        let path = repo_root.join(RECIPES).join(METADATA);
        let mut engine = rhai::Engine::new();
        engine
            .register_fn("join_path", |a: &str, b: &str| {
                Path::new(a).join(b).to_string_lossy().into_owned()
            })
            .register_fn("is_file", |p: &str| Path::new(p).is_file())
            .register_fn("is_dir", |p: &str| Path::new(p).is_dir())
            .register_fn("read_file_or_empty", |p: &str| {
                std::fs::read_to_string(p).unwrap_or_default()
            })
            .register_fn("trim", |s: &str| s.trim().to_string());
        let ast = engine
            .compile_file(path.clone())
            .map_err(|e| anyhow::anyhow!("{e}"))
            .with_context(|| format!("reading the kernel pins in {}", path.display()))?;
        Ok(Self { engine, ast })
    }

    fn call<T: rhai::Variant + Clone>(&self, name: &str, args: impl rhai::FuncArgs) -> Result<T> {
        self.engine
            .call_fn::<T>(&mut rhai::Scope::new(), &self.ast, name, args)
            .map_err(|e| anyhow::anyhow!("{METADATA} {name}: {e}"))
    }

    /// The variant's pin, as the map the recipes use and as a [`KernelPin`].
    fn spec(&self, variant: &Variant) -> Result<(rhai::Map, KernelPin)> {
        let target = variant.kernel_variant_id();
        let spec: rhai::Map = self.call("source_spec", (target.to_string(),))?;
        let field = |name: &str| -> Result<String> {
            spec.get(name)
                .and_then(|v| v.clone().into_string().ok())
                .with_context(|| format!("{METADATA} source_spec has no string '{name}'"))
        };
        let line = field("line")?;
        let declared = variant.contract.profile.kernel_line.as_str();
        if line != declared {
            bail!(
                "{METADATA} pins {target} to the '{line}' kernel line, but {}'s distro.toml [profile] kernel_line is '{declared}'",
                variant.id
            );
        }
        let pin = KernelPin {
            version: field("version")?,
            localversion: field("localversion")?,
            release: field("release")?,
            sha256: field("sha256")?,
        };
        Ok((spec, pin))
    }
}

/// The variant's kernel pin.
pub fn pin(variant: &Variant) -> Result<KernelPin> {
    Ok(Metadata::load(&variant.repo_root)?.spec(variant)?.1)
}

/// The kernel.org URL of the source tarball the variant's pin names
/// (`source_layout` in the kernel metadata), for the release's source list.
pub fn source_tarball_url(variant: &Variant) -> Result<String> {
    let layout: rhai::Map =
        Metadata::load(&variant.repo_root)?.call("source_layout", (variant.kernel_variant_id().to_string(),))?;
    layout
        .get("tarball_url")
        .and_then(|v| v.clone().into_string().ok())
        .with_context(|| format!("{METADATA} source_layout has no string 'tarball_url'"))
}

/// What the variant's kernel output directory holds, by the kernel recipes'
/// own bundle rule. Reads files only: no Recipe run, no privileges.
pub fn status(variant: &Variant) -> Result<KernelStatus> {
    check_bundle(variant, &kernel_dir(&variant.repo_root, variant.kernel_variant_id()))
}

/// The builder's own check of the kernel bundle behind `current` (the kernel
/// image and the modules inside it), by `bundle_mismatch` in the kernel
/// metadata. The bundle is the kernel recipes' one output.
fn check_bundle(variant: &Variant, current: &Path) -> Result<KernelStatus> {
    let metadata = Metadata::load(&variant.repo_root)?;
    let (spec, pin) = metadata.spec(variant)?;
    if std::fs::symlink_metadata(current).is_err() {
        return Ok(KernelStatus::Missing(format!(
            "{} does not exist",
            current.display()
        )));
    }
    let root = bundle_root(current)?;
    let root = root
        .to_str()
        .context("the kernel output path is not UTF-8")?
        .to_owned();
    let mismatch: String = metadata.call("bundle_mismatch", (root, spec))?;
    Ok(if mismatch.is_empty() {
        KernelStatus::Ready(pin.release)
    } else if !current.join(KERNEL_RELEASE_PATH).is_file() {
        KernelStatus::Missing(mismatch)
    } else {
        KernelStatus::Mismatch(mismatch)
    })
}

/// Install the variant's kernel from `source` (again, with `force`) and select
/// it as its kernel output directory. Returns the installed release.
pub fn install(variant: &Variant, source: &Source, force: bool) -> Result<String> {
    if let Some(from) = &variant.contract.kernel_from {
        bail!(
            "{} uses {from}'s kernel unchanged (kernel_from = \"{from}\"); build or install {from}'s kernel instead",
            variant.id
        );
    }
    let repo_root = &variant.repo_root;
    let current = kernel_dir(repo_root, &variant.id);
    let kconfig = merged_kconfig(variant)?;
    let target = existing_bundle(&current)?;
    let release = pin(variant)?.release;
    // The bundle `cargo xtask kernel publish` left on this machine: the recipe
    // takes it as `kernel_archive` (checked against the pinned digest) instead
    // of downloading the same file.
    let published = repo_root
        .join(".artifacts/kernel")
        .join(&variant.id)
        .join(&release)
        .join("dist")
        .join(format!("{}-{release}-runtime.tar.xz", variant.id));
    let mut inputs: Vec<(&str, &Path)> = Vec::new();
    let recipe = match source {
        Source::Prebuilt => {
            inputs.push(("kconfig", &kconfig));
            if let Some(target) = &target {
                inputs.push(("target", target));
            }
            if published.is_file() {
                inputs.push(("kernel_archive", &published));
            }
            "linux-prebuilt.rhai"
        }
        // `linux` installs what its dependency `linux-compile` compiled from
        // what `linux-source` unpacked; the kconfig is linux-compile's. The
        // previous bundle seeds both linux-compile (its kernel-build kept when
        // configured from the same kconfig) and linux (kept when it already
        // holds that build, installed).
        Source::Compile => {
            inputs.push(("linux-compile::kconfig", &kconfig));
            if let Some(target) = &target {
                inputs.push(("linux-compile::target", target));
                inputs.push(("target", target));
            }
            "linux.rhai"
        }
    };
    let result = run(variant, recipe, &inputs, force)?;
    crate::recipe::linux::select_kernel_bundle(&result, &current)?;
    // The release is the builder's own pin; the bundle must hold that kernel.
    match check_bundle(variant, &current)? {
        KernelStatus::Ready(release) => Ok(release),
        KernelStatus::Missing(why) | KernelStatus::Mismatch(why) => {
            bail!("the {} kernel bundle is not the pinned kernel: {why}", variant.id)
        }
    }
}

/// Check that `kernel_output_dir` holds the variant's kernel (the release
/// build's check: it never builds a kernel). The builder reads the bundle
/// itself; no Recipe run.
pub fn check_kernel_installed(variant: &Variant, kernel_output_dir: &Path) -> Result<()> {
    match check_bundle(variant, kernel_output_dir)? {
        KernelStatus::Ready(_) => Ok(()),
        KernelStatus::Missing(why) | KernelStatus::Mismatch(why) => {
            bail!("the {} kernel is not installed: {why}", variant.id)
        }
    }
}

fn run(
    variant: &Variant,
    recipe: &str,
    inputs: &[(&str, &Path)],
    redo: bool,
) -> Result<RecipeResult> {
    let repo_root = &variant.repo_root;
    let mut invocation = Invocation::new(
        repo_root,
        "install",
        repo_root.join(RECIPES).join(recipe),
        recipe_work_dir(repo_root, &variant.id)?,
    )
    .define("KERNEL_TARGET", &variant.id)
    .jobs(crate::recipe::default_build_jobs())
    .redo(redo);
    for (name, path) in inputs {
        invocation = invocation.input(name, path);
    }
    invocation.run()
}

/// The bundle behind the kernel output directory, a symlink to it: Recipe
/// stages only real files and directories.
fn bundle_root(current: &Path) -> Result<PathBuf> {
    std::fs::canonicalize(current)
        .with_context(|| format!("resolving the kernel output {}", current.display()))
}

/// The bundle behind `current`, or `None` when there is no kernel output yet.
fn existing_bundle(current: &Path) -> Result<Option<PathBuf>> {
    if std::fs::symlink_metadata(current).is_err() {
        return Ok(None);
    }
    bundle_root(current).map(Some)
}

/// The kernel configuration of the variant: the shared kconfig, then the
/// variant's own. A symbol set in both keeps only the variant's line (the
/// last one, in its place): the variant's kconfig may override a shared
/// value, and the dropped-options check then sees only the winning value
/// instead of failing on the superseded shared line.
pub fn kconfig_text(variant: &Variant) -> Result<String> {
    let variant_kconfig = match &variant.contract.kernel_from {
        Some(from) => distro_contract::load(&variant.repo_root, from)?.path("kconfig"),
        None => variant.path("kconfig"),
    };
    let mut lines: Vec<String> = Vec::new();
    for path in [variant.repo_root.join(SHARED_KCONFIG), variant_kconfig] {
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        // A symbol set twice in one fragment is a mistake, not an override:
        // fail here instead of letting the last line silently win below.
        // `# CONFIG_X is not set` beside `CONFIG_X=y` counts as set twice.
        // (The variant's kconfig overriding a shared value stays allowed.)
        let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
        for name in text.lines().filter_map(kconfig_symbol) {
            if !seen.insert(name) {
                bail!(
                    "{} sets CONFIG_{name} twice; keep one line per symbol in a fragment",
                    path.display()
                );
            }
        }
        lines.extend(text.lines().map(str::to_owned));
    }
    // The index of each symbol's last CONFIG_ line. `# ... is not set` lines
    // stay out of the merge, so the text (and the kernel's key) is unchanged.
    let mut last: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for (index, line) in lines.iter().enumerate() {
        if let Some(name) = kconfig_symbol(line).filter(|_| line.trim_start().starts_with("CONFIG_")) {
            last.insert(name, index);
        }
    }
    let mut text = String::new();
    for (index, line) in lines.iter().enumerate() {
        if let Some(name) = kconfig_symbol(line).filter(|_| line.trim_start().starts_with("CONFIG_")) {
            if last.get(name) != Some(&index) {
                continue;
            }
        }
        text.push_str(line);
        text.push('\n');
    }
    Ok(text)
}

/// The symbol a kconfig line sets: `CONFIG_X=value` or `# CONFIG_X is not set`.
fn kconfig_symbol(line: &str) -> Option<&str> {
    let line = line.trim();
    if let Some(rest) = line.strip_prefix("CONFIG_") {
        return rest.split('=').next().map(str::trim);
    }
    line.strip_prefix("# CONFIG_")?
        .strip_suffix(" is not set")
        .map(str::trim)
}

/// Every `CONFIG_X=value` line of `kconfig` (the variant's kernel
/// configuration, [`kconfig_text`]) that the built kernel configuration
/// `config` (a `.config`) does not have, each with what it got instead. A
/// `=n` line is met by an unset option.
pub fn kconfig_dropped(kconfig: &str, config: &str) -> Result<Vec<String>> {
    let have: std::collections::HashMap<&str, &str> = config
        .lines()
        .filter(|line| line.starts_with("CONFIG_"))
        .filter_map(|line| line.split_once('='))
        .collect();
    let mut dropped = Vec::new();
    for line in kconfig.lines().map(str::trim).filter(|line| line.starts_with("CONFIG_")) {
        let Some((name, want)) = line.split_once('=') else {
            bail!("kconfig line is not CONFIG_X=value: '{line}'");
        };
        let ok = match have.get(name) {
            Some(got) => *got == want,
            None => want == "n",
        };
        if !ok {
            dropped.push(format!("{line} (got {})", have.get(name).copied().unwrap_or("unset")));
        }
    }
    Ok(dropped)
}

/// The built configuration in a kernel bundle, relative to its root.
pub const KERNEL_CONFIG_PATH: &str = "kernel-build/.config";

/// The override of [`check_release_kconfig`]: build the release with a kernel
/// whose configuration lacks options of the variant's kconfig.
pub const ALLOW_KCONFIG_DRIFT_FLAG: &str = "--allow-kconfig-drift";

static ALLOW_KCONFIG_DRIFT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Lets this build go on with a kernel that lacks kconfig options
/// ([`ALLOW_KCONFIG_DRIFT_FLAG`]): [`check_release_kconfig`] warns instead of
/// failing.
pub fn select_allow_kconfig_drift() {
    ALLOW_KCONFIG_DRIFT.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// Fails unless the kernel installed at `kernel` (`runs::kernel_dir`) was
/// built with every option of the variant's kconfig. A kconfig change (such
/// as the console fonts the release relies on, once `video=` is gone) only
/// reaches a release once the kernel is rebuilt and republished; the release
/// build runs this so a stale prebuilt kernel cannot ship quietly.
pub fn check_release_kconfig(variant: &Variant, kernel: &Path) -> Result<()> {
    let path = kernel.join(KERNEL_CONFIG_PATH);
    let config = std::fs::read_to_string(&path).with_context(|| {
        format!(
            "reading the installed kernel's configuration {}; republish the kernel with `cargo xtask kernel publish {}`",
            path.display(),
            variant.id
        )
    })?;
    let dropped = kconfig_dropped(&kconfig_text(variant)?, &config)?;
    if dropped.is_empty() {
        return Ok(());
    }
    let message = format!(
        "the installed {} kernel ({}) was built without {} option(s) of the kconfig ({SHARED_KCONFIG} and the \
         variant's kconfig): {}. Rebuild and republish it with `cargo xtask kernel publish {}`, then install it; to \
         build the release with this kernel anyway, pass `{ALLOW_KCONFIG_DRIFT_FLAG}`.",
        variant.id,
        path.display(),
        dropped.len(),
        dropped.join(", "),
        variant.id
    );
    if ALLOW_KCONFIG_DRIFT.load(std::sync::atomic::Ordering::SeqCst) {
        crate::tprintln!("warning: {ALLOW_KCONFIG_DRIFT_FLAG}: {message}");
        return Ok(());
    }
    bail!("{message}")
}

/// The kconfig the recipes are given: [`kconfig_text`], written to the
/// variant's recipe work directory.
fn merged_kconfig(variant: &Variant) -> Result<PathBuf> {
    let text = kconfig_text(variant)?;
    let work = recipe_work_dir(&variant.repo_root, &variant.id)?;
    std::fs::create_dir_all(&work).with_context(|| format!("creating {}", work.display()))?;
    let path = work.join("kconfig");
    std::fs::write(&path, text).with_context(|| format!("writing {}", path.display()))?;
    Ok(path)
}
