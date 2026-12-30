//! The system's own programs as Recipe packages (docs/own-programs-as-packages.md,
//! sections 3 and 4). Each lives in its own repository, with its recipe `NAME.rhai`
//! beside its code. That recipe's version, address and checksum are left open, and
//! filled in here.
//!
//! For a system ([`add_to_system`], then [`Own::record`]): each program of [`PROGRAMS`]
//! is packed ([`archive`]), and its archive is unpacked into the base by its own filled
//! recipe, so a file has the same owner and mode in the base as in the package. The
//! archives stay beside the image (`programs/` of the system part and of the release's
//! directory): the recipes in that image name exactly these bytes. The filled recipes
//! go to the release's recipes, and `own-programs.json` says which file is whose.
//!
//! For the publisher of a program update: [`version`], [`archive`] and [`recipe`] give
//! the version, the archive (its `url` is where it has to be uploaded) and the filled
//! recipe for one system; for [`APPS`], [`version`] and [`fill`] with the desktop apps'
//! published archive.

use anyhow::{ensure, Context, Result};
use distro_contract::profile::InitSystem;
use distro_contract::{Variant, AB_DESKTOP_APP_FILES, BASE_DESKTOP_APP_FILES, MUTABLE_DESKTOP_APP_FILES};
use levitate_recipe::own_programs::{List, Placed, Program as Listed, LIST, SCHEMA_VERSION};
use levitate_recipe::sources::RELEASE_RECIPES;
use levitate_recipe::target;
use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use crate::pipeline::live_tools::{ToolLayer, LIVE_TOOLS};
use crate::process::Cmd;
use crate::recipe::{tools, Invocation};

/// Where a system part and a release's directory keep the programs' archives.
pub const ARCHIVES: &str = "programs";

/// Starts the computer: built and packed with recboot, and a file of the base.
const RECINIT_BOOT: &str = "usr/bin/recinit-boot";

/// A program that is part of every system.
pub struct Program {
    pub name: &'static str,
    /// Its crate, as `LIVE_TOOLS` names it.
    package: &'static str,
    /// Its repository, with `NAME.rhai`.
    pub folder: &'static str,
    /// Whether its files follow the init system: then there is an archive for each.
    by_init: bool,
    /// What `install-tools.rhai` makes with it that stays the base's own.
    base: &'static [&'static str],
}

const fn program(name: &'static str, folder: &'static str) -> Program {
    Program { name, package: name, folder, by_init: true, base: &[] }
}

pub const PROGRAMS: &[Program] = &[
    Program { by_init: false, ..program("recab", "tools/recab") },
    program("recagent", "tools/recagent"),
    Program { base: &[RECINIT_BOOT], ..program("recboot", "tools/recboot") },
    program("recguest", "tools/recguest"),
    Program {
        package: "levitate-recipe",
        by_init: false,
        // The runtime images with their references and the list of allowed ones, the
        // shipped catalog, the notice of every tool, and the places Recipe works in.
        base: &[
            "usr/share/recipe",
            "usr/libexec/recipe/runtime-images",
            "usr/share/licenses/levitate-tools",
            "var",
            "root",
        ],
        ..program("recipe", "tools/recipe")
    },
    program("recmcp", "tools/recmcp"),
    program("recupdate", "tools/recupdate"),
];

/// A desktop app that the installer puts on one kind of system.
pub struct App {
    pub name: &'static str,
    /// Its folder in `tools/gui/`, with `NAME.rhai`.
    part: &'static str,
    /// Its program, polkit action, menu entry and icon.
    files: &'static [&'static str],
}

pub const APPS: &[App] = &[
    App { name: "recab-gui", part: "recab", files: AB_DESKTOP_APP_FILES },
    App { name: "updater-gui", part: "updater", files: MUTABLE_DESKTOP_APP_FILES },
];

/// The recipe of the program or app `name`, as its repository has it: not filled in.
fn recipe_file(repo: &Path, name: &str) -> Result<PathBuf> {
    let folder = match (PROGRAMS.iter().find(|p| p.name == name), APPS.iter().find(|a| a.name == name)) {
        (Some(program), _) => PathBuf::from(program.folder),
        (None, Some(app)) => Path::new("tools/gui").join(app.part),
        (None, None) => anyhow::bail!("{name} is not one of the system's own programs"),
    };
    Ok(repo.join(folder).join(format!("{name}.rhai")))
}

