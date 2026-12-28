//! Third-party notices for the project's binaries (REC-19).
//!
//! Every Rust program the project ships links crates from crates.io, Rust's
//! standard library and, when it is a static musl program, musl. Most of their
//! licences ask that the licence text goes with the binary. A [`Notice`]
//! collects them: [`Notice::add_workspace`] runs `cargo metadata --offline
//! --filter-platform x86_64-unknown-linux-musl` on a Cargo workspace (a
//! prepared tool source with its `vendor/` folder, or a checkout) and walks the
//! normal dependencies of the given packages only (build dependencies and proc
//! macros are not in the binary). For each crate it takes the licence expression
//! and every file of the crate root whose name starts with `LICENSE`, `LICENCE`,
//! `COPYING`, `NOTICE` or `COPYRIGHT`; a crate that ships none gets the standard
//! text from `LICENSES/<id>.txt` and a line saying so. [`Notice::add_rust_std`]
//! adds Rust's standard library from the pinned toolchain's `rust-src`, and
//! [`Notice::add_musl`] musl from `LICENSES/third-party/musl-<version>-COPYRIGHT`.
//!
//! [`Notice::render`] writes `THIRD-PARTY-LICENSES.txt` (component, version,
//! licence, repository, then the texts verbatim); [`Notice::spdx_union`] is the
//! SPDX expression of everything listed. Our own crates (path packages of the
//! workspace) are not listed: the project's `LICENSE-MIT` and `LICENSE-APACHE`
//! cover them and are installed beside the notice.
//!
//! Users: `recipe::tools` writes a notice into every prepared crate source
//! (`notice/`, so it is part of the source closure and of the prebuilt key),
//! the image's `levitate-tools` notice and Ginux's notice; the TUI's head
//! ([`Entry`] rendering is shared with `os-recipes/tui-binary.rhai`); and
//! `cargo xtask release recipe` (recipe-pm's licence tag and its notices).
use anyhow::{bail, Context, Result};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

use crate::process::Cmd;

/// The notice's file name, wherever it is installed.
pub const NOTICE_FILE: &str = "THIRD-PARTY-LICENSES.txt";
/// The folder a prepared crate source keeps its notice in, with the project's
/// licence files (`LICENSE-MIT`, `LICENSE-APACHE`).
pub const NOTICE_DIR: &str = "notice";
/// The target the static tools are built for; dependencies of other platforms are left out.
pub const TARGET: &str = "x86_64-unknown-linux-musl";
/// The project's own licence files, at the repository root.
pub const PROJECT_LICENCES: [&str; 2] = ["LICENSE-MIT", "LICENSE-APACHE"];
/// The Ginux packages whose programs ship: the runtime (`ginux-init`), the CLI,
/// the image tool (`ginux-oci`) and the allocator (`recipe::ginux::tools`).
pub const GINUX_PACKAGES: [&str; 4] = ["ginux-init", "ginux-cli", "ginux-oci", "ginux-allocator"];
/// The Ginux checkout, relative to the repository.
const GINUX_DIR: &str = "tools/ginux";

/// The prefixes (upper case) of the licence and notice files taken from a crate root.
const LICENCE_PREFIXES: [&str; 5] = ["LICENSE", "LICENCE", "COPYING", "NOTICE", "COPYRIGHT"];
/// Names the standard library folder (`.../lib/rustlib/src/rust/library`) when
/// the pinned toolchain's `rust-src` is not installed through rustup.
const RUST_SRC_ENV: &str = "LEVITATE_RUST_SRC";
/// The same folder in an installed toolchain.
const RUST_SRC: &str = "lib/rustlib/src/rust/library";
/// Names the musl version when the pinned Rust is not in [`RUST_MUSL`].
const MUSL_ENV: &str = "LEVITATE_MUSL_VERSION";
/// Lets a crate without licence file and without a standard text in `LICENSES/`
/// through, with a line saying the text is missing.
const MISSING_TEXT_ENV: &str = "LEVITATE_NOTICES_ALLOW_MISSING_TEXT";
/// The musl each pinned Rust release's musl target bundles (its
/// `lib/rustlib/x86_64-unknown-linux-musl/lib/self-contained/libc.a`). A new
/// Rust pin adds its row and, when musl changed, the new COPYRIGHT file. 1.89.0
/// is the Rust of the uutils coreutils release (`core_utilities`).
const RUST_MUSL: &[(&str, &str)] = &[("1.99.0", "1.2.5"), ("1.89.0", "1.2.3")];
/// The line between entries.
const RULE: &str = "================================================================================";

