//! The system rootfs source: the base system, the tree made from the base
//! lock's packages (the unpack store and composition, `crate::compose`; the
//! package-effects recipe) and configured by its rootfs recipe, with the
//! identity, setup program and root effects recipe the builder gives it.
//! Nothing above the base is in it: the default software set is installed
//! through Recipe during the installation (docs/product-handoff.md 2.4).
use anyhow::{bail, Context, Result};
use distro_contract::profile::{Flavour, InitSystem};
use distro_contract::{ConformanceContract, Variant};
use distro_profile::PackageBackend;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::compose;
use crate::core_utilities;
use crate::pipeline::configured;
use crate::pipeline::paths::resolve_repo_path;
use crate::recipe::rootfs_source::{
    lock_rows, materialize_rootfs_from_recipe, preseed_inputs, RootfsSourceRecipeSpec,
};
use crate::recipe::Invocation;
use crate::sudo_rs;

/// The system's `/etc/os-release`: its identity and distro profile, from the
/// contract. The system recipe writes it (`installed-system.rhai`). `LOGO`
/// names the icon the base installs the variant's mark as
/// (`distributor-logo-<os_id>`); `HOME_URL`, `BUG_REPORT_URL`, `SUPPORT_URL`
/// and `SUPPORT_END` are there when the OS sets them.
pub(crate) fn os_release(contract: &ConformanceContract) -> String {
    let identity = &contract.identity;
    let quoted = |value: &str| {
        let mut text = String::from("\"");
        for c in value.chars() {
            if matches!(c, '"' | '\\' | '$' | '`') {
                text.push('\\');
            }
            text.push(c);
        }
        text + "\""
    };
    let url = |name: &str, value: &Option<String>| {
        value.as_deref().map(|url| format!("{name}={}\n", quoted(url))).unwrap_or_default()
    };
    let urls = [
        url("HOME_URL", &identity.home_url),
        url("BUG_REPORT_URL", &identity.bug_report_url),
        url("SUPPORT_URL", &identity.support_url),
        url("SUPPORT_END", &identity.support_end),
    ]
    .concat();
    format!(
        "NAME={}\nID={}\nVERSION_ID={}\nVERSION={}\nPRETTY_NAME={}\nLOGO=distributor-logo-{}\n{}{}",
        quoted(&identity.os_name),
        identity.os_id,
        quoted(&identity.os_version),
        quoted(&identity.os_version),
        quoted(&identity.os_name),
        identity.os_id,
        urls,
        contract.profile.os_release_lines(),
    )
}

/// Adds input `name`; the builder and the preseed each name their own.
fn add_input(inputs: &mut BTreeMap<String, PathBuf>, name: &str, path: PathBuf) -> Result<()> {
    if inputs.insert(name.to_string(), path).is_some() {
        bail!("the rootfs recipe's input {name} is given twice");
    }
    Ok(())
}

/// The preseed recipe that downloads `flavour`'s lock: the base lock, which
/// the system image is made of, or the desktop lock (what the group recipes
/// pin beyond the base), which fills the release medium's package cache.
pub fn preseed_recipe(variant: &Variant, flavour: Flavour) -> PathBuf {
    let contract = &variant.contract;
    resolve_repo_path(
        &variant.repo_root,
        match flavour {
            Flavour::Base => &contract.sources.rootfs_source.preseed_recipe_script,
            Flavour::Desktop => &contract.desktop.preseed_recipe_script,
        },
    )
}

/// The preseed recipe that downloads the apps-build lock (what compiling the
/// desktop apps needs beyond the base), and the recipe that makes the root
/// they are compiled in. `None` for headless variants (`profile.desktop = "none"`).
pub fn apps_build_preseed_recipe(variant: &Variant) -> Option<PathBuf> {
    variant
        .contract
        .desktop
        .apps_build_preseed_recipe_script
        .as_deref()
        .map(|path| resolve_repo_path(&variant.repo_root, path))
}

pub fn apps_build_root_recipe(variant: &Variant) -> Option<PathBuf> {
    variant
        .contract
        .desktop
        .apps_build_root_recipe_script
        .as_deref()
        .map(|path| resolve_repo_path(&variant.repo_root, path))
}