/// The folder of the program `name` as `variant` has it: a system with the Blood tools has the port.
pub fn folder(variant: &Variant, name: &str) -> Result<String> {
    let program = PROGRAMS.iter().find(|p| p.name == name).with_context(|| format!("{name} is no program of its own"))?;
    if variant.contract.blood_tools {
        return tools::blood_folder(program.package).with_context(|| format!("{name} has no Blood port"));
    }
    Ok(program.folder.to_owned())
}

/// The version a `package.blood` gives its program.
pub fn blood_version(manifest: &str) -> Option<String> {
    let line = manifest.lines().find_map(|line| line.trim().strip_prefix("version:"))?;
    line.split('"').nth(1).filter(|version| !version.is_empty()).map(str::to_owned)
}

/// The version of the program or app `name` that `variant` has in this checkout: its
/// Cargo.toml's, or its package.blood's on a system with the Blood tools. An app has none of
/// its own: it is the time of the last commit that changed what the app is made of.
pub fn version(variant: &Variant, name: &str) -> Result<String> {
    let repo = &variant.repo_root;
    if let Some(app) = APPS.iter().find(|app| app.name == name) {
        let time = Cmd::new("git")
            .arg("-C")
            .arg(repo.join("tools/gui"))
            .args(["log", "-1", "--format=%cd", "--date=format-local:%Y.%m.%d.%H.%M", "--"])
            .args([app.part, "kit", "icons", "CMakeLists.txt"])
            .env("TZ", "UTC")
            .error_msg(format!("reading the version of {name} from tools/gui"))
            .run()?;
        let time = time.stdout.trim().to_string();
        ensure!(!time.is_empty(), "no commit of tools/gui changed {name}");
        return Ok(time);
    }
    if variant.contract.blood_tools {
        let manifest = repo.join(folder(variant, name)?).join("package.blood");
        let text = fs::read_to_string(&manifest).with_context(|| format!("reading {}", manifest.display()))?;
        return blood_version(&text).with_context(|| format!("{} has no version", manifest.display()));
    }
    let manifest = recipe_file(repo, name)?.with_file_name("Cargo.toml");
    let text = fs::read_to_string(&manifest).with_context(|| format!("reading {}", manifest.display()))?;
    let manifest_of: toml::Value = toml::from_str(&text).with_context(|| format!("parsing {}", manifest.display()))?;
    manifest_of["package"]["version"]
        .as_str()
        .map(str::to_owned)
        .with_context(|| format!("{} has no version of its own", manifest.display()))
}

/// A program's archive, and the address its recipe gets it from.
pub struct Archive {
    pub path: PathBuf,
    pub url: String,
    pub sha256: String,
}

/// Packs the program `name` for `variant`'s kind of system into the folder `dir`: the tree
/// its repository's README describes ("Package"). The same files give the same bytes,
/// and the address names those bytes, so it is known before anything is uploaded.
pub fn archive(variant: &Variant, name: &str, dir: &Path) -> Result<Archive> {
    let program = PROGRAMS.iter().find(|p| p.name == name).with_context(|| format!("{name} has no archive of its own"))?;
    pack(variant, program, &trees(variant, program)?, dir)
}

/// The filled recipe of the program `name` for `variant`, with the archive [`archive`] made.
pub fn recipe(variant: &Variant, name: &str, archive: &Archive) -> Result<String> {
    fill(variant, name, &version(variant, name)?, &archive.url, &archive.sha256)
}

/// The trees `install-tools.rhai` makes of `program`, one for each of its binaries.
fn trees(variant: &Variant, program: &Program) -> Result<Vec<PathBuf>> {
    LIVE_TOOLS
        .iter()
        .filter(|tool| tool.layer == ToolLayer::Rootfs && tool.package == program.package && tool.carried_by(variant))
        .map(|tool| {
            tools::build_system_tool_tree(variant, tool.package, tool.binary)
                .with_context(|| format!("preparing {} for {}", program.name, variant.id))
        })
        .collect()
}

fn below(path: &str, folders: &[&str]) -> bool {
    folders.iter().any(|folder| path.strip_prefix(folder).is_some_and(|rest| rest.is_empty() || rest.starts_with('/')))
}

