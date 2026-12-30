//! Explicit offline source preparation and managed producers for live tools.
use anyhow::{bail, Context, Result};
use distro_contract::Variant;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::process::Cmd;

/// Recipe's guard, compiled with `recipe` from the levitate-recipe crate.
const RECIPE_GUARD: &str = "recipe-ginux-guard";

/// Implementation backend that supplies a tool package's canonical `Family::Tools` prebuilt.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Backend {
    Rust,
    #[allow(dead_code)] // Flipped per tool when a Blood port is promoted to Family::Tools.
    Blood,
}

/// Blood port metadata attached to a [`ToolSpec`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct BloodSpec {
    /// Logical prebuilt name under `Family::Blood` (e.g. `"ab"`, `"agent"`).
    pub(crate) name: &'static str,
    /// Package directories under `blood/` included in the source closure.
    pub(crate) dirs: &'static [&'static str],
    /// `(entry, canonical_bin_name)` pairs compiled by `blood-tool.rhai`.
    pub(crate) entries: &'static [(&'static str, &'static str)],
}

/// Declaration of a live tool package and its optional Blood port.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ToolSpec {
    pub(crate) package: &'static str,
    pub(crate) crate_dir: &'static str,
    /// Canonical binary names (the first is the package's default).
    pub(crate) binaries: &'static [&'static str],
    pub(crate) backend: Backend,
    pub(crate) blood: Option<BloodSpec>,
}

/// The live tools `os-recipes/install-tools.rhai` builds: package, crate directory,
/// binaries (the first is the package's default), promoted backend, and optional Blood port.
/// Flipping `backend` from `Backend::Rust` to `Backend::Blood` promotes that tool into
/// `Family::Tools` for all distros and automatically retires its `Family::Blood` entry.
const TOOLS: &[ToolSpec] = &[
    ToolSpec {
        package: "recpart",
        crate_dir: "tools/recpart",
        binaries: &["recpart"],
        backend: Backend::Rust,
        blood: Some(BloodSpec {
            name: "part",
            dirs: &["part"],
            entries: &[("part.main", "recpart")],
        }),
    },
    ToolSpec {
        package: "recstrap",
        crate_dir: "tools/recstrap",
        binaries: &["recstrap", "recchroot", "recfstab", "recsetup"],
        backend: Backend::Rust,
        blood: Some(BloodSpec {
            name: "strap",
            dirs: &["strap", "fstab"],
            entries: &[
                ("strap.main", "recstrap"),
                ("chroot.main", "recchroot"),
                ("fstab.main", "recfstab"),
                ("setup.main", "recsetup"),
            ],
        }),
    },
    ToolSpec {
        package: "recab",
        crate_dir: "tools/recab",
        binaries: &["recab"],
        backend: Backend::Rust,
        blood: Some(BloodSpec {
            name: "ab",
            dirs: &["ab"],
            entries: &[("ab.main", "recab")],
        }),
    },
    ToolSpec {
        package: "recboot",
        crate_dir: "tools/recboot",
        binaries: &["recboot", "recinit-boot", "rec-power"],
        backend: Backend::Rust,
        blood: Some(BloodSpec {
            name: "boot",
            dirs: &["boot", "power"],
            entries: &[
                ("boot.main", "recboot"),
                ("init_boot.main", "recinit-boot"),
                ("power.main", "rec-power"),
            ],
        }),
    },
    ToolSpec {
        package: "recguest",
        crate_dir: "tools/recguest",
        binaries: &["recguest"],
        backend: Backend::Rust,
        blood: Some(BloodSpec {
            name: "guest",
            dirs: &["guest"],
            entries: &[("guest.main", "recguest")],
        }),
    },
    ToolSpec {
        package: "recupdate",
        crate_dir: "tools/recupdate",
        binaries: &["recupdate"],
        backend: Backend::Rust,
        blood: Some(BloodSpec {
            name: "update",
            dirs: &["update"],
            entries: &[("update.main", "recupdate")],
        }),
    },
    ToolSpec {
        package: "recmcp",
        crate_dir: "tools/recmcp",
        binaries: &["recmcp"],
        backend: Backend::Rust,
        blood: Some(BloodSpec {
            name: "mcp",
            dirs: &["mcp"],
            entries: &[("mcp.main", "recmcp")],
        }),
    },
    ToolSpec {
        package: "recweb",
        crate_dir: "tools/recweb",
        binaries: &["recweb"],
        backend: Backend::Rust,
        blood: Some(BloodSpec {
            name: "web",
            dirs: &["web"],
            entries: &[("web.main", "recweb")],
        }),
    },
    ToolSpec {
        package: "recfirewall",
        crate_dir: "tools/recfirewall",
        binaries: &["recfirewall"],
        backend: Backend::Rust,
        blood: Some(BloodSpec {
            name: "firewall",
            dirs: &["firewall"],
            entries: &[("firewall.main", "recfirewall")],
        }),
    },
    // The person's AI mark (docs/ai-accounts.md): the command, the launcher it asks, the
    // first program of a mark, and the check sudo's PAM stack asks.
    ToolSpec {
        package: "recagent",
        crate_dir: "tools/recagent",
        binaries: &["recagent", "recagent-check", "recagent-launcher", "recagent-start"],
        backend: Backend::Rust,
        blood: Some(BloodSpec {
            name: "agent",
            dirs: &["agent"],
            entries: &[
                ("agent.main", "recagent"),
                ("agent_check.main", "recagent-check"),
                ("agent_launcher.main", "recagent-launcher"),
                ("agent_start.main", "recagent-start"),
            ],
        }),
    },
    // The guard is the one program Recipe's sudoers rule names; it ships in
    // the same package (`install-tools.rhai`, input `recipe_guard`).
    ToolSpec {
        package: "levitate-recipe",
        crate_dir: "tools/recipe",
        binaries: &["recipe", RECIPE_GUARD],
        backend: Backend::Rust,
        blood: Some(BloodSpec {
            name: "recipe",
            dirs: &["recipe"],
            entries: &[
                ("recipe.main", "recipe"),
                ("recipe_guard.main", RECIPE_GUARD),
            ],
        }),
    },
    ToolSpec {
        package: "install-split-pane",
        crate_dir: "distro/builder/install-split-pane",
        binaries: &["install-split"],
        backend: Backend::Rust,
        blood: Some(BloodSpec {
            name: "install-split",
            dirs: &["install-split"],
            entries: &[("install_split.main", "install-split")],
        }),
    },
];

/// Files a tool's prebuilt carries beside its programs and notice, as paths in
/// the prepared source: a file of the crate (`tools/<crate>/...`) or of the
/// source's `notice/` folder. The archive holds each flat, under its file name.
/// They are part of the source closure, so they count towards the key. recweb's
/// and recfirewall's are what the recipes `web-console` and `firewall` install
/// besides the program.
const TOOL_EXTRAS: &[(&str, &[&str])] = &[
    (
        "recweb",
        &[
            "tools/recweb/data/recweb.firewalld.xml",
            "tools/recweb/data/recweb.service",
            "tools/recweb/data/recweb.socket",
            "tools/recweb/data/recweb.sysusers",
            "notice/LICENSE-MIT",
            "notice/LICENSE-APACHE",
        ],
    ),
    (
        "recfirewall",
        &[
            "tools/recfirewall/data/recfirewall.toml",
            "tools/recfirewall/data/recfirewall.service",
            "tools/recfirewall/data/recfirewall.openrc",
            "tools/recfirewall/data/org.levitateos.recfirewall.policy",
            "notice/LICENSE-MIT",
            "notice/LICENSE-APACHE",
        ],
    ),
];

fn tool_extras(package: &str) -> &'static [&'static str] {
    TOOL_EXTRAS.iter().find(|(name, _)| *name == package).map_or(&[], |(_, files)| *files)
}

/// Cargo features of a tool's build. recmcp in a full system is built with
/// its `system` operations; AcornOCI's own recipe builds it without them.
const TOOL_FEATURES: &[(&str, &[&str])] = &[("recmcp", &["system"])];

fn tool_features(package: &str) -> &'static [&'static str] {
    TOOL_FEATURES.iter().find(|(name, _)| *name == package).map_or(&[], |(_, features)| *features)
}

/// Tracked source files of a crate that are not copied into its prebuilt
/// archive but must be in its prepared source closure and key: files read at
/// compile time through a `macro_rules!` expansion the source scanner cannot
/// expand (recmcp's `skills/` tree). Keyed by a crate directory relative to
/// the repository, so it also covers the crate as a dependency of another
/// tool (recweb's closure contains tools/recmcp).
const SOURCE_EXTRAS: &[(&str, &[&str])] = &[("tools/recmcp", &["skills"])];

fn source_extras(repo: &Path, relative: &Path) -> Result<Vec<String>> {
    let Some((_, paths)) = SOURCE_EXTRAS.iter().find(|(dir, _)| Path::new(dir) == relative) else {
        return Ok(Vec::new());
    };
    let crate_root = repo.join(relative);
    let mut files = Vec::new();
    for path in *paths {
        let listing = Cmd::new("git")
            .arg("-C")
            .arg(&crate_root)
            .args(["ls-files", "-z", "--"])
            .arg(path)
            .error_msg(format!("listing source files under '{}' of {}", path, relative.display()))
            .run()?;
        for name in listing.stdout.split('\0').filter(|name| !name.is_empty()) {
            if fs::symlink_metadata(crate_root.join(name)).is_ok() {
                files.push(name.to_string());
            }
        }
    }
    Ok(files)
}

/// The file name an extra has in the prebuilt.
fn extra_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Licence texts a tool embeds that are not crates (`NoticeSpec::components`).
fn tool_components(repo: &Path, package: &str) -> Result<Vec<crate::notices::Entry>> {
    if package != "recweb" {
        return Ok(Vec::new());
    }
    let text = |file: &str, from: &str| -> Result<crate::notices::Text> {
        let path = repo.join("tools/recweb/web").join(from);
        let body = fs::read_to_string(&path).with_context(|| format!("reading '{}'", path.display()))?;
        Ok(crate::notices::Text { file: file.into(), body })
    };
    let xterm = "https://github.com/xtermjs/xterm.js";
    Ok(vec![
        crate::notices::Entry {
            name: "Noto Sans and Noto Sans Mono (fonts, tools/recweb/web/fonts)".into(),
            version: "variable weight, Latin, Greek and Cyrillic cut".into(),
            licence: "OFL-1.1".into(),
            repository: "https://github.com/google/fonts".into(),
            notes: vec!["Embedded in the program as woff2 files and served to the browser.".into()],
            texts: vec![text("OFL.txt", "fonts/OFL.txt")?],
        },
        crate::notices::Entry {
            name: "htmx.org (tools/recweb/web/vendor)".into(),
            version: "2.0.11".into(),
            licence: "0BSD".into(),
            repository: "https://github.com/bigskysoftware/htmx".into(),
            notes: vec!["Embedded in the program and served to the browser.".into()],
            texts: vec![text("LICENSE-htmx", "vendor/LICENSE-htmx")?],
        },
        crate::notices::Entry {
            name: "htmx-ext-sse (tools/recweb/web/vendor)".into(),
            version: "2.2.4".into(),
            licence: "0BSD".into(),
            repository: "https://github.com/bigskysoftware/htmx-extensions".into(),
            notes: vec!["Embedded in the program and served to the browser.".into()],
            texts: vec![text("LICENSE-htmx-ext-sse", "vendor/LICENSE-htmx-ext-sse")?],
        },
        crate::notices::Entry {
            name: "@xterm/xterm (tools/recweb/web/vendor)".into(),
            version: "6.0.0".into(),
            licence: "MIT".into(),
            repository: xterm.into(),
            notes: vec!["Embedded in the program and served to the browser.".into()],
            texts: vec![text("LICENSE-xterm", "vendor/LICENSE-xterm")?],
        },
        crate::notices::Entry {
            name: "@xterm/addon-fit (tools/recweb/web/vendor)".into(),
            version: "0.11.0".into(),
            licence: "MIT".into(),
            repository: xterm.into(),
            notes: vec!["Embedded in the program and served to the browser.".into()],
            texts: vec![text("LICENSE-addon-fit", "vendor/LICENSE-addon-fit")?],
        },
    ])
}