/// One licence or notice file, verbatim.
#[derive(Clone, Debug)]
pub struct Text {
    pub file: String,
    pub body: String,
}

/// One component of a notice.
#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub version: String,
    /// The SPDX expression.
    pub licence: String,
    pub repository: String,
    /// Lines after the repository (where a text comes from, when it is not the component's own).
    pub notes: Vec<String>,
    pub texts: Vec<Text>,
}

impl Entry {
    /// The entry as `THIRD-PARTY-LICENSES.txt` holds it (`os-recipes/tui-binary.rhai`
    /// writes its npm entries the same way).
    pub fn render(&self) -> String {
        let mut out = format!(
            "\n{RULE}\n{} {}\nLicence: {}\nRepository: {}\n",
            self.name, self.version, self.licence, self.repository
        );
        for note in &self.notes {
            out.push_str(note);
            out.push('\n');
        }
        for text in &self.texts {
            out.push_str(&format!("\n--- {} ---\n{}\n", text.file, text.body.trim_end()));
        }
        out
    }
}

/// A third-party notice: fixed entries (Rust's standard library, musl, a
/// runtime) first, then every crate by name and version.
#[derive(Clone, Debug)]
pub struct Notice {
    title: String,
    preface: Vec<String>,
    fixed: Vec<Entry>,
    crates: BTreeMap<(String, String), Entry>,
}

impl Notice {
    /// An empty notice for the programs `title` names.
    pub fn new(title: impl Into<String>) -> Self {
        Self { title: title.into(), preface: Vec::new(), fixed: Vec::new(), crates: BTreeMap::new() }
    }

    /// A line of the preface, under the title.
    pub fn note(&mut self, line: impl Into<String>) {
        self.preface.push(line.into());
    }

    /// Adds a fixed entry (once per name and version: one notice may cover
    /// programs compiled with two Rusts).
    pub fn add_fixed(&mut self, entry: Entry) {
        if !self.fixed.iter().any(|e| e.name == entry.name && e.version == entry.version) {
            self.fixed.push(entry);
        }
    }

    /// Adds every entry of `other` this notice lacks.
    pub fn merge(&mut self, other: Notice) {
        for entry in other.fixed {
            self.add_fixed(entry);
        }
        for (key, entry) in other.crates {
            self.crates.entry(key).or_insert(entry);
        }
    }

    /// Adds the crates the binaries of `packages` link: the normal dependencies of
    /// those workspace packages, transitively, on [`TARGET`], without proc macros.
    /// `manifest` is the workspace's `Cargo.toml`; `vendor`, when given, is its
    /// vendored crates folder (a prepared tool source names it at
    /// `/inputs/source/vendor`, where only a recipe run sees it).
    pub fn add_workspace(&mut self, repo: &Path, manifest: &Path, vendor: Option<&Path>, packages: &[&str]) -> Result<()> {
        self.add_linked(repo, &workspace_metadata(manifest, vendor, TARGET, &[])?, packages)
    }