fn pack(variant: &Variant, program: &Program, trees: &[PathBuf], dir: &Path) -> Result<Archive> {
    let repo = &variant.repo_root;
    let init = variant.contract.profile.init;
    let staging = tempfile::Builder::new().prefix("own-program-").tempdir()?;
    let root = staging.path();
    // Codex's settings name the system, and one archive serves every system of its init:
    // they lie apart, and the filled recipe takes this system's.
    let codex = "etc/codex";
    for tree in trees {
        place(tree, root, |path| path == RECINIT_BOOT || !(below(path, program.base) || below(path, &[codex])))?;
    }
    if program.name == "recmcp" {
        let text = fs::read_to_string(repo.join("tools/recmcp/system/etc/codex/config.toml.in"))
            .context("reading recmcp's settings for Codex")?;
        let systems: &[&str] = match init {
            InitSystem::Systemd => &["levitate", "ember", "bloodloss"],
            InitSystem::Openrc => &["acorn"],
        };
        for system in systems {
            let folder = root.join("codex").join(system);
            fs::create_dir_all(&folder)?;
            fs::write(folder.join("config.toml"), text.replace("@SYSTEM@", system))?;
        }
    }
    tools::add_licences(variant, program.package, &root.join("usr/share/licenses").join(program.name))?;
    // The owners and modes of what is installed are the recipe's to say.
    fs::remove_file(root.join(target::MANIFEST))?;
    crate::prebuilt::normalize_modes(root)?;

    fs::create_dir_all(dir)?;
    let file = if program.by_init { format!("{}-{}.tar.gz", program.name, init.as_str()) } else { format!("{}.tar.gz", program.name) };
    let path = dir.join(&file);
    crate::prebuilt::archive_tree(root, &path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644))?;
    let (sha256, _) = crate::prebuilt::sha256_file(&path)?;
    let url = format!(
        "https://github.com/{}/releases/download/own-{}-{}/{file}",
        crate::prebuilt::repository()?,
        program.name,
        &sha256[..16]
    );
    Ok(Archive { path, url, sha256 })
}

/// The recipe of the program or app `name` for `variant`, with its version and the address
/// and checksum of the source that has this address's file name. The source for the other C
/// library stays open: this system never reads it.
pub fn fill(variant: &Variant, name: &str, version: &str, url: &str, sha256: &str) -> Result<String> {
    let path = recipe_file(&variant.repo_root, name)?;
    let mut text = fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let once = |text: &str, open: &str, filled: &str| -> Result<String> {
        ensure!(text.matches(open).count() == 1, "{} does not have {open:?} once", path.display());
        Ok(text.replacen(open, filled, 1))
    };
    // The apps' recipes have one source for each C library, named after LevitateOS and
    // AcornOS; BLOODLOSS's archive takes the place of LevitateOS's.
    let file = match url.rsplit('/').next().unwrap_or_default() {
        "desktop-apps-bloodloss.tar.gz" => "desktop-apps-levitate.tar.gz",
        file => file,
    };
    text = once(&text, "version: \"0.0.0\"", &format!("version: \"{version}\""))?;
    let source = |url: &str, sha256: &str| format!("url: \"{url}\",\n        sha256: \"{sha256}\"");
    text = once(
        &text,
        &source(&format!("https://github.com/LevitateOS/prebuilt/releases/download/unfilled/{file}"), &"0".repeat(64)),
        &source(url, sha256),
    )?;
    if name == "recmcp" && variant.contract.profile.init == InitSystem::Systemd {
        let system = tools::recmcp_system_name(&variant.id)?;
        text = once(&text, "codex/@SYSTEM@/", &format!("codex/{system}/"))?;
    }
    Ok(text)
}

