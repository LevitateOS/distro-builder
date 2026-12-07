const RECIPE_API = 1;
// Compile a TUI layer from its immutable JavaScript source closure. The entry
// and libc target are selected by the builder; package/toolchain facts and all
// acquisition, lock checking, compilation and publication belong to recipes.
// `bun install` fetches the frozen package graph itself, so nothing is
// declared as SOURCES.
// Output `notice` is the program's THIRD-PARTY-LICENSES.txt: the head the
// builder wrote (source notice/head.txt: the Bun runtime and its licence),
// then one entry per npm package of notice/npm-packages.tsv (the packages the
// apps import, walked from bun.lock by distro/builder/src/tui_binary.rs) with
// the licence and licence files of the package as this frozen install laid it
// out; a package without a licence file gets the standard text from
// notice/LICENSES/.
const NEEDS = #{
    inputs: #{ source: "directory", runtime_target: "file" },
    outputs: #{ program: "file", notice: "file" },
    network: ["registry.npmjs.org:443"],
    network_max_bytes: 1073741824,
    memory_mib: 8192,
    // The frozen graph plus its verified install cache contains about 20k
    // namespace entries; compilation/source scratch needs bounded headroom.
    storage_max_objects: 32768,
    timeout_secs: 900,
    runtime: "minimal",
};
const PACKAGE = #{ name: "tui-binary", description: "A TUI layer compiled from its JavaScript source closure" };
let build_deps = ["bun-toolchain"];

fn sha(path) { trim(exec_output("sha256sum", [path])).split(" ")[0] }