    /// [`Notice::add_workspace`] for a crate graph already read ([`workspace_metadata`]).
    pub fn add_linked(&mut self, repo: &Path, metadata: &Value, packages: &[&str]) -> Result<()> {
        for package in linked_packages(metadata, packages)? {
            if package["source"].is_null() {
                // The workspace's own crates: its licence files cover them.
                continue;
            }
            let entry = crate_entry(repo, package, &[])?;
            self.crates.entry((entry.name.clone(), entry.version.clone())).or_insert(entry);
        }
        Ok(())
    }

    /// Adds the OpenSSL that the crate `openssl-src` of `metadata` compiles and the
    /// program links statically: a build dependency, so [`Notice::add_linked`] leaves
    /// it out.
    pub fn add_openssl_src(&mut self, metadata: &Value) -> Result<()> {
        let package = metadata["packages"]
            .as_array()
            .and_then(|packages| packages.iter().find(|p| p["name"] == "openssl-src"))
            .context("the crate graph has no openssl-src")?;
        // 300.6.1+3.6.3: the crate's version and OpenSSL's.
        let version = package["version"].as_str().and_then(|v| v.split_once('+')).context("openssl-src names no OpenSSL version")?.1;
        let file = crate_root(package)?.join("openssl/LICENSE.txt");
        self.add_fixed(Entry {
            name: "OpenSSL".into(),
            version: version.into(),
            licence: "Apache-2.0".into(),
            repository: "https://github.com/openssl/openssl".into(),
            notes: vec!["libcrypto, which upstream's glibc program links statically.".into()],
            texts: vec![Text { file: "LICENSE.txt".into(), body: read_text(&file)? }],
        });
        Ok(())
    }

    /// Adds Rust's standard library as the pinned toolchain's `rust-src` gives it
    /// (`std` and what it links on [`TARGET`]): one entry for the library itself
    /// and one per crates.io crate it vendors.
    pub fn add_rust_std(&mut self, repo: &Path) -> Result<()> {
        let version = pinned_rust_version(repo)?;
        self.add_rust_std_version(repo, &version)
    }

    /// [`Notice::add_rust_std`] for Rust `version` (an older tree's pin), with the
    /// standard texts from `repo`'s `LICENSES/`.
    pub fn add_rust_std_version(&mut self, repo: &Path, version: &str) -> Result<()> {
        let version = version.to_string();
        let (library, sysroot) = rust_src_library(&version)?;
        let cargo = sysroot.as_ref().map(|s| s.join("bin/cargo")).filter(|p| p.is_file());
        let rustc = sysroot.as_ref().map(|s| s.join("bin/rustc")).filter(|p| p.is_file());
        let mut cmd = Cmd::new(cargo.as_deref().unwrap_or(Path::new("cargo")))
            .args(["metadata", "--offline", "--format-version", "1", "--filter-platform", TARGET, "--manifest-path"])
            .arg(library.join("Cargo.toml"))
            // The library's own .cargo/config.toml points crates.io at its vendor/ folder.
            .dir(&library)
            // The library's manifest uses unstable cargo features.
            .env("RUSTC_BOOTSTRAP", "1")
            .error_msg(format!("reading the crate graph of Rust {version}'s standard library ('{}')", library.display()));
        if let Some(rustc) = &rustc {
            cmd = cmd.env("RUSTC", rustc);
        }
        let metadata: Value = serde_json::from_str(&cmd.run()?.stdout).context("parsing cargo metadata")?;
        let mut licences = BTreeSet::new();
        let mut texts: Vec<Text> = Vec::new();
        let mut seen_files = BTreeSet::new();
        let mut vendored = Vec::new();
        for package in linked_packages(&metadata, &["std"])? {
            if !package["source"].is_null() {
                vendored.push(package);
                continue;
            }
            if let Some(licence) = package["license"].as_str() {
                licences.insert(normalize(licence));
            }
            // A library crate's licence files may sit in a parent folder of the crate
            // (compiler-builtins), below `library/`.
            let mut dir = crate_root(package)?;
            while dir.starts_with(&library) && dir != library {
                for file in licence_files(&dir)? {
                    if seen_files.insert(file.clone()) {
                        let relative = file.strip_prefix(&library).unwrap_or(&file).display().to_string();
                        texts.push(Text { file: format!("library/{relative}"), body: read_text(&file)? });
                    }
                }
                dir = dir.parent().context("a crate folder has a parent")?.to_path_buf();
            }
        }
        let licence = union_of(licences.iter().cloned());
        let mut notes = vec![
            "Copyright (c) The Rust Project Contributors.".to_string(),
            format!("Rust's standard library (std, core, alloc and the crates of Rust {version}'s library/ folder they link) is linked into every Rust program."),
        ];
        // std, core and alloc ship no licence file of their own in rust-src.
        let mut standard = BTreeSet::new();
        for licence in &licences {
            standard.extend(licence_ids(licence));
        }
        if !standard.is_empty() {
            notes.push("The standard texts of its licences follow the files rust-src ships.".to_string());
            texts.extend(standard_texts(repo, "Rust's standard library", &standard)?);
        }
        self.add_fixed(Entry {
            name: "Rust standard library".into(),
            version,
            licence,
            repository: "https://github.com/rust-lang/rust".into(),
            notes,
            texts,
        });
        for package in vendored {
            let entry = crate_entry(repo, package, &["Linked as part of Rust's standard library."])?;
            self.crates.entry((entry.name.clone(), entry.version.clone())).or_insert(entry);
        }
        Ok(())
    }