/// Every tool package with a prebuilt (`prebuilt list`).
pub fn tool_packages() -> Vec<&'static str> {
    TOOLS.iter().map(|spec| spec.package).collect()
}

/// Standalone Blood ports that have no `Family::Tools` counterpart (because the
/// Rust versions are linked into `distro-builder` or compiled per-distro in
/// `login-screen`). `release-key` is intentionally omitted: the real release
/// key is only used with the Rust tool.
struct BloodStandaloneSpec {
    blood: BloodSpec,
    binaries: &'static [&'static str],
}

const BLOOD_STANDALONE: &[BloodStandaloneSpec] = &[
    BloodStandaloneSpec {
        blood: BloodSpec {
            name: "init",
            dirs: &["init"],
            entries: &[("init.main", "recinit")],
        },
        binaries: &["recinit"],
    },
    BloodStandaloneSpec {
        blood: BloodSpec {
            name: "iso",
            dirs: &["iso"],
            entries: &[("iso.main", "reciso")],
        },
        binaries: &["reciso"],
    },
    BloodStandaloneSpec {
        blood: BloodSpec {
            name: "login",
            dirs: &["login"],
            entries: &[
                ("logind.main", "reclogind"),
                ("login_greeter.main", "reclogin-greeter"),
                ("login_page.main", "reclogin-page"),
            ],
        },
        binaries: &["reclogind", "reclogin-greeter", "reclogin-page"],
    },
];

/// Resolved target for a Blood build (either paired with a `ToolSpec` or standalone).
struct BloodTarget<'a> {
    name: &'a str,
    package: &'a str,
    binaries: &'a [&'a str],
    blood: &'a BloodSpec,
    extras: &'static [&'static str],
}

/// Every unpromoted Blood port with a `Family::Blood` prebuilt (`prebuilt list`).
/// Once a tool's `backend` flips to `Backend::Blood`, it leaves this list and
/// ships solely under `Family::Tools`. Includes standalone ports (`init`, `iso`,
/// `login`), excluding `release-key`.
/// The folder of the Blood port of a live tool's `package` (`blood/ab` of `recab`).
pub fn blood_folder(package: &str) -> Option<String> {
    let blood = TOOLS.iter().find(|spec| spec.package == package)?.blood.as_ref()?;
    Some(format!("blood/{}", blood.name))
}

pub fn blood_packages() -> Vec<&'static str> {
    TOOLS
        .iter()
        .filter(|spec| spec.backend == Backend::Rust)
        .filter_map(|spec| spec.blood.as_ref().map(|blood| blood.name))
        .chain(BLOOD_STANDALONE.iter().map(|spec| spec.blood.name))
        .collect()
}

fn tool_spec(package: &str) -> Result<&'static ToolSpec> {
    TOOLS
        .iter()
        .find(|spec| spec.package == package)
        .with_context(|| format!("no live tool declared for package {package}"))
}

fn blood_tool(name: &str) -> Result<BloodTarget<'static>> {
    if let Some(spec) = TOOLS
        .iter()
        .find(|spec| spec.blood.as_ref().is_some_and(|blood| blood.name == name))
    {
        if spec.backend == Backend::Blood {
            bail!(
                "blood/{name} was promoted to tools/{}; use family 'tools' name '{}' instead",
                spec.package,
                spec.package
            );
        }
        let blood = spec.blood.as_ref().expect("matched blood spec");
        return Ok(BloodTarget {
            name: blood.name,
            package: spec.package,
            binaries: spec.binaries,
            blood,
            extras: tool_extras(spec.package),
        });
    }
    if let Some(standalone) = BLOOD_STANDALONE.iter().find(|spec| spec.blood.name == name) {
        return Ok(BloodTarget {
            name: standalone.blood.name,
            package: standalone.blood.name,
            binaries: standalone.binaries,
            blood: &standalone.blood,
            extras: &[],
        });
    }
    bail!("no Blood port declared for '{name}'")
}

fn tool(package: &str) -> Result<(&'static str, &'static str, &'static [&'static str])> {
    let spec = tool_spec(package)?;
    Ok((spec.package, spec.crate_dir, spec.binaries))
}

/// Prepare only the selected production crate and its local dependencies in a
/// temporary directory. Cargo resolves/prunes the copied workspace lock
/// offline; every selected dependency must remain an exact member of the
/// original lock.
pub fn prepare_tool_source(repo: &Path, package: &str) -> Result<tempfile::TempDir> {
    let source = tempfile::Builder::new()
        .prefix("recipe-tool-source-")
        .tempdir()?;
    prepare_tool_source_at(repo, package, source.path())?;
    Ok(source)
}

/// Prepare the source closure of `package` at `output`, which must not exist:
/// it is built beside `output` and renamed into place, so `output` is either
/// complete or absent.
pub fn prepare_tool_source_into(repo: &Path, package: &str, output: &Path) -> Result<()> {
    match fs::symlink_metadata(output) {
        Ok(_) => bail!("source output already exists: {}", output.display()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(error).with_context(|| format!("checking '{}'", output.display()))
        }
    }
    let parent = output
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent).with_context(|| format!("creating '{}'", parent.display()))?;
    let pending = tempfile::Builder::new()
        .prefix(".source-")
        .tempdir_in(parent)?;
    prepare_tool_source_at(repo, package, pending.path())?;
    let pending = pending.keep();
    if let Err(error) = fs::rename(&pending, output) {
        let _ = fs::remove_dir_all(&pending);
        return Err(error).with_context(|| format!("moving the source into '{}'", output.display()));
    }
    Ok(())
}

fn prepare_tool_source_at(repo: &Path, package: &str, source: &Path) -> Result<()> {
    let (_, relative, binaries) = tool(package)?;
    let notice = NoticeSpec {
        title: format!("{package} ({})", binaries.join(", ")),
        static_musl: true,
        preface: Vec::new(),
        components: tool_components(repo, package)?,
    };
    let extra: Vec<String> = tool_extras(package)
        .iter()
        .filter_map(|path| Path::new(path).strip_prefix(relative).ok())
        .map(|path| path.display().to_string())
        .collect();
    let features: Vec<String> = tool_features(package).iter().map(|feature| feature.to_string()).collect();
    prepare_crate_source_at(repo, Path::new(relative), &[], &extra, source, &notice, &features)
        .with_context(|| format!("preparing the offline source closure for {package}"))
}

/// What the third-party notice a prepared source carries (`notice/`, see
/// [`crate::notices`]) says about its programs.
pub(crate) struct NoticeSpec {
    /// The programs, as the notice's title names them.
    pub(crate) title: String,
    /// A static musl program links musl: the notice lists it.
    pub(crate) static_musl: bool,
    /// Lines under the title.
    pub(crate) preface: Vec<String>,
    /// Components that are not crates (fonts, scripts the program embeds).
    pub(crate) components: Vec<crate::notices::Entry>,
}

/// The crates.io crates the binaries of `package` (the crate of the prepared
/// source at `source`) link, from its `Cargo.lock` and `vendor/` folder.
fn closure_notice(repo: &Path, source: &Path, package: &str, title: &str) -> Result<crate::notices::Notice> {
    let mut notice = crate::notices::Notice::new(title);
    notice.add_workspace(repo, &source.join("Cargo.toml"), Some(&source.join("vendor")), &[package])?;
    Ok(notice)
}

/// The image's `levitate-tools` notice: every workspace tool the live medium and
/// the systems it installs carry ([`TOOLS`], recab included), each from its own
/// prepared source closure, with Rust's standard library and musl. It is
/// installed with the rootfs tools (in the levitate-recipe tree), so every base
/// carries it, also for the tools that only the live medium has.
pub fn tools_notice(repo: &Path) -> Result<crate::notices::Notice> {
    tool_notice(repo, &tool_packages(), "LevitateOS tools")
}

/// The notice of the tool `packages`, titled `name` and the binaries.
pub fn tool_notice(repo: &Path, packages: &[&str], name: &str) -> Result<crate::notices::Notice> {
    let mut binaries = Vec::new();
    for package in packages {
        binaries.extend(tool(package)?.2.iter().copied());
    }
    let title = format!("{name} ({})", binaries.join(", "));
    let mut notice = crate::notices::Notice::new(&title);
    for package in packages {
        if tool_spec(package)?.backend == Backend::Blood {
            continue;
        }
        let source = prepare_tool_source(repo, package)?;
        notice.merge(closure_notice(repo, source.path(), package, &title)?);
    }
    notice.add_rust_std(repo)?;
    notice.add_musl(repo)?;
    Ok(notice)
}

/// [`prepare_tool_source`] for any workspace crate, named by its directory
/// relative to the repository: the crate and its local dependencies (each
/// only its `Cargo.toml`, `src/` and what `src/` embeds, see
/// [`copy_crate_files`]), a one-member workspace that inherits the entries of
/// the root's `[workspace.package]` and `[workspace.dependencies]` those
/// crates use, the root's `Cargo.lock` pruned to the crate's closure, and
/// every crates.io dependency vendored under `vendor/` with
/// `.cargo/config.toml` pointing there (`/inputs/source/vendor`). Compiling it
/// needs no network: `cargo build --locked --offline`. `extra` names further
/// files of the crate itself (relative to its directory) that the recipe
/// reads. The login screen (`crate::login_screen`), which is not a static
/// tool, is prepared this way. The source also carries `notice/`: the
/// third-party notice of the crate's binaries ([`crate::notices`], as `notice`
/// describes them) with the project's licence files, so the notice is part of
/// the source closure and of every key that hashes it. `also` names further crates
/// compiled from the same source (recsecret's PAM module), as members of that workspace;
/// their crates.io dependencies must be among the first one's, whose notice covers both.
pub(crate) fn prepare_crate_source(
    repo: &Path,
    relative: &Path,
    also: &[&str],
    extra: &[String],
    notice: &NoticeSpec,
) -> Result<tempfile::TempDir> {
    let source = tempfile::Builder::new()
        .prefix("recipe-crate-source-")
        .tempdir()?;
    prepare_crate_source_at(repo, relative, also, extra, source.path(), notice, &[])
        .with_context(|| format!("preparing the offline source closure of {}", relative.display()))?;
    Ok(source)
}