/// Acquires the base lock the system build reads, before it reads its
/// recorded inputs. Recipe's readiness checks make a preseed whose lock and
/// recipe are unchanged a quick no-op; only `artifact preseed-rootfs-source
/// --refresh` re-acquires.
pub fn acquire_locks(variant: &Variant) -> Result<()> {
    use crate::recipe::rootfs_source::preseed_rootfs_source;
    let (repo, id) = (&variant.repo_root, &variant.id);
    preseed_rootfs_source(repo, id, &preseed_recipe(variant, Flavour::Base), Flavour::Base, false)
        .with_context(|| format!("acquiring the base package lock for '{id}'"))?;
    Ok(())
}

/// The package-effects step's recipe for each package backend and RPM
/// upstream: the composed packages with what their scripts would have done.
/// The Fedora and Rocky recipes share their effects (`rpm-effects.rhai`)
/// and differ only in the lock they verify against.
const FEDORA_RPM_EFFECTS_RECIPE: &str = "distro/builder/os-recipes/fedora-rpm-package-effects.rhai";
const BLOODLOSS_RPM_EFFECTS_RECIPE: &str = "distro/builder/os-recipes/bloodloss-rpm-package-effects.rhai";
const ROCKY_RPM_EFFECTS_RECIPE: &str = "distro/builder/os-recipes/rocky-rpm-package-effects.rhai";
const APK_EFFECTS_RECIPE: &str = "distro/builder/os-recipes/alpine-apk-package-effects.rhai";

/// The root effects recipe the base ships at `usr/lib/recipe/effects.rhai`:
/// Recipe runs it after every system change to rebuild the whole-root caches
/// (README of tools/recipe, "Root effects"). One recipe serves both package
/// backends: it finds the root's own tools and library directories itself.
pub(crate) const ROOT_EFFECTS_RECIPE: &str = "distro/builder/os-recipes/root-effects.rhai";