    /// Adds musl, which Rust's musl target links statically, from
    /// `LICENSES/third-party/musl-<version>-COPYRIGHT`.
    pub fn add_musl(&mut self, repo: &Path) -> Result<()> {
        let rust = pinned_rust_version(repo)?;
        self.add_musl_for(repo, &rust)
    }

    /// [`Notice::add_musl`] for the musl that Rust `rust` (an older tree's pin) bundles,
    /// with musl's COPYRIGHT from `repo`'s `LICENSES/third-party/`.
    pub fn add_musl_for(&mut self, repo: &Path, rust: &str) -> Result<()> {
        let version = match std::env::var(MUSL_ENV).ok().filter(|v| !v.is_empty()) {
            Some(version) => version,
            None => RUST_MUSL
                .iter()
                .find(|(r, _)| *r == rust)
                .map(|(_, musl)| musl.to_string())
                .with_context(|| {
                    format!(
                        "the pinned Rust is {rust}, and distro/builder/src/notices.rs (RUST_MUSL) does not say which musl its \
                         musl target bundles. Look it up (strings of lib/rustlib/x86_64-unknown-linux-musl/lib/self-contained/libc.a \
                         name it), commit musl's COPYRIGHT of that version as LICENSES/third-party/musl-<version>-COPYRIGHT and add \
                         the row; or set {MUSL_ENV}=<version> for this run"
                    )
                })?,
        };
        let file = repo.join(format!("LICENSES/third-party/musl-{version}-COPYRIGHT"));
        let body = read_text(&file).with_context(|| {
            format!(
                "musl {version}'s COPYRIGHT is not committed: fetch https://git.musl-libc.org/cgit/musl/plain/COPYRIGHT?h=v{version} \
                 into {}",
                file.display()
            )
        })?;
        self.add_fixed(Entry {
            name: "musl".into(),
            version,
            licence: "MIT".into(),
            repository: "https://musl.libc.org".into(),
            notes: vec![format!("The C library Rust {rust}'s musl target links statically.")],
            texts: vec![Text { file: "COPYRIGHT".into(), body }],
        });
        Ok(())
    }

    /// The SPDX expression of every listed component: each distinct expression,
    /// joined with AND, in parentheses whenever it has an operator (so the result
    /// can be joined with AND again).
    pub fn spdx_union(&self) -> String {
        let all = || self.fixed.iter().chain(self.crates.values()).map(|e| normalize(&e.licence));
        let union = union_of(all());
        let single = all().collect::<BTreeSet<_>>().len() == 1;
        if single && union.contains(' ') { format!("({union})") } else { union }
    }