fn prepare_crate_source_at(
    repo: &Path,
    relative: &Path,
    also: &[&str],
    extra: &[String],
    source: &Path,
    notice: &NoticeSpec,
    features: &[String],
) -> Result<()> {
    let repo = repo.canonicalize()?;
    let relative = repo
        .join(relative)
        .canonicalize()?
        .strip_prefix(&repo)
        .context("the crate is outside the selected repository")?
        .to_path_buf();
    let root_manifest: toml::Value = toml::from_str(&fs::read_to_string(repo.join("Cargo.toml"))?)?;
    let root_workspace = root_manifest.get("workspace");
    let workspace_dependencies = root_workspace
        .and_then(|w| w.get("dependencies"))
        .and_then(toml::Value::as_table);
    let closure = resolve_closure(&repo, &relative, also, workspace_dependencies, features)?;
    for (dir, manifest) in &closure {
        let output = source.join(dir);
        let mut crate_extra: Vec<String> = if *dir == relative { extra.to_vec() } else { Vec::new() };
        crate_extra.extend(source_extras(&repo, dir)?);
        copy_crate_files(&repo.join(dir), &output, &crate_extra)?;
        fs::write(output.join("Cargo.toml"), toml::to_string(manifest)?)?;
    }
    let mut workspace = toml::map::Map::new();
    workspace.insert("resolver".into(), "2".into());
    let mut members = vec![relative.to_string_lossy().to_string()];
    members.extend(also.iter().map(|dir| dir.to_string()));
    workspace.insert("members".into(), members.clone().into());
    workspace.insert("default-members".into(), members.into());
    // Inherited package fields and dependencies (`x.workspace = true`) resolve
    // against the same entries as in the repository; only the entries the
    // closure's crates inherit are carried, so an unrelated workspace
    // dependency changes no key.
    let (package_fields, dependency_names, lints) = inherited_workspace_entries(closure.values());
    for (table, wanted) in [("package", &package_fields), ("dependencies", &dependency_names)] {
        if let Some(entries) = root_workspace.and_then(|w| w.get(table)).and_then(toml::Value::as_table) {
            let kept: toml::map::Map<String, toml::Value> = entries
                .iter()
                .filter(|(name, _)| wanted.contains(*name))
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect();
            if let Some(missing) = wanted.iter().find(|name| !kept.contains_key(*name)) {
                bail!("a crate of the closure inherits workspace.{table}.{missing}, which the root manifest does not declare");
            }
            if !kept.is_empty() {
                workspace.insert(table.into(), toml::Value::Table(kept));
            }
        } else if let Some(missing) = wanted.iter().next() {
            bail!("a crate of the closure inherits workspace.{table}.{missing}, but the root manifest has no [workspace.{table}]");
        }
    }
    if lints {
        let value = root_workspace
            .and_then(|w| w.get("lints"))
            .context("a crate of the closure inherits [workspace.lints], which the root manifest does not declare")?;
        workspace.insert("lints".into(), value.clone());
    }
    let mut root_doc = toml::map::Map::new();
    root_doc.insert("workspace".into(), toml::Value::Table(workspace));
    if let Some(release) = root_manifest
        .get("profile")
        .and_then(|p| p.get("release"))
    {
        let mut profile = toml::map::Map::new();
        profile.insert("release".into(), release.clone());
        root_doc.insert("profile".into(), toml::Value::Table(profile));
    }
    let workspace_toml = toml::to_string(&toml::Value::Table(root_doc))?;
    fs::write(source.join("Cargo.toml"), &workspace_toml)?;
    let original_lock = fs::read_to_string(repo.join("Cargo.lock"))?;
    fs::write(source.join("Cargo.lock"), &original_lock)?;
    vendor_closure_cached(&repo, &relative, &workspace_toml, &original_lock, &closure, source)?;
    let selected_lock = fs::read_to_string(source.join("Cargo.lock"))?;
    let unexpected: Vec<_> = locked_packages(&selected_lock)?
        .difference(&locked_packages(&original_lock)?)
        .cloned()
        .collect();
    if !unexpected.is_empty() {
        bail!("source closure selected dependencies outside the workspace lock: {unexpected:?}");
    }
    fs::create_dir_all(source.join(".cargo"))?;
    fs::write(source.join(".cargo/config.toml"),
        "[source.crates-io]\nreplace-with = \"vendored-sources\"\n[source.vendored-sources]\ndirectory = \"/inputs/source/vendor\"\n[net]\noffline = true\n")?;
    let package = closure
        .get(&relative)
        .and_then(|manifest| manifest.get("package"))
        .and_then(|package| package.get("name"))
        .and_then(toml::Value::as_str)
        .with_context(|| format!("'{}' has no package name", relative.join("Cargo.toml").display()))?;
    let mut written = closure_notice(&repo, source, package, &notice.title)?;
    for line in &notice.preface {
        written.note(line);
    }
    for entry in &notice.components {
        written.add_fixed(entry.clone());
    }
    written.add_rust_std(&repo)?;
    if notice.static_musl {
        written.add_musl(&repo)?;
    }
    crate::notices::write_dir(&repo, &source.join(crate::notices::NOTICE_DIR), &written)?;
    // The key hashes modes: the same on every machine, whatever its umask.
    // `vendor/` is normalized before entering the shared hardlink cache so we
    // never `chmod` shared cache inodes concurrently.
    normalize_non_vendor_modes(source)?;
    Ok(())
}

fn normalize_non_vendor_modes(source: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        if entry.file_name() == "vendor" {
            continue;
        }
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path)?;
        if metadata.is_dir() {
            if metadata.permissions().mode() & 0o7777 != 0o755 {
                fs::set_permissions(&path, fs::Permissions::from_mode(0o755))
                    .with_context(|| format!("setting the mode of '{}'", path.display()))?;
            }
            crate::prebuilt::normalize_modes(&path)?;
        } else if metadata.is_file() {
            let mode = if metadata.permissions().mode() & 0o111 != 0 {
                0o755
            } else {
                0o644
            };
            if metadata.permissions().mode() & 0o7777 != mode {
                fs::set_permissions(&path, fs::Permissions::from_mode(mode))
                    .with_context(|| format!("setting the mode of '{}'", path.display()))?;
            }
        }
    }
    Ok(())
}

/// Memoizes `cargo vendor --offline` + `omit_vendor_development_files` under
/// `.artifacts/cache/cargo-vendor/<sha256>` keyed by the workspace manifest,
/// `Cargo.lock`, and closure crate manifests so repeated tool closures reuse
/// the vendored tree in milliseconds via hardlinks/copies.
fn vendor_closure_cached(
    repo: &Path,
    relative: &Path,
    workspace_toml: &str,
    original_lock: &str,
    closure: &BTreeMap<PathBuf, toml::map::Map<String, toml::Value>>,
    source: &Path,
) -> Result<()> {
    use sha2::Digest;
    let mut hasher = sha2::Sha256::new();
    hasher.update(workspace_toml.as_bytes());
    hasher.update([0u8]);
    hasher.update(original_lock.as_bytes());
    hasher.update([0u8]);
    for (dir, manifest) in closure {
        hasher.update(dir.to_string_lossy().as_bytes());
        hasher.update([0u8]);
        hasher.update(toml::to_string(manifest)?.as_bytes());
        hasher.update([0u8]);
    }
    let key = format!("{:x}", hasher.finalize());
    let cache_root = repo.join(".artifacts/cache/cargo-vendor");
    let entry_dir = cache_root.join(&key);
    let done_marker = entry_dir.join(".done");
    let cached_vendor = entry_dir.join("vendor");
    let cached_lock = entry_dir.join("Cargo.lock");

    if done_marker.is_file() && cached_vendor.is_dir() && cached_lock.is_file() {
        copy_tree_hardlink(&cached_vendor, &source.join("vendor"))?;
        fs::copy(&cached_lock, source.join("Cargo.lock"))?;
        return Ok(());
    }

    Cmd::new("cargo")
        .args(["vendor", "--offline", "--manifest-path"])
        .arg(source.join("Cargo.toml"))
        .arg(source.join("vendor"))
        .dir(repo)
        .error_msg(format!("vendoring the crates.io dependencies of {}", relative.display()))
        .run()?;
    omit_vendor_development_files(&source.join("vendor"))?;
    crate::prebuilt::normalize_modes(&source.join("vendor"))?;

    // Best-effort atomic cache population; concurrent writers race safely on rename.
    static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    if fs::create_dir_all(&cache_root).is_ok() {
        let seq = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let stage = cache_root.join(format!(".tmp-{key}-{}-{seq}", std::process::id()));
        let _ = fs::remove_dir_all(&stage);
        if fs::create_dir_all(&stage).is_ok()
            && copy_tree_hardlink(&source.join("vendor"), &stage.join("vendor")).is_ok()
            && fs::copy(source.join("Cargo.lock"), stage.join("Cargo.lock")).is_ok()
            && fs::write(stage.join(".done"), b"1\n").is_ok()
        {
            if fs::rename(&stage, &entry_dir).is_err() {
                let _ = fs::remove_dir_all(&stage);
            }
        } else {
            let _ = fs::remove_dir_all(&stage);
        }
    }
    Ok(())
}

fn copy_tree_hardlink(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    let mut stack = vec![(src.to_path_buf(), dst.to_path_buf())];
    while let Some((from_dir, to_dir)) = stack.pop() {
        for entry in fs::read_dir(&from_dir)? {
            let entry = entry?;
            let from = entry.path();
            let to = to_dir.join(entry.file_name());
            let meta = fs::symlink_metadata(&from)?;
            if meta.is_dir() {
                fs::create_dir_all(&to)?;
                stack.push((from, to));
            } else if meta.file_type().is_symlink() {
                let target = fs::read_link(&from)?;
                std::os::unix::fs::symlink(target, &to)?;
            } else if fs::hard_link(&from, &to).is_err() {
                fs::copy(&from, &to)?;
            }
        }
    }
    Ok(())
}

/// The `[workspace.package]` fields, `[workspace.dependencies]` names and
/// whether `[workspace.lints]` the `manifests` inherit (`x.workspace = true`).
fn inherited_workspace_entries<'a>(
    manifests: impl Iterator<Item = &'a toml::map::Map<String, toml::Value>>,
) -> (BTreeSet<String>, BTreeSet<String>, bool) {
    let inherits = |value: &toml::Value| value.get("workspace").and_then(toml::Value::as_bool) == Some(true);
    let (mut fields, mut names, mut lints) = (BTreeSet::new(), BTreeSet::new(), false);
    for manifest in manifests {
        if let Some(package) = manifest.get("package").and_then(toml::Value::as_table) {
            fields.extend(package.iter().filter(|(_, value)| inherits(value)).map(|(name, _)| name.clone()));
        }
        lints |= manifest.get("lints").is_some_and(inherits);
        for_each_dependency_table(manifest, &mut |_, entries| {
            names.extend(entries.iter().filter(|(_, value)| inherits(value)).map(|(name, _)| name.clone()));
        });
    }
    (fields, names, lints)
}

/// Calls `f` with every dependency table of `manifest` (`dependencies`,
/// `build-dependencies`, and both under each `target.<cfg>`), named by its
/// section.
fn for_each_dependency_table(
    manifest: &toml::map::Map<String, toml::Value>,
    f: &mut dyn FnMut(&str, &toml::map::Map<String, toml::Value>),
) {
    for section in ["dependencies", "build-dependencies"] {
        if let Some(entries) = manifest.get(section).and_then(toml::Value::as_table) {
            f(section, entries);
        }
    }
    if let Some(targets) = manifest.get("target").and_then(toml::Value::as_table) {
        for target in targets.values().filter_map(toml::Value::as_table) {
            for section in ["dependencies", "build-dependencies"] {
                if let Some(entries) = target.get(section).and_then(toml::Value::as_table) {
                    f(section, entries);
                }
            }
        }
    }
}