/// Copies from the tree `from` into the tree `into` what `wanted` names, with its recorded
/// owner and mode. A wanted folder gets the ones of `from`; one that only leads to a wanted
/// file is made when it is missing, and else stays as it is.
pub(crate) fn place(from: &Path, into: &Path, wanted: impl Fn(&str) -> bool) -> Result<()> {
    let incoming = target::load(from)?;
    let mut manifest = target::load(into)?;
    let entry_of = |path: &str| -> Result<target::Entry> {
        if let Some(entry) = incoming.entries.get(path) {
            return Ok(entry.clone());
        }
        let source = from.join(path);
        let meta = fs::symlink_metadata(&source)?;
        let link = if meta.is_symlink() {
            Some(fs::read_link(&source)?.to_str().context("a link's target is not UTF-8")?.to_owned())
        } else {
            None
        };
        Ok(target::Entry {
            kind: if meta.is_dir() { "dir" } else if meta.is_symlink() { "symlink" } else { "file" }.into(),
            mode: meta.permissions().mode() & 0o777,
            uid: 0,
            gid: 0,
            user: None,
            group: None,
            xattrs: Default::default(),
            link,
            sha256: None,
        })
    };
    for item in walkdir::WalkDir::new(from).follow_links(false).min_depth(1).sort_by_file_name() {
        let item = item?;
        let path = item.path().strip_prefix(from)?.to_str().context("a path of the tree is not UTF-8")?;
        if path == target::MANIFEST || !wanted(path) {
            continue;
        }
        let is_dir = item.file_type().is_dir();
        let mut folders: Vec<&Path> = Path::new(path).ancestors().skip(usize::from(!is_dir)).collect();
        folders.reverse();
        for folder in folders.into_iter().filter(|folder| !folder.as_os_str().is_empty()) {
            let dest = into.join(folder);
            let missing = match fs::symlink_metadata(&dest) {
                Ok(meta) => {
                    ensure!(meta.is_dir(), "/{} of {} is not a folder", folder.display(), into.display());
                    false
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
                Err(error) => return Err(error).with_context(|| format!("reading {}", dest.display())),
            };
            if missing {
                fs::create_dir(&dest).with_context(|| format!("creating {}", dest.display()))?;
            }
            if missing || folder == Path::new(path) {
                let name = folder.to_str().context("a path of the tree is not UTF-8")?;
                manifest.entries.insert(name.to_owned(), entry_of(name)?);
            }
        }
        if is_dir {
            continue;
        }
        let dest = into.join(path);
        if fs::symlink_metadata(&dest).is_ok() {
            fs::remove_file(&dest).with_context(|| format!("replacing {}", dest.display()))?;
        }
        if item.file_type().is_symlink() {
            std::os::unix::fs::symlink(fs::read_link(item.path())?, &dest)?;
        } else {
            levitate_recipe::fsx::copy_reflink(item.path(), &dest)
                .with_context(|| format!("copying {} to {}", item.path().display(), dest.display()))?;
            let mode = item.metadata()?.permissions().mode() & 0o777 | 0o600;
            fs::set_permissions(&dest, fs::Permissions::from_mode(mode))?;
        }
        manifest.entries.insert(path.to_owned(), entry_of(path)?);
    }
    target::save(into, &manifest)
}

/// Unpacks `archive` by the filled recipe `text` of the program `name`, for the system
/// `rootfs`, and returns the tree Recipe would install.
fn unpack(variant: &Variant, rootfs: &Path, name: &str, text: &str, archive: &Archive) -> Result<PathBuf> {
    let repo = &variant.repo_root;
    let work = crate::recipe::recipe_work_dir(repo, &variant.id)?.join("own-programs").join(name);
    let (recipes, cache) = (work.join("recipes"), work.join("cache"));
    for folder in [&recipes, &cache] {
        if folder.exists() {
            fs::remove_dir_all(folder).with_context(|| format!("clearing {}", folder.display()))?;
        }
    }
    fs::create_dir_all(&recipes)?;
    fs::create_dir_all(cache.join("sha256"))?;
    let recipe = recipes.join(format!("{name}.rhai"));
    fs::write(&recipe, text)?;
    // The address does not exist yet: Recipe takes a source from its cache first.
    fs::copy(&archive.path, cache.join("sha256").join(&archive.sha256))?;
    Invocation::new(repo, "install", &recipe, work.join("recipe"))
        .recipes_path(&recipes)
        .env(levitate_recipe::clibrary::ROOT_ENV, rootfs)
        .env("RECIPE_CACHE_DIR", &cache)
        .discard_superseded()
        .run()
        .with_context(|| format!("unpacking {name} by its recipe"))?
        .directory("system")
}

/// The files and links of the tree `root`, sorted.
fn files_of(root: &Path) -> Result<Vec<String>> {
    let mut files = Vec::new();
    for item in walkdir::WalkDir::new(root).follow_links(false).min_depth(1) {
        let item = item?;
        let path = item.path().strip_prefix(root)?.to_str().context("a path of the tree is not UTF-8")?;
        if !item.file_type().is_dir() && path != target::MANIFEST {
            files.push(path.to_owned());
        }
    }
    files.sort();
    Ok(files)
}

/// A program of a system, and its filled recipe.
struct Filled {
    name: &'static str,
    version: String,
    recipe: String,
    files: Vec<String>,
    for_1_3: Option<Placed>,
}

/// The system's own programs, as [`add_to_system`] put them into a base.
pub(crate) struct Own(Vec<Filled>);

/// Puts the system's own programs into the system tree `rootfs`, and their archives into
/// the folder [`ARCHIVES`] of `part`. On a system with a desktop also the programs and polkit
/// actions of the apps, for the systems that come from 1.3 (`crate::base_apps`).
pub(crate) fn add_to_system(variant: &Variant, rootfs: &Path, part: &Path) -> Result<Own> {
    let repo = &variant.repo_root;
    let mut own = Vec::new();
    for program in PROGRAMS {
        let trees = trees(variant, program)?;
        for tree in &trees {
            place(tree, rootfs, |path| below(path, program.base))?;
        }
        let archive = pack(variant, program, &trees, &part.join(ARCHIVES))
            .with_context(|| format!("packing {} for {}", program.name, variant.id))?;
        let recipe = recipe(variant, program.name, &archive)?;
        let tree = unpack(variant, rootfs, program.name, &recipe, &archive)?;
        let files = files_of(&tree)?;
        let taken: BTreeSet<&str> = files.iter().map(String::as_str).collect();
        place(&tree, rootfs, |path| taken.contains(path))?;
        own.push(Filled { name: program.name, version: version(variant, program.name)?, recipe, files, for_1_3: None });
    }
    tools::add_release_keys(repo, rootfs)?;
    if variant.contract.profile.has_desktop() {
        crate::base_apps::add_to_system(variant, rootfs)
            .with_context(|| format!("adding the recab app's and the Updater's programs to the {} system", variant.id))?;
        own.extend(apps(variant)?);
    }
    Ok(Own(own))
}

/// The two apps, with the desktop apps' archive that `recipes/rec-apps.rhai` (or
/// `recipes/rec-apps-bloodloss.rhai` on a Blood-tools system) pins: the default software
/// set brings it already.
fn apps(variant: &Variant) -> Result<Vec<Filled>> {
    let repo = &variant.repo_root;
    let recipe = if variant.contract.blood_tools { "recipes/rec-apps-bloodloss.rhai" } else { "recipes/rec-apps.rhai" };
    let rec_apps = fs::read_to_string(repo.join(recipe)).with_context(|| format!("reading {recipe}"))?;
    let libc = crate::default_set::libc_name(variant.contract.profile.libc);
    let sources = crate::default_set::sources_of(&rec_apps, libc);
    let [(sha256, url)] = sources.as_slice() else {
        anyhow::bail!("{recipe} has {} sources for {libc}, not one", sources.len());
    };
    APPS.iter()
        .map(|app| {
            let version = version(variant, app.name)?;
            let (held, placed): (Vec<&str>, Vec<&str>) = app.files.iter().partition(|file| BASE_DESKTOP_APP_FILES.contains(file));
            let placed = |end: &str| -> Result<String> {
                let file = placed.iter().find(|file| file.ends_with(end));
                Ok(file.with_context(|| format!("{} has no {end} file", app.name))?.to_string())
            };
            Ok(Filled {
                name: app.name,
                recipe: fill(variant, app.name, &version, url, sha256)?,
                version,
                files: held.into_iter().map(str::to_owned).collect(),
                for_1_3: Some(Placed { menu_entry: placed(".desktop")?, icon: placed(".svg")? }),
            })
        })
        .collect()
}

impl Own {
    /// Puts the filled recipes with the release's recipes of `rootfs`, and writes the list
    /// of the system's own programs. After `update_release::add_release_recipes`, before
    /// `record_base`: all of it is the base's.
    pub(crate) fn record(self, rootfs: &Path) -> Result<()> {
        let folder = rootfs.join(RELEASE_RECIPES);
        let mut programs = Vec::new();
        for program in self.0 {
            let path = folder.join(format!("{}.rhai", program.name));
            ensure!(!path.exists(), "recipes/ has a {}.rhai too: that program's recipe is its own repository's", program.name);
            crate::update_release::write_base_file(&path, program.recipe.as_bytes())?;
            let declaration = levitate_recipe::needs::declaration(&path, Some(&folder))
                .with_context(|| format!("reading the filled recipe of {}", program.name))?;
            programs.push(Listed {
                name: program.name.to_owned(),
                version: program.version,
                recipe_digest: declaration.producer_digest()?,
                files: program.files,
                for_1_3: program.for_1_3,
            });
        }
        write_list(rootfs, &List { schema_version: SCHEMA_VERSION, programs })
    }
}

/// Writes `list` into the system tree `rootfs`, read back as Recipe reads it.
pub(crate) fn write_list(rootfs: &Path, list: &List) -> Result<()> {
    let mut text = serde_json::to_string_pretty(list)?;
    text.push('\n');
    List::parse(&text).context("the list of the system's own programs is not usable")?;
    crate::update_release::write_base_file(&rootfs.join(LIST), text.as_bytes())
}