// docs/content's page index (src/generated/index.ts) is generated and
// gitignored, so the source snapshot never carries it: make it here, from the
// same sources, before the TUI that imports it is compiled. (Bun's JavaScript
// needs /dev/urandom, which every Ginux instance has.)
fn generate_docs_index(compiler, work) {
    let docs = join_path(work, "docs/content");
    if !is_file(join_path(docs, "scripts/build.ts")) { return; }
    exec_checked(compiler, ["scripts/build.ts"], #{ cwd: docs, env: #{ PWD: docs } });
    if !is_file(join_path(docs, "src/generated/index.ts")) {
        throw "docs/content/scripts/build.ts wrote no src/generated/index.ts";
    }
}

// The prefixes (upper case) of the licence and notice files of a package root.
const LICENCE_PREFIXES = ["LICENSE", "LICENCE", "COPYING", "NOTICE", "COPYRIGHT"];
const RULE = "================================================================================";

// `text` without trailing white space.
fn trim_end(text) {
    let t = text;
    while t.len() > 0 && (t.ends_with("\n") || t.ends_with(" ") || t.ends_with("\r") || t.ends_with("\t")) {
        t.pop();
    }
    t
}

// The SPDX expression a package.json states ("" when none).
fn npm_licence(manifest) {
    if manifest.contains("license") {
        let licence = manifest["license"];
        if type_of(licence) == "string" { return licence; }
        if type_of(licence) == "map" && licence.contains("type") { return licence["type"]; }
    }
    if manifest.contains("licenses") && type_of(manifest["licenses"]) == "array" {
        let ids = [];
        for licence in manifest["licenses"] {
            if type_of(licence) == "string" { ids.push(licence); }
            if type_of(licence) == "map" && licence.contains("type") { ids.push(licence["type"]); }
        }
        let joined = "";
        for id in ids {
            if joined != "" { joined += " OR "; }
            joined += id;
        }
        if ids.len() > 1 { return "(" + joined + ")"; }
        return joined;
    }
    ""
}

// Where a package's source is.
fn npm_repository(manifest) {
    if manifest.contains("repository") {
        let repository = manifest["repository"];
        if type_of(repository) == "string" { return repository; }
        if type_of(repository) == "map" && repository.contains("url") { return repository["url"]; }
    }
    "https://www.npmjs.com/package/" + manifest["name"]
}

// The licence ids of an SPDX expression (no operators, exceptions or LicenseRefs).
fn licence_ids(expression) {
    let spaced = expression;
    spaced.replace("(", " ");
    spaced.replace(")", " ");
    let ids = [];
    let after_with = false;
    for token in spaced.split(" ") {
        if token == "" { continue; }
        if token == "AND" || token == "OR" { after_with = false; continue; }
        if token == "WITH" { after_with = true; continue; }
        if after_with { after_with = false; continue; }
        if token.starts_with("LicenseRef-") { continue; }
        ids.push(token);
    }
    ids
}

// notice/LICENSES/<id>.txt, also without an -only, -or-later or + suffix.
fn standard_text(dir, id) {
    let base = id;
    for suffix in ["+", "-only", "-or-later"] {
        if base.ends_with(suffix) { base = base.sub_string(0, base.len() - suffix.len()); }
    }
    for name in [id, base] {
        let path = join_path(dir, "LICENSES/" + name + ".txt");
        if is_file(path) { return path; }
    }
    ()
}

// THIRD-PARTY-LICENSES.txt, written to `notice` (see the header).
fn write_notice(work, notice) {
    let dir = join_path(work, "notice");
    let text = read_file(join_path(dir, "head.txt"));
    let licences = [];
    let lines = read_file(join_path(dir, "npm-packages.tsv")).split("\n");
    progress(0, lines.len(), "notice entries");
    let done = 0;
    for line in lines {
        done += 1;
        if line == "" || line.starts_with("#") { continue; }
        let field = line.split("\t");
        if field.len() != 4 { throw "notice/npm-packages.tsv has a line that is not path, name, version, need: " + line; }
        let root = join_path(work, field[0]);
        let manifest_file = join_path(root, "package.json");
        if !is_file(manifest_file) {
            // Another platform's package, or one only an optional dependency asks for.
            if field[3] == "optional" { continue; }
            throw "bun install laid out no " + field[1] + " " + field[2] + " at " + field[0] +
                ", which bun.lock resolves for the apps; the builder's list (distro/builder/src/tui_binary.rs, npm_packages) and Bun disagree";
        }
        let manifest = parse_json(read_file(manifest_file));
        if manifest["name"] != field[1] || manifest["version"] != field[2] {
            throw field[0] + " holds " + manifest["name"] + " " + manifest["version"] + ", not " + field[1] + " " + field[2] + " as bun.lock says";
        }
        let files = [];
        for path in glob_list(join_path(root, "*")) {
            let upper = basename(path).to_upper();
            let matched = false;
            for prefix in LICENCE_PREFIXES { if upper.starts_with(prefix) { matched = true; } }
            if matched && is_file(path) { files.push(path); }
        }
        files.sort();
        let licence = npm_licence(manifest);
        if licence == "" && files.is_empty() {
            throw field[1] + " " + field[2] + " states no licence and ships no licence file; find its licence, or drop the dependency";
        }
        if licence == "" { licence = "LicenseRef-" + field[1]; }
        if !licences.contains(licence) { licences.push(licence); }
        text += "\n" + RULE + "\n" + field[1] + " " + field[2] + "\nLicence: " + licence + "\nRepository: " + npm_repository(manifest) + "\n";
        if files.is_empty() {
            text += "This package ships no licence file; the standard text of its licence follows.\n";
            for id in licence_ids(licence) {
                let path = standard_text(dir, id);
                if path == () {
                    throw field[1] + " " + field[2] + " needs the standard text of " + id + ", and LICENSES/ has no " + id +
                        ".txt: add the SPDX text (https://spdx.org/licenses/" + id + ".txt) as LICENSES/" + id + ".txt in the repository";
                }
                text += "\n--- LICENSES/" + basename(path) + " ---\n" + trim_end(read_file(path)) + "\n";
            }
        } else {
            for path in files {
                text += "\n--- " + basename(path) + " ---\n" + trim_end(read_file(path)) + "\n";
            }
        }
        progress(done, lines.len(), "notice entries");
    }
    licences.sort();
    let union = "";
    for licence in licences {
        if union != "" { union += " AND "; }
        if licence.contains(" ") { union += "(" + licence + ")"; } else { union += licence; }
    }
    text += "\n" + RULE + "\nLicences (SPDX) of the npm packages above: " + union + "\n";
    write_file(notice, text);
    chmod(notice, 0o644);
}

fn build(src, out) {
    let target = trim(read_file(INPUTS.runtime_target));
    let compiler = DEPS["bun-toolchain"].compiler;
    let runtime = DEPS["bun-toolchain"].runtime;

    // Install the frozen workspace dependencies into a copy of the source.
    let work = join_path(WORK, "workspace");
    mkdir(work);
    copy_tree_contents(INPUTS.source, work);
    let lock_sha = sha(join_path(INPUTS.source, "bun.lock"));
    exec_checked(compiler, ["install", "--frozen-lockfile", "--filter", "@levitate/*",
        "--network-concurrency=4", "--concurrent-scripts=1", "--linker=hoisted", "--backend", "copyfile",
        "--cache-dir", join_path(WORK, "npm-cache")], #{ cwd: work,
        // Bun's HTTP-thread ceiling is separate from the install CLI setting.
        env: #{ PWD: work, BUN_CONFIG_MAX_HTTP_REQUESTS: "4" } });
    verify_sha256(join_path(work, "bun.lock"), lock_sha);
    if !is_dir(join_path(work, "node_modules")) { throw "Bun did not install the frozen TUI graph"; }
    write_notice(work, out.notice);

    // Compile the selected TUI layer.
    generate_docs_index(compiler, work);
    let built = join_path(WORK, "program");
    exec_checked(compiler, ["build", "entry.ts", "--compile", "--minify", "--target=" + target,
        "--compile-executable-path", runtime, "--outfile", built], #{ cwd: work, env: #{ PWD: work } });
    if !is_file(built) { throw "Bun wrote no TUI program"; }
    mv(built, out.program);
    chmod(out.program, 0o755);
}
