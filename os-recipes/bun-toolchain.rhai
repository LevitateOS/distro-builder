const RECIPE_API = 1;
// Pinned compiler and target runtime for the TUI producer. Acquisition and
// extraction belong here; the builder only selects the runtime via a typed input.
// The archives to download depend on the runtime_target input, so they are
// downloaded in build, not declared as SOURCES.
const NEEDS = #{
    inputs: #{ runtime_target: "file" },
    outputs: #{ compiler: "file", runtime: "file" },
    network: ["github.com:443", "release-assets.githubusercontent.com:443"],
    network_max_bytes: 536870912,
    memory_mib: 4096,
    timeout_secs: 600,
    runtime: "minimal",
};
const PACKAGE = #{ name: "bun-toolchain", version: "1.5.0", description: "Pinned Bun compiler and target runtime for the TUI producer" };

fn digest(target) {
    if target == "bun-linux-x64" { return "a88270d43012c3dd0bf41f1977af753851c383b179c889ae1dba822c43533b8e"; }
    if target == "bun-linux-x64-musl" { return "f8fbc2b0bdb495733e70306a627e4ea86d82ae6d4193b7f0a1c941a7c33f7d71"; }
    throw "unsupported Bun target: " + target;
}

fn build(src, out) {
    let target = trim(read_file(INPUTS.runtime_target));
    if target != "bun-linux-x64" && target != "bun-linux-x64-musl" {
        throw "unsupported Bun target: " + target;
    }
    // The compiler always runs on the build host (bun-linux-x64); the runtime is the target's.
    let targets = ["bun-linux-x64"];
    if target != "bun-linux-x64" { targets.push(target); }
    let unpacked = join_path(WORK, "unpacked");
    mkdir(unpacked);
    for name in targets {
        let archive = join_path(WORK, name + ".zip");
        download("https://github.com/oven-sh/bun/releases/download/bun-v1.5.0/" + name + ".zip",
            archive, digest(name));
        extract_with_format(archive, unpacked, "zip");
        if !is_file(join_path(unpacked, name + "/bun")) { throw "Bun archive lacks " + name + "/bun"; }
    }
    copy_file(join_path(unpacked, "bun-linux-x64/bun"), out.compiler);
    copy_file(join_path(unpacked, target + "/bun"), out.runtime);
    chmod(out.compiler, 0o755);
    chmod(out.runtime, 0o755);
}

fn verify(out) {
    if !is_file(out.compiler) { throw "the Bun compiler is missing"; }
    if !is_file(out.runtime) { throw "the Bun runtime is missing"; }
}
