const RECIPE_API = 1;
// Compile the binaries of one Blood tool package with the pinned Blood toolchain
// (`blood-toolchain.rhai`).
//   --input source=<prepared Blood source tree with workspace.blood and notice/head.txt>
//   --define ENTRIES=<comma-separated entry:bin pairs>
// Outputs `bins/` containing each compiled executable (named canonically, e.g.
// `recab`, `recagent`, ...) and `THIRD-PARTY-LICENSES.txt`.
const NEEDS = #{
    inputs: #{ source: "directory" },
    defines: #{ ENTRIES: "" },
    outputs: #{ bins: "directory" },
    memory_mib: 8192,
    storage_max_objects: 65536,
    storage_max_bytes: 6442450944,
    timeout_secs: 7200,
};
const PACKAGE = #{
    name: "blood-tool",
    description: "Compile one Blood tool package's binaries with the pinned Blood toolchain",
};
let build_deps = ["blood-toolchain"];

const RULE = "================================================================================";

fn parse_entries() {
    if DEFINES.ENTRIES == "" {
        throw "Define ENTRIES as comma-separated entry:bin pairs (e.g. ab.main:recab)";
    }
    let parsed = [];
    for item in DEFINES.ENTRIES.split(",") {
        let pair = item.split(":");
        if pair.len() != 2 || pair[0] == "" || pair[1] == "" {
            throw "Invalid ENTRIES item '" + item + "'; expected entry:bin";
        }
        parsed.push(pair);
    }
    parsed
}

fn trim_end(text) {
    let t = text;
    while t.len() > 0 && (t.ends_with("\n") || t.ends_with(" ") || t.ends_with("\r") || t.ends_with("\t")) {
        t.pop();
    }
    t
}

fn find_blood_root(unpacked) {
    if is_file(join_path(unpacked, "blood")) && is_dir(join_path(unpacked, "std-store")) {
        return unpacked;
    }
    for entry in glob_list(join_path(unpacked, "*")) {
        if is_dir(entry) && is_file(join_path(entry, "blood")) && is_dir(join_path(entry, "std-store")) {
            return entry;
        }
    }
    throw "the Blood archive contains no directory with blood and std-store";
}

fn write_notice(blood, out_path) {
    let text = trim_end(read_file(join_path(INPUTS.source, "notice/head.txt"))) + "\n";
    let entries = [
        ["Blood runtime LICENSE", "LICENSE"],
        ["Blood runtime THIRD-PARTY-NOTICES", "THIRD-PARTY-NOTICES.md"],
        ["Blood runtime UNICODE-LICENSE", "UNICODE-LICENSE.txt"],
    ];
    for item in entries {
        let file = join_path(blood, item[1]);
        if is_file(file) {
            text += "\n" + RULE + "\n" + item[0] + " (" + item[1] + ")\n\n" + trim_end(read_file(file)) + "\n";
        }
    }
    write_file(out_path, text);
    chmod(out_path, 0o644);
}

fn build(src, out) {
    if !is_file(join_path(INPUTS.source, "workspace.blood")) {
        throw "source input lacks workspace.blood";
    }
    if !is_file(join_path(INPUTS.source, "notice/head.txt")) {
        throw "source input lacks notice/head.txt";
    }
    let entries = parse_entries();
    let tc = DEPS["blood-toolchain"];
    let work_src = join_path(WORK, "src");
    let blood_db = join_path(WORK, "blood-db");
    let blood_cache = join_path(WORK, "blood-cache");
    mkdir(work_src);
    mkdir(blood_db);
    mkdir(blood_cache);
    copy_tree_contents(INPUTS.source, work_src);
    let blood_unpacked = join_path(WORK, "blood");
    mkdir(blood_unpacked);
    extract(join_path(tc, "blood.tar.gz"), blood_unpacked);
    let blood = find_blood_root(blood_unpacked);
    chmod(join_path(blood, "blood"), 0o755);

    let env = #{
        PATH: blood + ":" + tc + "/clang/usr/bin:/usr/local/bin:/usr/bin:/bin",
        LD_LIBRARY_PATH: tc + "/clang/usr/lib64:/usr/lib64:/usr/lib",
        BLOOD_CC: tc + "/clang/usr/bin/clang",
        BLOOD_CPU: "generic",
        BLOOD_DAEMON: "0",
        BLOOD_CACHE_DIR: blood_cache,
        BLOOD_JOBS: JOBS.to_string(),
    };

    let done = 0;
    progress(0, entries.len(), "binaries built");
    for pair in entries {
        let entry = pair[0];
        let bin = pair[1];
        let target = join_path(out, bin);
        exec_checked(
            join_path(blood, "blood"),
            ["build", entry, "--release", "--db", blood_db, "-o", target],
            #{ cwd: work_src, env: env },
        );
        chmod(target, 0o755);
        let version = trim(exec_output(target, ["--version"]));
        if version == "" {
            throw bin + " --version returned empty output";
        }
        done += 1;
        progress(done, entries.len(), "binaries built");
    }

    write_notice(blood, join_path(out, "THIRD-PARTY-LICENSES.txt"));
}

fn verify(out) {
    for pair in parse_entries() {
        let bin = pair[1];
        if !is_file(join_path(out, bin)) {
            throw bin + " output is missing";
        }
    }
    if !is_file(join_path(out, "THIRD-PARTY-LICENSES.txt")) {
        throw "the third-party notice is missing";
    }
}
