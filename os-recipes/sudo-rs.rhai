const RECIPE_API = 1;
// The sudo-rs programs from the upstream release sudo-rs/metadata.rhai pins:
// `sudo`, `visudo`, upstream's manual pages and its licence files, side by side.
// The package-effects step of LevitateOS and EmberOS puts them into the base
// (`sudo.rhai`), where /usr/bin/sudo gets its set-user-ID bit.
const NEEDS = #{
    outputs: #{ payload: "directory" },
    network: ["github.com:443", "release-assets.githubusercontent.com:443"],
    runtime: "minimal",
};
const PACKAGE = #{ name: "sudo-rs", description: "The sudo-rs programs (Rust)" };
import "sudo-rs/metadata.rhai" as release;

fn files() {
    ["bin/sudo", "bin/visudo", "share/man/man8/sudo.8", "share/man/man8/visudo.8", "share/man/man5/sudoers.5",
     "share/doc/sudo-rs/sudo/COPYRIGHT", "share/doc/sudo-rs/sudo/LICENSE-APACHE", "share/doc/sudo-rs/sudo/LICENSE-MIT"]
}

fn build(src, out) {
    let row = release::archive();
    let archive = join_path(WORK, basename(row[2]));
    download(row[2], archive, row[3]);
    let unpacked = join_path(WORK, "unpacked");
    if is_dir(unpacked) { rm(unpacked); }
    mkdir(unpacked);
    extract(archive, unpacked);
    for file in files() {
        if !is_file(join_path(unpacked, file)) { throw "the sudo-rs release archive lacks " + file; }
        copy_file(join_path(unpacked, file), join_path(out, basename(file)));
    }
}

fn verify(out) {
    for file in files() {
        if !is_file(join_path(out, basename(file))) { throw "the sudo-rs payload lacks " + basename(file); }
    }
}