/// [`for_each_dependency_table`], mutable.
fn for_each_dependency_table_mut(
    manifest: &mut toml::map::Map<String, toml::Value>,
    f: &mut dyn FnMut(&mut toml::map::Map<String, toml::Value>),
) {
    for section in ["dependencies", "build-dependencies"] {
        if let Some(entries) = manifest.get_mut(section).and_then(toml::Value::as_table_mut) {
            f(entries);
        }
    }
    if let Some(targets) = manifest.get_mut("target").and_then(toml::Value::as_table_mut) {
        for target in targets.iter_mut().map(|(_, value)| value).filter_map(toml::Value::as_table_mut) {
            for section in ["dependencies", "build-dependencies"] {
                if let Some(entries) = target.get_mut(section).and_then(toml::Value::as_table_mut) {
                    f(entries);
                }
            }
        }
    }
}

/// One dependency of a crate manifest, as feature resolution needs it.
struct Dependency {
    /// Its name in the manifest (the key; features name it so).
    name: String,
    /// The crate directory of a local (path) dependency, canonical.
    path: Option<PathBuf>,
    optional: bool,
    default_features: bool,
    features: Vec<String>,
}

fn string_list(value: Option<&toml::Value>) -> Vec<String> {
    value
        .and_then(toml::Value::as_array)
        .map(|items| items.iter().filter_map(|item| item.as_str().map(str::to_owned)).collect())
        .unwrap_or_default()
}

/// Every dependency of `manifest` (at `dir`, canonical), with what it inherits
/// from the root's `[workspace.dependencies]`.
fn dependencies(
    manifest: &toml::map::Map<String, toml::Value>,
    dir: &Path,
    repo: &Path,
    workspace_dependencies: Option<&toml::map::Map<String, toml::Value>>,
) -> Result<Vec<Dependency>> {
    let mut found = Vec::new();
    let mut failure = None;
    for_each_dependency_table(manifest, &mut |_, entries| {
        for (name, value) in entries {
            let mut dependency = Dependency {
                name: name.clone(),
                path: None,
                optional: value.get("optional").and_then(toml::Value::as_bool).unwrap_or(false),
                default_features: value
                    .get("default-features")
                    .or_else(|| value.get("default_features"))
                    .and_then(toml::Value::as_bool)
                    .unwrap_or(true),
                features: string_list(value.get("features")),
            };
            if let Some(path) = value.get("path").and_then(toml::Value::as_str) {
                dependency.path = Some(dir.join(path));
            }
            if value.get("workspace").and_then(toml::Value::as_bool) == Some(true) {
                let Some(inherited) = workspace_dependencies.and_then(|deps| deps.get(name)) else {
                    failure.get_or_insert_with(|| {
                        format!("{name} inherits a workspace dependency the root manifest does not declare")
                    });
                    continue;
                };
                if let Some(path) = inherited.get("path").and_then(toml::Value::as_str) {
                    dependency.path = Some(repo.join(path));
                }
                dependency.default_features = inherited
                    .get("default-features")
                    .or_else(|| inherited.get("default_features"))
                    .and_then(toml::Value::as_bool)
                    .unwrap_or(true);
                let mut features = string_list(inherited.get("features"));
                features.extend(dependency.features);
                dependency.features = features;
            }
            found.push(dependency);
        }
    });
    if let Some(failure) = failure {
        bail!("{failure} ('{}')", dir.join("Cargo.toml").display());
    }
    for dependency in &mut found {
        if let Some(path) = &dependency.path {
            dependency.path = Some(
                path.canonicalize()
                    .with_context(|| format!("resolving the local dependency '{}'", path.display()))?,
            );
        }
    }
    Ok(found)
}

/// What a crate is asked for: its default features (when any dependent, or
/// the selected crate itself, takes them) and named features.
#[derive(Default, Clone, PartialEq, Eq)]
struct Request {
    default: bool,
    features: BTreeSet<String>,
}

/// The features a [`Request`] turns on in one crate: every feature reached,
/// the optional dependencies they enable, and the features they ask of each
/// dependency (a weak `x?/f` only applies when `x` is on).
struct Activation {
    features: BTreeSet<String>,
    optional_on: BTreeSet<String>,
    dependency_features: Vec<(String, String, bool)>,
}

fn activate(
    manifest: &toml::map::Map<String, toml::Value>,
    dependencies: &[Dependency],
    request: &Request,
    dir: &Path,
) -> Result<Activation> {
    let table = manifest.get("features").and_then(toml::Value::as_table);
    let optional: BTreeSet<&str> = dependencies.iter().filter(|d| d.optional).map(|d| d.name.as_str()).collect();
    let mut activation = Activation {
        features: BTreeSet::new(),
        optional_on: BTreeSet::new(),
        dependency_features: Vec::new(),
    };
    let mut queue: Vec<String> = request.features.iter().cloned().collect();
    if request.default && table.is_some_and(|t| t.contains_key("default")) {
        queue.push("default".into());
    }
    while let Some(feature) = queue.pop() {
        if !activation.features.insert(feature.clone()) {
            continue;
        }
        if let Some(values) = table.and_then(|t| t.get(&feature)) {
            for value in string_list(Some(values)) {
                if let Some(name) = value.strip_prefix("dep:") {
                    activation.optional_on.insert(name.to_string());
                } else if let Some((name, wanted)) = value.split_once('/') {
                    let (name, weak) = match name.strip_suffix('?') {
                        Some(name) => (name, true),
                        None => (name, false),
                    };
                    if !weak && optional.contains(name) {
                        activation.optional_on.insert(name.to_string());
                    }
                    activation.dependency_features.push((name.to_string(), wanted.to_string(), weak));
                } else {
                    queue.push(value);
                }
            }
        } else if optional.contains(feature.as_str()) {
            // The implicit feature of an optional dependency.
            activation.optional_on.insert(feature);
        } else {
            bail!("feature '{feature}' is asked of '{}', which does not declare it", dir.display());
        }
    }
    Ok(activation)
}

/// The crate at `relative` and every local dependency its build takes, by
/// directory relative to `repo`, each with the manifest its prepared source
/// gets: dev-dependencies, tests, benches, examples and `package.metadata`
/// removed, and every optional dependency the build does not enable removed
/// with the features no build of the closure turns on. The build enables what
/// cargo would: the selected crate's default features (tool-crate.rhai and
/// reclogin.rhai pass no `--features`) and, transitively, what each dependent
/// asks of its dependencies. A feature a target's `required-features` names is
/// kept (emptied of what was removed), so the manifest stays valid.
fn resolve_closure(
    repo: &Path,
    relative: &Path,
    also: &[&str],
    workspace_dependencies: Option<&toml::map::Map<String, toml::Value>>,
    features: &[String],
) -> Result<BTreeMap<PathBuf, toml::map::Map<String, toml::Value>>> {
    let mut manifests: BTreeMap<PathBuf, (toml::map::Map<String, toml::Value>, Vec<Dependency>)> = BTreeMap::new();
    let mut requests: BTreeMap<PathBuf, Request> = BTreeMap::new();
    requests.insert(
        relative.to_path_buf(),
        Request { default: true, features: features.iter().cloned().collect() },
    );
    for dir in also {
        requests.insert(PathBuf::from(dir), Request { default: true, features: Default::default() });
    }
    loop {
        let mut changed = false;
        for dir in requests.keys().cloned().collect::<Vec<_>>() {
            if !manifests.contains_key(&dir) {
                let path = repo.join(&dir).join("Cargo.toml");
                let mut manifest: toml::Value = toml::from_str(
                    &fs::read_to_string(&path).with_context(|| format!("reading '{}'", path.display()))?,
                )
                .with_context(|| format!("parsing '{}'", path.display()))?;
                let table = manifest.as_table_mut().context("crate manifest must be a table")?;
                for key in ["dev-dependencies", "test", "bench", "example"] {
                    table.remove(key);
                }
                if let Some(package) = table.get_mut("package").and_then(toml::Value::as_table_mut) {
                    // Packaging data (RPM assets, docs.rs settings): cargo build never reads it.
                    package.remove("metadata");
                }
                if let Some(targets) = table.get_mut("target").and_then(toml::Value::as_table_mut) {
                    for target in targets.iter_mut().map(|(_, value)| value).filter_map(toml::Value::as_table_mut) {
                        target.remove("dev-dependencies");
                    }
                }
                let deps = dependencies(table, &repo.join(&dir), repo, workspace_dependencies)?;
                manifests.insert(dir.clone(), (table.clone(), deps));
            }
            let (manifest, deps) = &manifests[&dir];
            let activation = activate(manifest, deps, &requests[&dir], &repo.join(&dir))?;
            for dependency in deps {
                let Some(path) = &dependency.path else { continue };
                if dependency.optional && !activation.optional_on.contains(&dependency.name) {
                    continue;
                }
                let target = path
                    .strip_prefix(repo)
                    .with_context(|| format!("the local dependency '{}' is outside the repository", path.display()))?
                    .to_path_buf();
                let before = requests.get(&target).cloned();
                let request = requests.entry(target).or_default();
                request.default |= dependency.default_features;
                request.features.extend(dependency.features.iter().cloned());
                request.features.extend(
                    activation
                        .dependency_features
                        .iter()
                        .filter(|(name, _, _)| *name == dependency.name)
                        .map(|(_, wanted, _)| wanted.clone()),
                );
                changed |= before.as_ref() != Some(request);
            }
        }
        if !changed {
            break;
        }
    }
    let mut closure = BTreeMap::new();
    for (dir, request) in &requests {
        let (manifest, deps) = &manifests[dir];
        let activation = activate(manifest, deps, request, &repo.join(dir))?;
        let removed: BTreeSet<&str> = deps
            .iter()
            .filter(|d| d.optional && !activation.optional_on.contains(&d.name))
            .map(|d| d.name.as_str())
            .collect();
        let mut manifest = manifest.clone();
        for_each_dependency_table_mut(&mut manifest, &mut |entries| {
            entries.retain(|name, _| !removed.contains(name));
        });
        let mut required: BTreeSet<String> = BTreeSet::new();
        for kind in ["bin", "lib"] {
            match manifest.get(kind) {
                Some(toml::Value::Array(targets)) => {
                    for target in targets {
                        required.extend(string_list(target.get("required-features")));
                    }
                }
                Some(target @ toml::Value::Table(_)) => required.extend(string_list(target.get("required-features"))),
                _ => {}
            }
        }
        if let Some(features) = manifest.get_mut("features").and_then(toml::Value::as_table_mut) {
            let kept: BTreeSet<String> = features
                .keys()
                .filter(|name| activation.features.contains(*name) || required.contains(*name))
                .cloned()
                .collect();
            features.retain(|name, _| kept.contains(name));
            for values in features.iter_mut().map(|(_, value)| value).filter_map(toml::Value::as_array_mut) {
                values.retain(|value| {
                    let Some(value) = value.as_str() else { return true };
                    let named = value
                        .strip_prefix("dep:")
                        .or_else(|| value.split_once('/').map(|(name, _)| name.trim_end_matches('?')));
                    match named {
                        Some(dependency) => !removed.contains(dependency),
                        None => kept.contains(value) || deps.iter().any(|d| d.name == value && !removed.contains(value)),
                    }
                });
            }
        }
        closure.insert(dir.clone(), manifest);
    }
    Ok(closure)
}