    /// `THIRD-PARTY-LICENSES.txt`.
    pub fn render(&self) -> String {
        self.render_with(true)
    }

    /// The notice; without its licence summary when `summary` is false (the TUI's
    /// recipe adds entries after it and writes its own).
    pub fn render_with(&self, summary: bool) -> String {
        let mut out = format!("Third-party licences: {}\n\n", self.title);
        for line in &self.preface {
            out.push_str(line);
            out.push('\n');
        }
        if !self.preface.is_empty() {
            out.push('\n');
        }
        out.push_str(
            "Each entry names a component linked into these programs, its version, its licence\n\
             and where its source is, then the licence and notice files it ships, verbatim.\n",
        );
        if summary {
            out.push_str(&format!("\nLicences (SPDX): {}\n", self.spdx_union()));
        }
        for entry in self.fixed.iter().chain(self.crates.values()) {
            out.push_str(&entry.render());
        }
        out
    }
}

/// The crate graph of the workspace `manifest` (`cargo metadata --offline`) for
/// `target`, with `features` on top of its default ones; `vendor` as in
/// [`Notice::add_workspace`].
pub fn workspace_metadata(manifest: &Path, vendor: Option<&Path>, target: &str, features: &[&str]) -> Result<Value> {
    let dir = manifest.parent().context("a manifest has a folder")?;
    let mut cmd = Cmd::new("cargo")
        .args(["metadata", "--offline", "--format-version", "1", "--filter-platform", target, "--manifest-path"])
        .arg(manifest)
        .dir(dir)
        .error_msg(format!(
            "reading the crate graph of '{}' (cargo metadata --offline); the crates must be vendored or in cargo's cache",
            manifest.display()
        ));
    if !features.is_empty() {
        cmd = cmd.arg("--features").arg(features.join(","));
    }
    if let Some(vendor) = vendor {
        cmd = cmd.arg("--config").arg(format!("source.vendored-sources.directory={}", toml_string(vendor)?));
    }
    serde_json::from_str(&cmd.run()?.stdout).context("parsing cargo metadata")
}

/// Writes `notice` as `dir/THIRD-PARTY-LICENSES.txt`, with the project's
/// `LICENSE-MIT` and `LICENSE-APACHE` beside it.
pub fn write_dir(repo: &Path, dir: &Path, notice: &Notice) -> Result<()> {
    fs::create_dir_all(dir).with_context(|| format!("creating '{}'", dir.display()))?;
    fs::write(dir.join(NOTICE_FILE), notice.render())?;
    for file in PROJECT_LICENCES {
        fs::copy(repo.join(file), dir.join(file)).with_context(|| format!("copying {file} from the repository root"))?;
    }
    Ok(())
}

/// The notice of the Ginux programs Recipe ships ([`GINUX_PACKAGES`]), from
/// `tools/ginux`'s own workspace: its crates.io crates, Rust's standard library and
/// musl (the CLI and image tool are static musl programs).
pub fn ginux(repo: &Path) -> Result<Notice> {
    ginux_of(repo, repo)
}

/// [`ginux`] of the checkout `tree` (an older release's worktree): its Ginux
/// workspace and its pinned Rust, with the standard texts from `repo`.
pub fn ginux_of(repo: &Path, tree: &Path) -> Result<Notice> {
    let mut notice = Notice::new("Ginux (ginux CLI, helper, image tool, runtime and allocator)");
    notice.note("Ginux's own licence (Apache-2.0) and NOTICE are installed beside this file.");
    notice.add_workspace(repo, &tree.join(GINUX_DIR).join("Cargo.toml"), None, &GINUX_PACKAGES)?;
    let rust = pinned_rust_version(tree)?;
    notice.add_rust_std_version(repo, &rust)?;
    notice.add_musl_for(repo, &rust)?;
    Ok(notice)
}