/// The system tree, in four steps, each cached by what determines it:
///
/// 1. **packages**: LevitateOS unpacks the base lock's RPMs the unpack store
///    lacks (`fedora-rpm-unpack.rhai`, in shards at once; `crate::compose`);
///    AcornOS installs its base lock's APKs (`alpine-apk-base-tree.rhai`).
/// 2. **compose** (LevitateOS): the base lock's packages composed on the host.
/// 3. **package effects** (`<backend>-package-effects.rhai`): the composed
///    tree with what the packages' scripts would have done and
///    the Rust core utilities (`crate::core_utilities`) in place
///    of the GNU ones, on LevitateOS and EmberOS sudo-rs
///    (`crate::sudo_rs`) in place of C sudo, and sudo's settings for the
///    person's AI. Its inputs are the packages and
///    those programs only.
/// 4. **system configuration** (the variant's rootfs recipe, over
///    `rootfs-producer.rhai`): that tree configured as the installable
///    system, with the root effects recipe, and the capability check.
///    Returns the tree it publishes.
///
/// A configuration change reruns step 4 only.
pub fn materialize_rootfs_source(variant: &Variant) -> Result<PathBuf> {
    acquire_locks(variant)?;
    let repo = &variant.repo_root;
    let id = &variant.id;
    let source = &variant.contract.sources.rootfs_source;
    let recipe = resolve_repo_path(repo, &source.recipe_script);
    let work = distro_contract::runs::rootfs_source_work_dir(repo, id);
    let rendered = work.join("builder-inputs");
    fs::create_dir_all(&rendered)
        .with_context(|| format!("creating {}", rendered.display()))?;
    let base_preseed = preseed_recipe(variant, Flavour::Base);
    let effects_recipe = repo.join(match variant.contract.profile.packages {
        PackageBackend::Rpm => {
            if variant.id == "bloodloss" {
                BLOODLOSS_RPM_EFFECTS_RECIPE
            } else {
                match variant
                    .contract
                    .sources
                    .rootfs_source
                    .base
                    .upstream(PackageBackend::Rpm)
                {
                    distro_contract::PackageUpstream::Rocky => ROCKY_RPM_EFFECTS_RECIPE,
                    _ => FEDORA_RPM_EFFECTS_RECIPE,
                }
            }
        }
        PackageBackend::Apk => APK_EFFECTS_RECIPE,
    });
    // The licence files (AcornOS: harvested from the source bundles; the
    // gate of `licence_files` stops here) and their index.
    let licences = crate::licence_files::harvest(variant)?;
    let texts = system_texts(variant, &licences.records)?;
    let seq = crate::timeline::Seq::new();
    let step = |what: &str| {
        crate::tprintln!("[rootfs:{id}] {what}");
        seq.step(what);
    };

    // The configured tree comes from the store when nothing it is made from
    // changed (`configured`).
    let mut configured = configured::Entry::new(
        repo,
        configured_fields(variant, &base_preseed, &effects_recipe, &recipe, &texts, &licences.digest)?,
    )?;
    if let Some(tree) = configured.reuse_or_lock()? {
        step(&format!("configured tree {} reused", configured.short()));
        seq.finish();
        return Ok(tree);
    }

    // 1 and 2: the locked packages as one tree.
    let mut effects_inputs = BTreeMap::new();
    let view = match variant.contract.profile.packages {
        PackageBackend::Rpm => {
            step("unpacking the locked packages (fedora-rpm-unpack.rhai)");
            let rows = lock_rows(&base_preseed)?;
            let preseed_dirs: Vec<PathBuf> =
                preseed_inputs(repo, id, &base_preseed, Flavour::Base)?.into_values().collect();
            let packages = compose::package_files(repo, &rows, &preseed_dirs)?;
            let unpacked = compose::unpack(repo, &packages)
                .with_context(|| format!("unpacking the {id} packages"))?;
            step("composing the system tree");
            let composed = compose::compose(repo, &unpacked)?;
            compose::input_view(repo, &composed)?
        }
        PackageBackend::Apk => {
            step("installing the base tree (alpine-apk-base-tree.rhai)");
            for (name, path) in preseed_inputs(repo, id, &base_preseed, Flavour::Base)? {
                add_input(&mut effects_inputs, &name, path)?;
            }
            let apks = effects_inputs
                .get("apks")
                .context("the base preseed publishes no apks directory")?
                .clone();
            let archive = compose::apk_base_tree(repo, id, &apks)?;
            let rows = lock_rows(&base_preseed)?;
            compose::archive_view(repo, &archive, &rows)?
        }
    };

    // 3: the packages' effects.
    step(&format!("package effects ({})", file_name(&effects_recipe)?));
    add_input(&mut effects_inputs, "composed", view.path().to_path_buf())?;
    for (name, path) in core_utilities::payload(repo, variant, &work)? {
        add_input(&mut effects_inputs, name, path)?;
    }
    for (name, path) in sudo_rs::payload(repo, variant, &work)? {
        add_input(&mut effects_inputs, name, path)?;
    }
    let mut invocation = Invocation::new(repo, "install", &effects_recipe, work.join(stem(&effects_recipe)?));
    for (name, path) in &effects_inputs {
        invocation = invocation.input(name, path);
    }
    let system = invocation
        .run()
        .with_context(|| format!("applying the {id} packages' effects"))?
        .file("tree")
        .with_context(|| format!("package-effects recipe '{}' output contract", effects_recipe.display()))?;
    drop(view);

    // 4: the system configuration.
    step(&format!("system configuration ({})", file_name(&recipe)?));
    let mut inputs = BTreeMap::new();
    add_input(&mut inputs, "system", system)?;
    for (name, text) in &texts {
        let path = rendered.join(name);
        fs::write(&path, text).with_context(|| format!("writing {}", path.display()))?;
        add_input(&mut inputs, name, path)?;
    }
    for (name, file) in distro_contract::branding_files(variant.contract.profile.has_desktop()) {
        add_input(&mut inputs, name, variant.path(file))?;
    }
    add_input(&mut inputs, "licence_files", licences.dir.clone())?;
    let build_dir = work.join(stem(&recipe)?);
    fs::create_dir_all(&build_dir)
        .with_context(|| format!("creating {}", build_dir.display()))?;
    let rootfs = materialize_rootfs_from_recipe(
        repo,
        &build_dir,
        &RootfsSourceRecipeSpec {
            recipe_script: recipe,
            inputs,
        },
    )
    .with_context(|| format!("materializing the {id} rootfs source"))?;
    step(&format!("storing the configured tree {}", configured.short()));
    let tree = configured.store(&rootfs)?;
    seq.finish();
    Ok(tree)
}

/// What the system recipe installs from the builder: the setup program, on
/// OpenRC the program that records crashes, the system's identity, its licence
/// index (`licence_records`, from `licence_files::harvest`) and the root
/// effects recipe. Each text is a field of the configured tree's key.
fn system_texts(variant: &Variant, licence_records: &str) -> Result<Vec<(&'static str, String)>> {
    let privilege = variant.contract.profile.privilege;
    let effects = variant.repo_root.join(ROOT_EFFECTS_RECIPE);
    let mut texts = vec![
        ("system_setup", crate::guest::render(&crate::guest::SYSTEM_SETUP, &[])?),
        ("os_release", os_release(&variant.contract)),
        ("licenses", crate::source_offer::licenses_text(variant)?),
        ("license_texts", licence_records.to_string()),
        ("capabilities", distro_contract::capabilities_text().to_string()),
        ("admin_rule_file", privilege.admin_rule_file().to_string()),
        ("admin_rule", privilege.admin_rule()),
        (
            "root_effects",
            fs::read_to_string(&effects).with_context(|| format!("reading {}", effects.display()))?,
        ),
    ];
    // systemd has its own (systemd-coredump).
    if variant.contract.profile.init == InitSystem::Openrc {
        texts.push(("crash_record", crate::guest::render(&crate::guest::CRASH_RECORD, &[])?));
    }
    Ok(texts)
}