/// These dependency directories are certificate test fixtures or an old
/// compiler-bootstrap script, not inputs to the shipped Rust libraries. Keep
/// them out of the production source import, whose key-material guard must
/// still reject unexpected files. Checksums of every retained file stay intact.
fn omit_vendor_development_files(vendor: &Path) -> Result<()> {
    for (package, directories) in [
        ("rustls-native-certs", &["tests", "integration-tests"][..]),
        ("rustls-pemfile", &["tests"][..]),
        ("untrusted", &["mk"][..]),
    ] {
        let root = vendor.join(package);
        if !root.is_dir() {
            continue;
        }
        let checksum_path = root.join(".cargo-checksum.json");
        let mut checksum: serde_json::Value = serde_json::from_slice(&fs::read(&checksum_path)?)?;
        let files = checksum.get_mut("files")
            .and_then(serde_json::Value::as_object_mut)
            .context("vendored crate checksum has no files map")?;
        for directory in directories {
            let path = root.join(directory);
            if path.is_dir() {
                fs::remove_dir_all(&path)?;
                let prefix = format!("{directory}/");
                files.retain(|name, _| !name.starts_with(&prefix));
            }
        }
        fs::write(checksum_path, serde_json::to_vec(&checksum)?)?;
    }
    Ok(())
}

fn locked_packages(lock: &str) -> Result<BTreeSet<(String, String, String)>> {
    let lock: toml::Value = toml::from_str(lock)?;
    lock.get("package")
        .and_then(toml::Value::as_array)
        .context("Cargo lock has no package list")?
        .iter()
        .map(|package| {
            let field = |name| {
                package
                    .get(name)
                    .and_then(toml::Value::as_str)
                    .map(str::to_owned)
            };
            Ok((
                field("name").context("locked package has no name")?,
                field("version").context("locked package has no version")?,
                field("source").unwrap_or_default(),
            ))
        })
        .collect()
}

/// The crate directories (relative to the repository) `package`'s source
/// closure takes: its own and every local dependency's, as `copy_crate` walks
/// them.
pub(crate) fn tool_crate_dirs(repo: &Path, package: &str) -> Result<BTreeSet<PathBuf>> {
    let (_, relative, _) = tool(package)?;
    crate_closure_dirs(repo, Path::new(relative))
}

/// The crate directories (relative to the repository) of the crate at
/// `relative` and of every local dependency it takes, transitively, as
/// `copy_crate` walks them.
pub(crate) fn crate_closure_dirs(repo: &Path, relative: &Path) -> Result<BTreeSet<PathBuf>> {
    let repo = repo.canonicalize()?;
    let root_manifest: toml::Value = toml::from_str(&fs::read_to_string(repo.join("Cargo.toml"))?)?;
    let workspace_dependencies = root_manifest
        .get("workspace")
        .and_then(|w| w.get("dependencies"))
        .and_then(toml::Value::as_table);
    let mut dirs = BTreeSet::new();
    let mut todo = vec![repo.join(relative)];
    while let Some(dir) = todo.pop() {
        let original = dir.canonicalize()?;
        let relative = original
            .strip_prefix(&repo)
            .context("local tool dependency is outside the selected repository")?
            .to_owned();
        if !dirs.insert(relative) {
            continue;
        }
        let mut manifest: toml::Value = toml::from_str(&fs::read_to_string(original.join("Cargo.toml"))?)?;
        let table = manifest.as_table_mut().context("crate manifest must be a table")?;
        table.remove("dev-dependencies");
        collect_local_dependencies(table, &original, &repo, workspace_dependencies, &mut todo)?;
    }
    Ok(dirs)
}

/// The crates whose build script reads only files [`crate_files`] takes. The
/// compile gets those files alone, so a script that reads another one stops it.
///   tools/recmcp         joins the web pages `src/web.rs` embeds into one page
///   tools/recsecret/pam  asks which libpam the build root has
const BUILD_SCRIPTS: &[&str] = &["tools/recmcp", "tools/recsecret/pam"];

/// The files of the crate at `original` its compile reads, relative to it:
/// every file under `src/` that git knows of (tracked, or new and not
/// ignored), every file `src/` embeds at compile time, and `extra`. The
/// manifest is written separately.
///
/// What `src/` embeds is found by scanning its Rust files (and the Rust files
/// they pull in) for `include_str!`, `include_bytes!` and `include!` with a
/// string literal (relative to the file) or
/// `concat!(env!("CARGO_MANIFEST_DIR"), "...")`, and for `#[path = "..."]`
/// modules; any other argument fails, naming the macro. A bare
/// `env!("CARGO_MANIFEST_DIR")` is a path compiled in as text, not a file the
/// compile reads (the contract exporters' schema folders, used by
/// `cargo xtask gen` behind the `contracts` feature), so it adds nothing, and
/// neither does a file its build script makes (`env!("OUT_DIR")`). A build script
/// can read files no scan sees: a crate with one fails here, unless
/// [`BUILD_SCRIPTS`] names it. Its `build.rs` is then taken too, and not scanned.
pub(crate) fn crate_files(original: &Path, extra: &[String]) -> Result<BTreeSet<PathBuf>> {
    let build_script = original.join("build.rs").exists();
    if build_script && !BUILD_SCRIPTS.iter().any(|name| original.ends_with(name)) {
        bail!(
            "'{}' has a build script: when it reads only files crate_files takes, name the crate in BUILD_SCRIPTS \
             (distro/builder/src/recipe/tools.rs)",
            original.display()
        );
    }
    let listing = Cmd::new("git")
        .arg("-C")
        .arg(original)
        .args(["ls-files", "-z", "--cached", "--others", "--exclude-standard", "--", "src"])
        .error_msg(format!(
            "listing the files of crate '{}' (it must be in a git checkout)",
            original.display()
        ))
        .run()?;
    let mut files: BTreeSet<PathBuf> = listing
        .stdout
        .split('\0')
        .filter(|name| !name.is_empty())
        .map(PathBuf::from)
        // Tracked but deleted in the working tree: the crate no longer has it.
        .filter(|name| fs::symlink_metadata(original.join(name)).is_ok())
        .collect();
    let mut todo: Vec<PathBuf> = files.iter().filter(|name| name.extension().is_some_and(|e| e == "rs")).cloned().collect();
    if build_script {
        files.insert(PathBuf::from("build.rs"));
    }
    let mut scanned = BTreeSet::new();
    while let Some(file) = todo.pop() {
        if !scanned.insert(file.clone()) {
            continue;
        }
        let text = fs::read_to_string(original.join(&file))
            .with_context(|| format!("reading '{}'", original.join(&file).display()))?;
        for embedded in embedded_paths(&text, &file)
            .with_context(|| format!("scanning '{}' for files it embeds", original.join(&file).display()))?
        {
            let path = original.join(&embedded);
            let canonical = path
                .canonicalize()
                .with_context(|| format!("'{}' embeds '{}', which does not exist", file.display(), embedded.display()))?;
            let relative = canonical
                .strip_prefix(original.canonicalize()?)
                .with_context(|| {
                    format!("'{}' embeds '{}', which is outside its crate", file.display(), embedded.display())
                })?
                .to_path_buf();
            if relative.extension().is_some_and(|e| e == "rs") {
                todo.push(relative.clone());
            }
            files.insert(relative);
        }
    }
    for name in extra {
        let path = original.join(name);
        if !fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
            bail!("'{}' is not a file (named as a file the recipe reads)", path.display());
        }
        files.insert(PathBuf::from(name));
    }
    Ok(files)
}

/// The files `text` (the Rust file `file`, relative to its crate) embeds at
/// compile time, relative to the crate (see [`crate_files`]).
fn embedded_paths(text: &str, file: &Path) -> Result<Vec<PathBuf>> {
    let dir = file.parent().unwrap_or(Path::new(""));
    let mut found = Vec::new();
    for line in text.lines() {
        let line = line.trim_start();
        if line.starts_with("//") {
            continue;
        }
        if let Some(rest) = line.strip_prefix("#[path") {
            let literal = rest
                .trim_start()
                .strip_prefix('=')
                .and_then(|rest| string_literal(rest.trim_start()))
                .with_context(|| format!("a #[path] attribute without a plain string: {line}"))?;
            found.push(dir.join(literal));
        }
        for mac in ["include_str!", "include_bytes!", "include!"] {
            let mut rest = line;
            while let Some(at) = rest.find(mac) {
                let before = rest[..at].chars().next_back();
                let after = rest[at + mac.len()..].trim_start();
                rest = &rest[at + mac.len()..];
                if before.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                    continue;
                }
                let Some(argument) = after.strip_prefix('(').map(str::trim_start) else { continue };
                if let Some(literal) = string_literal(argument) {
                    found.push(dir.join(literal));
                    continue;
                }
                // A macro_rules! metavariable (`$folder`, `$name`) is not a
                // compile-time path here; TOOL_SOURCE_EXTRAS names the files.
                if argument.contains('$') {
                    continue;
                }
                let compact: String = argument.chars().filter(|c| !c.is_whitespace()).collect();
                // Made by the crate's build script during the compile.
                if compact.starts_with("concat!(env!(\"OUT_DIR\"),") {
                    continue;
                }
                let literal = compact
                    .strip_prefix("concat!(env!(\"CARGO_MANIFEST_DIR\"),")
                    .and_then(string_literal)
                    .with_context(|| {
                        format!(
                            "{mac} takes an argument the builder cannot resolve (a string literal or \
                             concat!(env!(\"CARGO_MANIFEST_DIR\"), \"...\") on one line): {line}"
                        )
                    })?;
                found.push(PathBuf::from(literal.trim_start_matches('/')));
            }
        }
    }
    Ok(found)
}

/// The plain string literal `text` starts with (no escapes), if it does.
fn string_literal(text: &str) -> Option<&str> {
    let body = text.strip_prefix('"')?;
    let end = body.find('"')?;
    let literal = &body[..end];
    (!literal.contains('\\')).then_some(literal)
}

/// Copies the files [`crate_files`] selects from the crate at `original` into
/// `output`, links kept as links.
fn copy_crate_files(original: &Path, output: &Path, extra: &[String]) -> Result<()> {
    fs::create_dir_all(output)?;
    for name in crate_files(original, extra)? {
        let source = original.join(&name);
        let metadata = fs::symlink_metadata(&source).with_context(|| format!("reading '{}'", source.display()))?;
        let target = output.join(&name);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        if metadata.file_type().is_symlink() {
            std::os::unix::fs::symlink(fs::read_link(&source)?, &target)?;
        } else {
            fs::copy(&source, &target)
                .with_context(|| format!("copying '{}'", source.display()))?;
        }
    }
    Ok(())
}