/// The Rust the compiler image holds (`tools/recipe/bootstrap/product-ci.json`
/// names the image manifest, whose `rust.path` is the pinned toolchain archive,
/// `toolchain/rust-<version>-<host>.tar.gz`).
pub fn pinned_rust_version(repo: &Path) -> Result<String> {
    let bootstrap = repo.join("tools/recipe/bootstrap");
    let read = |path: &Path| -> Result<Value> {
        serde_json::from_str(&fs::read_to_string(path).with_context(|| format!("reading '{}'", path.display()))?)
            .with_context(|| format!("parsing '{}'", path.display()))
    };
    let ci = read(&bootstrap.join("product-ci.json"))?;
    let manifest = ci["image_manifest"].as_str().context("product-ci.json names no image_manifest")?;
    let image = read(&bootstrap.join(manifest))?;
    let archive = image["rust"]["path"].as_str().with_context(|| format!("{manifest} names no rust.path"))?;
    let name = Path::new(archive).file_name().and_then(|n| n.to_str()).unwrap_or(archive);
    name.strip_prefix("rust-")
        .and_then(|rest| rest.split_once("-x86_64"))
        .map(|(version, _)| version.to_string())
        .with_context(|| format!("{manifest}'s rust.path '{archive}' is not rust-<version>-x86_64-...tar.gz"))
}

/// The pinned toolchain's standard library folder from its `rust-src`, and the
/// toolchain's sysroot when it was found through rustup or `rustc`.
pub(crate) fn rust_src_library(version: &str) -> Result<(PathBuf, Option<PathBuf>)> {
    let sysroot = |cmd: Cmd| cmd.run().ok().map(|o| PathBuf::from(o.stdout.trim())).filter(|p| p.is_dir());
    let found = sysroot(Cmd::new("rustup").args(["run", version, "rustc", "--print", "sysroot"])).or_else(|| {
        let current = Cmd::new("rustc").arg("--version").run().ok()?;
        current
            .stdout
            .starts_with(&format!("rustc {version} "))
            .then(|| sysroot(Cmd::new("rustc").args(["--print", "sysroot"])))
            .flatten()
    });
    let installed = found.as_ref().is_some_and(|root| root.join(RUST_SRC).join("std/Cargo.toml").is_file());
    // One notice can need two Rusts, and the variable names one folder: it is for
    // the Rust that is not installed.
    if let Some(path) = std::env::var_os(RUST_SRC_ENV).filter(|v| !installed && !v.is_empty()) {
        let library = PathBuf::from(path);
        if !library.join("std/Cargo.toml").is_file() {
            bail!("{RUST_SRC_ENV}='{}' is not Rust's library/ folder (it has no std/Cargo.toml)", library.display());
        }
        return Ok((library, None));
    }
    let Some(root) = found else {
        bail!(
            "the notices take Rust's standard library from the pinned toolchain's rust-src, and Rust {version} is not \
             installed here: run `rustup toolchain install {version} --component rust-src`, or set {RUST_SRC_ENV} to the \
             library/ folder of Rust {version}'s rust-src"
        );
    };
    let library = root.join(RUST_SRC);
    if !library.join("std/Cargo.toml").is_file() {
        bail!(
            "Rust {version} has no rust-src at '{}': run `rustup component add rust-src --toolchain {version}`, or set \
             {RUST_SRC_ENV} to the library/ folder of Rust {version}'s rust-src",
            library.display()
        );
    }
    Ok((library, Some(root)))
}