/// The fields of the configured tree's key: everything steps 1 to 4 read,
/// and no more (see `configured`).
fn configured_fields(
    variant: &Variant,
    base_preseed: &Path,
    effects_recipe: &Path,
    recipe: &Path,
    texts: &[(&'static str, String)],
    licence_files: &str,
) -> Result<Vec<(String, String)>> {
    use sha2::{Digest, Sha256};
    let repo = &variant.repo_root;
    let sha256 = |bytes: &[u8]| Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect::<String>();
    let mut fields = vec![("distro".to_string(), variant.id.clone())];
    let rows = lock_rows(base_preseed)?;
    let text: String = rows.iter().map(|row| format!("{} {}\n", row.sha256, row.id)).collect();
    fields.push(("lock-base".to_string(), sha256(text.as_bytes())));
    match variant.contract.profile.packages {
        PackageBackend::Rpm => {
            fields.push(("backend".into(), "rpm".into()));
            fields.push((
                "unpack-recipe".into(),
                compose::recipe_identity(repo, &repo.join(compose::RPM_UNPACK_RECIPE))?,
            ));
            fields.push(("unpack-format".into(), compose::UNPACK_FORMAT.to_string()));
            fields.push(("compose-format".into(), compose::COMPOSE_FORMAT.to_string()));
        }
        PackageBackend::Apk => {
            fields.push(("backend".into(), "apk".into()));
            fields.push((
                "base-tree-recipe".into(),
                compose::recipe_identity(repo, &repo.join(compose::APK_BASE_TREE_RECIPE))?,
            ));
        }
    }
    fields.push(("effects-recipe".into(), compose::recipe_identity(repo, effects_recipe)?));
    fields.extend(core_utilities::key_fields(repo, variant)?);
    fields.extend(sudo_rs::key_fields(repo, variant)?);
    fields.push(("system-recipe".into(), compose::recipe_identity(repo, recipe)?));
    for (name, text) in texts {
        fields.push((format!("text-{name}"), sha256(text.as_bytes())));
    }
    // The `licence_files` input: its file list and bytes.
    fields.push(("licence-files".into(), licence_files.to_string()));
    for (name, file) in distro_contract::branding_files(variant.contract.profile.has_desktop()) {
        fields.push((format!("branding-{name}"), crate::prebuilt::file_digest(&variant.path(file))?));
    }
    fields.push(("behaviour".into(), crate::prebuilt::behaviour()));
    // The images steps 1, 3 and 4 run in: a field for each image one of
    // their recipes asks for (`recipe::RunImages`).
    let first = repo.join(match variant.contract.profile.packages {
        PackageBackend::Rpm => compose::RPM_UNPACK_RECIPE,
        PackageBackend::Apk => compose::APK_BASE_TREE_RECIPE,
    });
    let images = crate::recipe::RunImages::of(repo, &[&first, effects_recipe, recipe])?;
    for (name, reference) in images.key_fields(repo, "compiler-image", "minimal-image")? {
        fields.push((name.into(), reference));
    }
    if crate::recipe::exact_identity() {
        fields.push(("declared".into(), levitate_recipe::identity::declared()));
        fields.push(("recipe-cli".into(), crate::parts::file_sha256(crate::recipe::binary(repo)?)?.0));
        fields.push(("ginux-tools".into(), crate::recipe::ginux::tools(repo)?.digest()?));
    }
    Ok(fields)
}

/// A recipe's file stem, for its work directory.
fn stem(recipe: &Path) -> Result<&str> {
    recipe
        .file_stem()
        .and_then(|stem| stem.to_str())
        .filter(|stem| !stem.is_empty())
        .with_context(|| format!("recipe '{}' has no file name", recipe.display()))
}

fn file_name(recipe: &Path) -> Result<&str> {
    recipe
        .file_name()
        .and_then(|name| name.to_str())
        .with_context(|| format!("recipe '{}' has no file name", recipe.display()))
}