fn collect_local_dependencies(
    table: &mut toml::map::Map<String, toml::Value>,
    original: &Path,
    repo: &Path,
    workspace_dependencies: Option<&toml::map::Map<String, toml::Value>>,
    dependencies: &mut Vec<PathBuf>,
) -> Result<()> {
    for name in ["dependencies", "build-dependencies"] {
        if let Some(entries) = table.get(name).and_then(toml::Value::as_table) {
            for (dependency_name, dependency) in entries {
                if let Some(path) = dependency.get("path").and_then(toml::Value::as_str) {
                    dependencies.push(original.join(path));
                }
                if dependency.get("workspace").and_then(toml::Value::as_bool) == Some(true) {
                    // Resolved against the root's [workspace.dependencies], copied as it is.
                    let inherited = workspace_dependencies
                        .and_then(|deps| deps.get(dependency_name))
                        .with_context(|| {
                            format!("{dependency_name} inherits a workspace dependency the root manifest does not declare")
                        })?;
                    if let Some(path) = inherited.get("path").and_then(toml::Value::as_str) {
                        dependencies.push(repo.join(path));
                    }
                }
            }
        }
    }
    if let Some(targets) = table.get_mut("target").and_then(toml::Value::as_table_mut) {
        for (_, target) in targets.iter_mut() {
            let target = target
                .as_table_mut()
                .context("target dependencies must be a table")?;
            target.remove("dev-dependencies");
            collect_local_dependencies(target, original, repo, workspace_dependencies, dependencies)?;
        }
    }
    Ok(())
}

/// Compile every binary of `package` once, in one cargo build through
/// `os-recipes/tool-crate.rhai`, and return the directory holding one program
/// per binary. The result is shared by every init system and distro; the work
/// directory is keyed by package alone. Two distro builds may run at once, so
/// the whole invocation holds an exclusive lock: the second waits, then finds
/// the first's published programs ready and reuses them. The programs come from
/// the prebuilt cache or a download when one matches this exact source (`crate::prebuilt`),
/// and are compiled only otherwise.
pub(crate) fn compile_crate(repo: &Path, package: &str) -> Result<PathBuf> {
    Ok(compile_crate_with_origin(repo, package)?.0)
}

/// [`compile_crate`], also saying whether the programs came from the local cache, a
/// download or this compile.
pub(crate) fn compile_crate_with_origin(repo: &Path, package: &str) -> Result<(PathBuf, crate::prebuilt::Origin)> {
    use crate::prebuilt::{self, Family};
    let spec = tool_spec(package)?;
    if spec.backend == Backend::Blood {
        let blood = spec
            .blood
            .as_ref()
            .with_context(|| format!("package {package} selects Backend::Blood but declares no BloodSpec"))?;
        let target = BloodTarget {
            name: package,
            package: spec.package,
            binaries: spec.binaries,
            blood,
            extras: tool_extras(spec.package),
        };
        return compile_blood_in_family(repo, Family::Tools, &target);
    }
    let (_, relative, binaries) = (spec.package, spec.crate_dir, spec.binaries);
    let crates = repo.join(".artifacts/work/recipe-tools/crates");
    fs::create_dir_all(&crates)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(crates.join(format!("{package}.lock")))?;
    use std::os::fd::AsRawFd;
    anyhow::ensure!(
        unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) } == 0,
        "cannot lock the {package} crate build: {}",
        std::io::Error::last_os_error()
    );
    let source = prepare_tool_source(repo, package)?;
    let recipe = repo
        .join("distro/builder/os-recipes")
        .join("tool-crate.rhai");
    // The local cache, then a download, then this compile (see `crate::prebuilt`).
    let extras = tool_extras(package);
    let files: Vec<&str> = binaries
        .iter()
        .copied()
        .chain([crate::notices::NOTICE_FILE])
        .chain(extras.iter().map(|path| extra_name(path)))
        .collect();
    let obtained = prebuilt::obtain(
        repo,
        Family::Tools,
        package,
        || tool_key(repo, package, source.path()),
        &files,
        || {
            prebuilt::source_commits(
                repo,
                crate_closure_dirs(repo, Path::new(relative)).unwrap_or_default(),
            )
        },
        || {
            let result = super::Invocation::new(repo, "install", &recipe, crates.join(package))
                .jobs(super::default_build_jobs())
                .define("BINS", &binaries.join(","))
                .define("FEATURES", &tool_features(package).join(","))
                .input("source", source.path())
                .discard_superseded()
                .run()?;
            let bins = result.directory("bins")?;
            let mut compiled: Vec<(String, PathBuf)> = binaries
                .iter()
                .copied()
                .chain([crate::notices::NOTICE_FILE])
                .map(|name| (name.to_string(), bins.join(name)))
                .collect();
            compiled.extend(extras.iter().map(|path| (extra_name(path).to_string(), source.path().join(path))));
            Ok(compiled)
        },
    )?;
    // Every program of the crate is in one directory, as the recipe published it
    // or as the cache holds it.
    let bins = obtained
        .path(binaries[0])?
        .parent()
        .context("a program has a directory")?
        .to_path_buf();
    drop(lock);
    Ok((bins, obtained.origin))
}

/// The key of `package`'s prebuilt programs: its prepared source closure, the compile
/// recipe, target, the runtime image it runs in (`super::RunImages`: the compiler
/// image) and Recipe's declared behaviour (`crate::prebuilt`).
fn tool_key(repo: &Path, package: &str, source: &Path) -> Result<crate::prebuilt::Key> {
    let (_, _, binaries) = tool(package)?;
    let mut sorted = binaries.to_vec();
    sorted.sort_unstable();
    let recipe = repo.join("distro/builder/os-recipes/tool-crate.rhai");
    let mut fields = vec![
        ("family", "tools".into()),
        ("package", package.into()),
        ("binaries", sorted.join(",")),
        ("target", crate::prebuilt::TOOLS_TARGET.into()),
        ("source_closure", crate::prebuilt::dir_digest(source)?),
        ("tool_crate_recipe", crate::prebuilt::file_digest(&recipe)?),
    ];
    let extras = tool_extras(package);
    if !extras.is_empty() {
        fields.push(("extra_files", extras.join(",")));
    }
    let features = tool_features(package);
    if !features.is_empty() {
        fields.push(("features", features.join(",")));
    }
    fields.extend(super::RunImages::of(repo, &[&recipe])?.key_fields(repo, "compiler_image", "minimal_image")?);
    fields.push(("behaviour", crate::prebuilt::behaviour()));
    Ok(crate::prebuilt::Key::new(&fields))
}

/// `distro-builder prebuilt key tools <package>`: prepares the source closure and
/// computes the key.
pub fn prebuilt_key(repo: &Path, package: &str) -> Result<crate::prebuilt::Key> {
    let spec = tool_spec(package)?;
    if spec.backend == Backend::Blood {
        let blood = spec
            .blood
            .as_ref()
            .with_context(|| format!("package {package} selects Backend::Blood but declares no BloodSpec"))?;
        let target = BloodTarget {
            name: package,
            package: spec.package,
            binaries: spec.binaries,
            blood,
            extras: tool_extras(spec.package),
        };
        let source = prepare_blood_source(repo, &target)?;
        return blood_key(repo, crate::prebuilt::Family::Tools, &target, source.path());
    }
    let source = prepare_tool_source(repo, package)?;
    tool_key(repo, package, source.path())
}

/// The files of `package`'s prebuilt: the binaries it builds, their
/// third-party notice (`THIRD-PARTY-LICENSES.txt`, which tool-crate.rhai copies
/// from the source closure's `notice/`) and the package's [`TOOL_EXTRAS`].
pub fn tool_prebuilt_files(package: &str) -> Result<Vec<String>> {
    let mut files: Vec<String> = tool(package)?.2.iter().map(|name| name.to_string()).collect();
    files.push(crate::notices::NOTICE_FILE.to_string());
    files.extend(tool_extras(package).iter().map(|path| extra_name(path).to_string()));
    Ok(files)
}

/// The files of an unpromoted Blood port's prebuilt (identical canonical layout
/// to its `Family::Tools` counterpart, or binaries + notice for standalone ports).
pub fn blood_prebuilt_files(name: &str) -> Result<Vec<String>> {
    let target = blood_tool(name)?;
    let mut files: Vec<String> = target.binaries.iter().map(|b| b.to_string()).collect();
    files.push(crate::notices::NOTICE_FILE.to_string());
    files.extend(target.extras.iter().map(|path| extra_name(path).to_string()));
    Ok(files)
}

/// Copies regular files and symlinks from `src` into `dst`, skipping dotfiles and build caches.
fn copy_blood_dir(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    for entry in walkdir::WalkDir::new(src)
        .follow_links(false)
        .min_depth(1)
        .into_iter()
        .filter_entry(|entry| {
            let name = entry.file_name().to_string_lossy();
            !name.starts_with('.') && name != "target"
        })
    {
        let entry = entry?;
        let rel = entry.path().strip_prefix(src)?;
        let target = dst.join(rel);
        let meta = fs::symlink_metadata(entry.path())?;
        let ft = meta.file_type();
        if ft.is_dir() {
            fs::create_dir_all(&target)?;
        } else if ft.is_symlink() {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            std::os::unix::fs::symlink(fs::read_link(entry.path())?, &target)?;
        } else if ft.is_file() {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(entry.path(), &target)
                .with_context(|| format!("copying '{}'", entry.path().display()))?;
        } else {
            bail!("unsupported entry '{}' in blood source", entry.path().display());
        }
    }
    Ok(())
}

/// Prepares an isolated Blood workspace source closure containing only `target.blood.dirs`,
/// any `tools/...` extras of `target.package`, and `notice/{LICENSE-MIT,LICENSE-APACHE,head.txt}`.
fn prepare_blood_source(repo: &Path, target: &BloodTarget<'_>) -> Result<tempfile::TempDir> {
    let blood = target.blood;
    let blood_root = repo.join("blood");
    if !blood_root.is_dir() {
        bail!("blood/ submodule is missing at '{}' (run `git submodule update --init blood`)", blood_root.display());
    }
    let source = tempfile::Builder::new()
        .prefix("recipe-blood-source-")
        .tempdir()?;
    let members: Vec<String> = blood.dirs.iter().map(|dir| format!("        \"{dir}\"")).collect();
    let workspace = format!("Workspace {{\n    members: [\n{}\n    ]\n}}\n", members.join(",\n"));
    fs::write(source.path().join("workspace.blood"), workspace)?;
    for dir in blood.dirs {
        let from = blood_root.join(dir);
        if !from.is_dir() {
            bail!("blood/{dir} is missing (expected by Blood port '{}')", blood.name);
        }
        copy_blood_dir(&from, &source.path().join(dir))
            .with_context(|| format!("copying blood/{dir} for Blood port '{}'", blood.name))?;
    }
    let extras_dir = source.path().join("extras");
    for path in target.extras {
        if path.starts_with("notice/") {
            continue;
        }
        fs::create_dir_all(&extras_dir)?;
        let from = repo.join(path);
        fs::copy(&from, extras_dir.join(extra_name(path)))
            .with_context(|| format!("copying extra '{path}' for Blood port '{}'", blood.name))?;
    }
    let notice_dir = source.path().join(crate::notices::NOTICE_DIR);
    fs::create_dir_all(&notice_dir)?;
    for licence in crate::notices::PROJECT_LICENCES {
        fs::copy(repo.join(licence), notice_dir.join(licence))
            .with_context(|| format!("copying project licence '{licence}'"))?;
    }
    let head = format!(
        "{} ({}) — built with Blood v0.0.25 from blood/{}\n\
         Project code is licensed under MIT OR Apache-2.0 (see LICENSE-MIT and LICENSE-APACHE).\n\
         Blood compiler/runtime notices follow.\n",
        target.package,
        target.binaries.join(", "),
        blood.dirs.join(", blood/"),
    );
    fs::write(notice_dir.join("head.txt"), head)?;
    crate::prebuilt::normalize_modes(source.path())?;
    Ok(source)
}