/// The packages the binaries of `roots` (workspace package names) link: the roots and,
/// transitively, their normal dependencies, proc macros left out with what only they use.
fn linked_packages<'a>(metadata: &'a Value, roots: &[&str]) -> Result<Vec<&'a Value>> {
    let packages: BTreeMap<&str, &Value> = metadata["packages"]
        .as_array()
        .context("cargo metadata has no packages")?
        .iter()
        .filter_map(|p| Some((p["id"].as_str()?, p)))
        .collect();
    let nodes: BTreeMap<&str, &Value> = metadata["resolve"]["nodes"]
        .as_array()
        .context("cargo metadata has no resolve graph")?
        .iter()
        .filter_map(|n| Some((n["id"].as_str()?, n)))
        .collect();
    let mut queue = VecDeque::new();
    for root in roots {
        let id = packages
            .iter()
            .find(|(_, p)| p["name"] == *root && p["source"].is_null())
            .map(|(id, _)| *id)
            .with_context(|| format!("the workspace has no package {root}"))?;
        queue.push_back(id);
    }
    let mut seen = BTreeSet::new();
    let mut linked = Vec::new();
    while let Some(id) = queue.pop_front() {
        if !seen.insert(id) {
            continue;
        }
        let package = packages.get(id).with_context(|| format!("cargo metadata lists no package {id}"))?;
        let proc_macro = package["targets"]
            .as_array()
            .is_some_and(|targets| targets.iter().any(|t| t["kind"].as_array().is_some_and(|k| k.iter().any(|k| k == "proc-macro"))));
        if proc_macro {
            continue;
        }
        linked.push(*package);
        let Some(node) = nodes.get(id) else { continue };
        for dep in node["deps"].as_array().into_iter().flatten() {
            let normal = dep["dep_kinds"].as_array().is_some_and(|kinds| kinds.iter().any(|k| k["kind"].is_null()));
            if normal {
                if let Some(dep_id) = dep["pkg"].as_str() {
                    queue.push_back(dep_id);
                }
            }
        }
    }
    Ok(linked)
}

/// A crate's entry: its licence, repository and licence files, or the standard texts.
fn crate_entry(repo: &Path, package: &Value, notes: &[&str]) -> Result<Entry> {
    let name = package["name"].as_str().context("a package without a name")?.to_string();
    let version = package["version"].as_str().context("a package without a version")?.to_string();
    let root = crate_root(package)?;
    let mut files = licence_files(&root)?;
    if let Some(file) = package["license_file"].as_str() {
        let path = root.join(file);
        if path.is_file() && !files.contains(&path) {
            files.push(path);
        }
    }
    let licence = match package["license"].as_str() {
        Some(licence) => normalize(licence),
        None if !files.is_empty() => format!("LicenseRef-{name}"),
        None => bail!(
            "crate {name} {version} states no licence and ships no licence file ('{}'); find its licence and add it \
             to the notice by hand in distro/builder/src/notices.rs, or drop the dependency",
            root.display()
        ),
    };
    let mut entry = Entry {
        repository: package["repository"]
            .as_str()
            .or_else(|| package["homepage"].as_str())
            .map(str::to_string)
            .unwrap_or_else(|| format!("https://crates.io/crates/{name}")),
        notes: notes.iter().map(|n| n.to_string()).collect(),
        texts: Vec::new(),
        name,
        version,
        licence,
    };
    for file in &files {
        let relative = file.strip_prefix(&root).unwrap_or(file).display().to_string();
        entry.texts.push(Text { file: relative, body: read_text(file)? });
    }
    if entry.texts.is_empty() {
        entry.notes.push("This crate ships no licence file; the standard text of its licence follows.".into());
        let ids: BTreeSet<String> = licence_ids(&entry.licence).into_iter().collect();
        let texts = standard_texts(repo, &format!("crate {} {}", entry.name, entry.version), &ids)?;
        entry.texts = texts;
    }
    Ok(entry)
}

fn crate_root(package: &Value) -> Result<PathBuf> {
    let manifest = package["manifest_path"].as_str().context("a package without a manifest path")?;
    Ok(Path::new(manifest).parent().context("a manifest has a folder")?.to_path_buf())
}