fn blood_entries_define(blood: &BloodSpec) -> String {
    blood
        .entries
        .iter()
        .map(|(entry, bin)| format!("{entry}:{bin}"))
        .collect::<Vec<_>>()
        .join(",")
}

fn blood_key(
    repo: &Path,
    family: crate::prebuilt::Family,
    target: &BloodTarget<'_>,
    source: &Path,
) -> Result<crate::prebuilt::Key> {
    let blood = target.blood;
    let mut sorted = target.binaries.to_vec();
    sorted.sort_unstable();
    let os_recipes = repo.join("distro/builder/os-recipes");
    let tool_recipe = os_recipes.join("blood-tool.rhai");
    let toolchain_recipe = os_recipes.join("blood-toolchain.rhai");
    let mut fields = vec![
        ("family", family.name().into()),
        ("package", target.name.into()),
        ("binaries", sorted.join(",")),
        ("entries", blood_entries_define(blood)),
        ("target", crate::prebuilt::BLOOD_TARGET.into()),
        ("source_closure", crate::prebuilt::dir_digest(source)?),
        ("blood_tool_recipe", crate::prebuilt::file_digest(&tool_recipe)?),
        ("blood_toolchain_recipe", crate::prebuilt::recipe_digest(repo, &toolchain_recipe)?),
    ];
    let extras = target.extras;
    if !extras.is_empty() {
        fields.push(("extra_files", extras.join(",")));
    }
    fields.extend(super::RunImages::of(repo, &[&tool_recipe])?.key_fields(repo, "compiler_image", "minimal_image")?);
    fields.push(("behaviour", crate::prebuilt::behaviour()));
    Ok(crate::prebuilt::Key::new(&fields))
}

/// `distro-builder prebuilt key blood <name>`: prepares the Blood source closure and
/// computes its key.
pub fn blood_prebuilt_key(repo: &Path, name: &str) -> Result<crate::prebuilt::Key> {
    let target = blood_tool(name)?;
    let source = prepare_blood_source(repo, &target)?;
    blood_key(repo, crate::prebuilt::Family::Blood, &target, source.path())
}

fn compile_blood_in_family(
    repo: &Path,
    family: crate::prebuilt::Family,
    target: &BloodTarget<'_>,
) -> Result<(PathBuf, crate::prebuilt::Origin)> {
    use crate::prebuilt;
    let name = target.name;
    let blood = target.blood;
    let work_root = repo.join(".artifacts/work/recipe-tools/blood");
    fs::create_dir_all(&work_root)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(work_root.join(format!("{name}.lock")))?;
    use std::os::fd::AsRawFd;
    anyhow::ensure!(
        unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) } == 0,
        "cannot lock the blood {name} build: {}",
        std::io::Error::last_os_error()
    );
    let source = prepare_blood_source(repo, target)?;
    let recipe = repo.join("distro/builder/os-recipes/blood-tool.rhai");
    let extras = target.extras;
    let files: Vec<&str> = target
        .binaries
        .iter()
        .copied()
        .chain([crate::notices::NOTICE_FILE])
        .chain(extras.iter().map(|path| extra_name(path)))
        .collect();
    let entries_define = blood_entries_define(blood);
    let obtained = prebuilt::obtain(
        repo,
        family,
        name,
        || blood_key(repo, family, target, source.path()),
        &files,
        || {
            let mut dirs: Vec<PathBuf> = blood.dirs.iter().map(|dir| PathBuf::from("blood").join(dir)).collect();
            dirs.push(PathBuf::from("blood"));
            prebuilt::source_commits(repo, dirs)
        },
        || {
            let result = super::Invocation::new(repo, "install", &recipe, work_root.join(name))
                .jobs(super::default_build_jobs())
                .define("ENTRIES", &entries_define)
                .input("source", source.path())
                .discard_superseded()
                .run()?;
            let bins = result.directory("bins")?;
            let mut compiled: Vec<(String, PathBuf)> = target
                .binaries
                .iter()
                .copied()
                .chain([crate::notices::NOTICE_FILE])
                .map(|bin| (bin.to_string(), bins.join(bin)))
                .collect();
            compiled.extend(extras.iter().map(|path| {
                let file = extra_name(path);
                let from = if path.starts_with("notice/") {
                    source.path().join(crate::notices::NOTICE_DIR).join(file)
                } else {
                    source.path().join("extras").join(file)
                };
                (file.to_string(), from)
            }));
            Ok(compiled)
        },
    )?;
    let bins = obtained
        .path(target.binaries[0])?
        .parent()
        .context("a program has a directory")?
        .to_path_buf();
    drop(lock);
    Ok((bins, obtained.origin))
}

pub(crate) fn compile_blood(repo: &Path, name: &str) -> Result<PathBuf> {
    Ok(compile_blood_with_origin(repo, name)?.0)
}

pub(crate) fn compile_blood_with_origin(repo: &Path, name: &str) -> Result<(PathBuf, crate::prebuilt::Origin)> {
    let target = blood_tool(name)?;
    compile_blood_in_family(repo, crate::prebuilt::Family::Blood, &target)
}

/// Resolves the compiled binary directory for `package`:
/// 1. Promoted Blood tool (`spec.backend == Backend::Blood`) -> `Family::Tools` (`tools/<package>`).
/// 2. Unpromoted Blood port when `prefer_blood` is true (BLOODLOSS) -> `Family::Blood` (`blood/<name>`).
/// 3. Otherwise -> `Family::Tools` (`tools/<package>`, Rust).
fn obtain_tool_bins(repo: &Path, package: &str, prefer_blood: bool) -> Result<(PathBuf, bool)> {
    let spec = tool_spec(package)?;
    if spec.backend == Backend::Blood {
        return Ok((compile_crate(repo, package)?, true));
    }
    if prefer_blood {
        if let Some(blood) = spec.blood.as_ref() {
            return Ok((compile_blood(repo, blood.name)?, true));
        }
    }
    Ok((compile_crate(repo, package)?, false))
}

/// Where the repository keeps the release public keys (`*.pub`, `*.root.pub`)
/// and the revocation floor (`revoked.json` + `.sig`) every image carries at
/// `/usr/share/levitate/release-keys/` ([`add_release_keys`]).
pub(crate) const RELEASE_KEYS_DIR: &str = "distro/keys/release";
/// The root-signed list of withdrawn release keys beside the keys (the revocation floor).
const REVOCATION_FILE: &str = "revoked.json";

/// Compile `package`'s `binary` (its default when `None`) through its recipe,
/// as a static musl program on every distro, and return the published package tree,
/// which holds it at `usr/bin/<binary>` (recagent's programs that no person runs at
/// `usr/libexec/recagent/<binary>`), for a system whose init is `init`:
/// a tree with service files takes the init's from the program's `dist` folder.
/// The levitate-recipe tree also ships both runtime images.
pub(crate) fn build_system_tool_tree(
    variant: &Variant,
    package: &str,
    binary: Option<&str>,
) -> Result<PathBuf> {
    let repo = &variant.repo_root;
    let init = variant.contract.profile.init;
    let (_, _, binaries) = tool(package)?;
    let binary = binary.unwrap_or(binaries[0]);
    if !binaries.contains(&binary) {
        bail!("package {package} does not build binary {binary}");
    }
    let (bins, from_blood) = obtain_tool_bins(repo, package, variant.contract.blood_tools)?;
    let empty_source;
    let rust_source;
    let source_path = if from_blood {
        empty_source = tempfile::Builder::new().prefix("recipe-blood-empty-").tempdir()?;
        empty_source.path()
    } else {
        rust_source = prepare_tool_source(repo, package)?;
        rust_source.path()
    };
    let recipe = repo
        .join("distro/builder/os-recipes")
        .join("install-tools.rhai");
    // recupdate, recboot, recguest, recagent and recmcp carry files chosen by the init system, so
    // their trees are made per init system; recmcp's also names this system.
    let init_name = if matches!(package, "recupdate" | "recboot" | "recguest" | "recmcp") || binary == "recagent" {
        Some(init.as_str())
    } else {
        None
    };
    let work = repo.join(".artifacts/work/recipe-tools").join(match init_name {
        Some(init) if package == "recmcp" => format!("{binary}-{init}-{}", variant.id),
        Some(init) => format!("{binary}-{init}"),
        None => binary.to_string(),
    });
    let install_path = match package {
        "recagent" if binary != "recagent" => format!("usr/libexec/recagent/{binary}"),
        _ => format!("usr/bin/{binary}"),
    };
    let mut invocation = super::Invocation::new(repo, "install", &recipe, &work)
        .define("BIN", binary)
        .define("INSTALL_PATH", &install_path)
        .input("source", source_path)
        .input("program", &bins.join(binary));
    if matches!(package, "recboot" | "recguest" | "recupdate") {
        invocation = invocation
            .define("INIT", init.as_str())
            .input("dist", &repo.join("tools").join(package).join("dist"));
    } else if package == "recagent" && binary == "recagent" {
        invocation = invocation
            .define("INIT", init.as_str())
            .input("dist", &repo.join("tools/recagent/dist"));
    } else if package == "recmcp" {
        invocation = invocation
            .define("INIT", init.as_str())
            .define("SYSTEM_NAME", recmcp_system_name(&variant.id)?)
            .input("dist", &repo.join("tools/recmcp/system"));
    }
    // The package manager ships the same pinned runtime the builder uses (the
    // checkout's five Ginux tools and the compiler image layout), and the
    // minimal image. Explicit inputs give the recipe no ambient access to the
    // host images.
    let reference_file = tempfile::NamedTempFile::new()?;
    let minimal_reference_file = tempfile::NamedTempFile::new()?;
    let licences = tempfile::Builder::new().prefix("tool-licences-").tempdir()?;
    if package == "levitate-recipe" {
        // The rootfs tools are in every base: the notice of every workspace tool
        // (the live medium's ones too) and Ginux's goes with recipe's tree, under
        // usr/share/licenses/.
        write_licences(repo, licences.path())?;
        invocation = invocation.input("licences", licences.path());
        let (reference, layout) = super::runtime_image(repo)?;
        fs::write(reference_file.path(), format!("{reference}\n"))?;
        let (minimal_reference, minimal_layout) = super::minimal_image(repo)?;
        fs::write(minimal_reference_file.path(), format!("{minimal_reference}\n"))?;
        let ginux = super::ginux::tools(repo)?;
        invocation = invocation
            .input("catalog", &repo.join("recipes"))
            .input("man", &repo.join("tools/recipe/docs/man"))
            .input("recipe_guard", &bins.join(RECIPE_GUARD))
            .input("ginux_cli", &ginux.cli)
            .input("ginux_helper", &ginux.helper)
            .input("ginux_image", &ginux.image)
            .input("ginux_runtime", &ginux.runtime)
            .input("ginux_allocator", &ginux.allocator)
            .input("runtime_layout", &layout)
            .input("runtime_reference", reference_file.path())
            .input("minimal_layout", &minimal_layout)
            .input("minimal_reference", minimal_reference_file.path());
    }
    let tree = invocation.discard_superseded().run()?.directory("rootfs")?;
    drop(licences);
    Ok(tree)
}

/// Puts the licences of `package`'s programs into `dir`, as its package carries them:
/// the project's two and the notice of the crates this build links.
pub(crate) fn add_licences(variant: &Variant, package: &str, dir: &Path) -> Result<()> {
    let repo = &variant.repo_root;
    let (bins, _) = obtain_tool_bins(repo, package, variant.contract.blood_tools)?;
    fs::create_dir_all(dir)?;
    for file in ["LICENSE-MIT", "LICENSE-APACHE"] {
        fs::copy(repo.join(file), dir.join(file)).with_context(|| format!("copying {file}"))?;
    }
    fs::copy(bins.join(crate::notices::NOTICE_FILE), dir.join(crate::notices::NOTICE_FILE))
        .with_context(|| format!("copying the notice of {package}'s build"))?;
    Ok(())
}

/// Puts the release public keys and the list of withdrawn ones into the system tree
/// `rootfs`, as files of the base itself: no program's package has them, so no update of
/// a program can change them. The folder is there even without a key (a build without
/// one says so): the system then refuses every release.
pub(crate) fn add_release_keys(repo: &Path, rootfs: &Path) -> Result<()> {
    const DIR: &str = "usr/share/levitate/release-keys";
    let tree = tempfile::Builder::new().prefix("release-keys-").tempdir()?;
    let keys = tree.path().join(DIR);
    fs::create_dir_all(&keys)?;
    if copy_release_keys(repo, &keys)? == 0 {
        crate::tprintln!(
            "[release-keys] no key in {RELEASE_KEYS_DIR}/*.pub: this image will refuse every release \
             (make one with `levitate-release-key keygen`, docs/release-keys.md)"
        );
    }
    crate::prebuilt::normalize_modes(tree.path())?;
    crate::own_programs::place(tree.path(), rootfs, |path| path.starts_with(DIR))
}

/// The name recmcp gives this system's server in the people's settings:
/// `/etc/os-release`'s ID without its `os`, as `docs/recmcp/HOSTS.md` says.
pub(crate) fn recmcp_system_name(distro: &str) -> Result<&'static str> {
    match distro {
        "levitate" => Ok("levitate"),
        "ember" => Ok("ember"),
        "acorn" => Ok("acorn"),
        "bloodloss" => Ok("bloodloss"),
        other => bail!("recmcp has no server name for distro '{other}'"),
    }
}

/// The folder install-tools.rhai copies under `usr/share/licenses/` with recipe:
/// `levitate-tools/` (the project's `LICENSE-MIT` and `LICENSE-APACHE` and
/// [`tools_notice`]) and `ginux/` (Ginux's `LICENSE` and `NOTICE` and
/// [`crate::notices::ginux`]).
fn write_licences(repo: &Path, dir: &Path) -> Result<()> {
    crate::notices::write_dir(repo, &dir.join("levitate-tools"), &tools_notice(repo)?)?;
    let ginux = dir.join("ginux");
    fs::create_dir_all(&ginux)?;
    for file in ["LICENSE", "NOTICE"] {
        fs::copy(repo.join("tools/ginux").join(file), ginux.join(file))
            .with_context(|| format!("copying tools/ginux/{file} (is the submodule checked out?)"))?;
    }
    fs::write(ginux.join(crate::notices::NOTICE_FILE), crate::notices::ginux(repo)?.render())?;
    crate::prebuilt::normalize_modes(dir)?;
    Ok(())
}

/// Set to leave a revocation floor that no committed root key verifies out of the image.
const OMIT_FLOOR_ENV: &str = "LEVITATE_OMIT_REVOCATION_FLOOR";

/// Whether one line of `sig_text` verifies `bytes` with a tracked `*.root.pub` of `dir`,
/// the rule recupdate applies to the floor (tools/recupdate/src/trust.rs `verify_list`).
/// Only tracked root keys count, matching the keys the image carries.
fn floor_signed_by_root(dir: &Path, tracked: &[String], bytes: &[u8], sig_text: &str) -> Result<()> {
    use base64::Engine;
    let b64 = base64::engine::general_purpose::STANDARD;
    let mut roots = Vec::new();
    for name in tracked.iter().filter(|n| n.ends_with(".root.pub")) {
        let path = dir.join(name);
        let key_name = name.strip_suffix(".pub").unwrap_or(name);
        let raw = b64
            .decode(fs::read_to_string(&path)?.trim())
            .ok()
            .and_then(|r| <[u8; 32]>::try_from(r).ok())
            .and_then(|r| ed25519_dalek::VerifyingKey::from_bytes(&r).ok())
            .with_context(|| format!("{} is not an Ed25519 public key", path.display()))?;
        roots.push((key_name.to_owned(), raw));
    }
    if roots.is_empty() {
        bail!("no root key (*.root.pub) is committed, and only a root key may sign the list");
    }
    let lines: Vec<ed25519_dalek::Signature> = sig_text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .filter_map(|l| b64.decode(l).ok().and_then(|r| <[u8; 64]>::try_from(r).ok()))
        .map(|r| ed25519_dalek::Signature::from_bytes(&r))
        .collect();
    if roots.iter().any(|(_, key)| lines.iter().any(|sig| key.verify_strict(bytes, sig).is_ok())) {
        return Ok(());
    }
    bail!(
        "its signature matches none of the committed root keys ({})",
        roots.iter().map(|(n, _)| format!("{n}.pub")).collect::<Vec<_>>().join(", ")
    )
}

/// The tracked files directly in [`RELEASE_KEYS_DIR`]: `git ls-files` only, so an
/// untracked file left in the folder can never enter an image's trust set (an untracked
/// `.pub` would otherwise become a trust root of the next base).
fn tracked_key_files(repo: &Path) -> Result<Vec<String>> {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["ls-files", "-z", "--cached", "--", RELEASE_KEYS_DIR])
        .output()
        .context("running git ls-files for the release keys")?;
    anyhow::ensure!(
        output.status.success(),
        "git ls-files for {RELEASE_KEYS_DIR} failed: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    let prefix = format!("{RELEASE_KEYS_DIR}/");
    let mut names: Vec<String> = output
        .stdout
        .split(|b| *b == 0)
        .filter_map(|entry| {
            let path = std::str::from_utf8(entry).ok().filter(|p| !p.is_empty())?;
            let name = path.strip_prefix(&prefix)?;
            // Only the folder's own files (no subfolder).
            if name.contains('/') {
                return None;
            }
            Some(name.to_owned())
        })
        .collect();
    names.sort();
    Ok(names)
}

/// Copies every tracked `*.pub` of [`RELEASE_KEYS_DIR`] into `into` (nothing else of
/// that folder: its README stays out of the image) and returns how many.
fn copy_release_keys(repo: &Path, into: &Path) -> Result<usize> {
    let dir = repo.join(RELEASE_KEYS_DIR);
    if !dir.is_dir() {
        return Ok(0);
    }
    let tracked = tracked_key_files(repo)
        .with_context(|| format!("listing the tracked files in {RELEASE_KEYS_DIR}"))?;
    let mut found = 0;
    let mut names: Vec<&String> = tracked.iter().filter(|n| n.ends_with(".pub")).collect();
    names.sort();
    for name in names {
        let path = dir.join(name);
        anyhow::ensure!(fs::symlink_metadata(&path).with_context(|| format!("reading {RELEASE_KEYS_DIR}/{name}"))?.is_file(), "{RELEASE_KEYS_DIR}/{name} is not a regular file");
        let text = fs::read_to_string(&path).with_context(|| format!("reading {RELEASE_KEYS_DIR}/{name}"))?;
        let key = text.trim();
        if key.len() != 44 || !key.ends_with('=') || text.trim_end_matches('\n').contains('\n') {
            bail!("{RELEASE_KEYS_DIR}/{name} is not one base64 Ed25519 public key line (levitate-release-key keygen prints it)");
        }
        fs::write(into.join(name), format!("{key}\n"))?;
        found += 1;
    }
    // The revocation floor: the root-signed list of withdrawn keys, which recupdate unites
    // with the lists it fetches. Both files or neither, and only when both are tracked:
    // an untracked floor on disk is never shipped (the release build refuses untracked
    // files under distro/keys/).
    let list = dir.join(REVOCATION_FILE);
    let sig = dir.join(format!("{REVOCATION_FILE}.sig"));
    let has = |name: &str| tracked.iter().any(|tracked| tracked == name);
    match (has(REVOCATION_FILE), has(&format!("{REVOCATION_FILE}.sig"))) {
        (true, true) => {
            let bytes = fs::read(&list).with_context(|| format!("reading {RELEASE_KEYS_DIR}/{REVOCATION_FILE}"))?;
            let value: serde_json::Value = serde_json::from_slice(&bytes)
                .with_context(|| format!("{RELEASE_KEYS_DIR}/{REVOCATION_FILE} is not JSON"))?;
            if value["kind"] != "revoked" || value["schema"] != 1 || !value["serial"].is_u64() || !value["revoked"].is_array() {
                bail!("{RELEASE_KEYS_DIR}/{REVOCATION_FILE} is not a schema 1 list of withdrawn keys (kind \"revoked\", schema, serial, revoked)");
            }
            let sig_text = fs::read_to_string(&sig)
                .with_context(|| format!("reading {RELEASE_KEYS_DIR}/{REVOCATION_FILE}.sig"))?;
            // recupdate refuses every command when the floor it ships with does not verify with
            // one of its root keys, so a bad floor never goes into an image.
            if let Err(why) = floor_signed_by_root(&dir, &tracked, &bytes, &sig_text) {
                if std::env::var_os(OMIT_FLOOR_ENV).is_some_and(|v| !v.is_empty() && v != "0") {
                    crate::tprintln!(
                        "[release-keys] warning: left the revocation floor out of this image because of \
                         {OMIT_FLOOR_ENV}: {why}"
                    );
                    return Ok(found);
                }
                bail!(
                    "{RELEASE_KEYS_DIR}/{REVOCATION_FILE} does not count as a revocation floor: {why}. Installed \
                     systems would refuse every update command with it. Commit the root public key that signed it \
                     as <name>.root.pub, or publish a list signed by a committed root key with `cargo xtask release \
                     revoke --publish`; to build without the floor, set {OMIT_FLOOR_ENV}=1"
                );
            }
            fs::write(into.join(REVOCATION_FILE), &bytes)?;
            fs::write(into.join(format!("{REVOCATION_FILE}.sig")), sig_text.as_bytes())
                .with_context(|| format!("copying {RELEASE_KEYS_DIR}/{REVOCATION_FILE}.sig"))?;
        }
        (false, false) => {}
        (true, false) => bail!(
            "{RELEASE_KEYS_DIR}/{REVOCATION_FILE} has no {REVOCATION_FILE}.sig; publish it with `cargo xtask release revoke --publish`, which copies both"
        ),
        (false, true) => bail!(
            "{RELEASE_KEYS_DIR}/{REVOCATION_FILE}.sig has no {REVOCATION_FILE}; remove the signature or restore the list"
        ),
    }
    Ok(found)
}