/// The licence and notice files directly in `dir`, sorted.
fn licence_files(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).with_context(|| format!("reading '{}'", dir.display()))? {
        let entry = entry?;
        let upper = entry.file_name().to_string_lossy().to_uppercase();
        if LICENCE_PREFIXES.iter().any(|p| upper.starts_with(p)) && entry.path().is_file() {
            found.push(entry.path());
        }
    }
    found.sort();
    Ok(found)
}

/// The standard texts of `ids` from `LICENSES/<id>.txt`.
fn standard_texts(repo: &Path, what: &str, ids: &BTreeSet<String>) -> Result<Vec<Text>> {
    let mut texts = Vec::new();
    for id in ids {
        match standard_text(repo, id) {
            Some(path) => texts.push(Text {
                file: format!("LICENSES/{}", path.file_name().and_then(|n| n.to_str()).unwrap_or(id)),
                body: read_text(&path)?,
            }),
            None if std::env::var_os(MISSING_TEXT_ENV).is_some_and(|v| !v.is_empty() && v != "0") => texts.push(Text {
                file: format!("LICENSES/{id}.txt"),
                body: format!("The standard text of {id} is missing from this notice ({MISSING_TEXT_ENV} was set)."),
            }),
            None => bail!(
                "{what} needs the standard text of {id}, and LICENSES/ has no {id}.txt: add the SPDX text \
                 (https://spdx.org/licenses/{id}.txt) as LICENSES/{id}.txt, or set {MISSING_TEXT_ENV}=1 to write the \
                 notice with a line saying the text is missing"
            ),
        }
    }
    Ok(texts)
}

/// `LICENSES/<id>.txt`, also without an `-only`, `-or-later` or `+` suffix (the folder
/// names GPL-2.0, LGPL-2.1 ... by their base id).
fn standard_text(repo: &Path, id: &str) -> Option<PathBuf> {
    let base = id.trim_end_matches('+').trim_end_matches("-only").trim_end_matches("-or-later");
    [id, base].iter().map(|name| repo.join("LICENSES").join(format!("{name}.txt"))).find(|p| p.is_file())
}

/// The licence ids of an SPDX expression: no operators, exceptions or LicenseRefs.
pub fn licence_ids(expression: &str) -> Vec<String> {
    let spaced = expression.replace(['(', ')'], " ");
    let mut ids = Vec::new();
    let mut after_with = false;
    for token in spaced.split_whitespace() {
        match token {
            "AND" | "OR" => after_with = false,
            "WITH" => after_with = true,
            _ if after_with => after_with = false,
            _ if token.starts_with("LicenseRef-") => {}
            _ => ids.push(token.to_string()),
        }
    }
    ids
}

/// An expression as SPDX writes it: the old `A/B` form as `A OR B`, spaces collapsed.
fn normalize(licence: &str) -> String {
    licence.replace('/', " OR ").split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Distinct expressions joined with AND, each in parentheses when it has an operator.
fn union_of(expressions: impl Iterator<Item = String>) -> String {
    let distinct: BTreeSet<String> = expressions.map(|e| normalize(&e)).filter(|e| !e.is_empty()).collect();
    if distinct.len() == 1 {
        return distinct.into_iter().next().unwrap_or_default();
    }
    distinct
        .into_iter()
        .map(|e| if e.contains(' ') { format!("({e})") } else { e })
        .collect::<Vec<_>>()
        .join(" AND ")
}

/// A text file as text; bytes that are not UTF-8 are replaced.
fn read_text(path: &Path) -> Result<String> {
    let bytes = fs::read(path).with_context(|| format!("reading '{}'", path.display()))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// `path` as a TOML string, for `cargo --config`.
fn toml_string(path: &Path) -> Result<String> {
    let text = path.to_str().with_context(|| format!("'{}' is not UTF-8", path.display()))?;
    Ok(toml::Value::String(text.to_string()).to_string())
}
