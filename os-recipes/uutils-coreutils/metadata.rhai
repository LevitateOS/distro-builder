// The uutils coreutils release the systems take their core utilities from: the
// one pin, for all three. LevitateOS and AcornOS take upstream's programs;
// EmberOS compiles the same commit itself (uutils-coreutils-build.rhai), because
// upstream's glibc program needs glibc 2.43 and Rocky Linux 10 has 2.39.
// `cargo xtask mirror` keeps the archives and the package below in the
// LevitateOS mirror.
//
// A new version changes version, commit, rust and the two archives (the
// digests are the assets' own: gh release view -R uutils/coreutils VERSION
// --json assets), then regenerates THIRD-PARTY-LICENSES.txt beside this file,
// which must name the same version:
// `cargo run -p distro-builder -- --repo-root . artifact uutils-notice`.
// EmberOS's program is then compiled and published again:
// `cargo xtask prebuilt build core-utilities ember`, then `publish`.

fn version() { "0.13.0" }
// The commit of the release tag; SOURCES.txt lists its source.
fn commit() { "07b76df463390fd56856725201ae52df5df0a063" }
// The Rust upstream compiled the release with (the program names its commit,
// 29483883eed69d5fb4db01964cdf2af4d86e9cb2).
fn rust() { "1.89.0" }

// The release archives by C library: [name, name-version, URL, SHA256]. The
// glibc program reads users and groups through NSS; the musl one is static.
fn glibc() {
    ["uutils-coreutils-gnu", "uutils-coreutils-gnu-0.13.0", "https://github.com/uutils/coreutils/releases/download/0.13.0/coreutils-0.13.0-x86_64-unknown-linux-gnu.tar.gz", "0970b93a3a5ef6a6eba13ab04b4015308bb32da01c7fa2d000f340eed2d7b394"]
}
fn musl() {
    ["uutils-coreutils-musl", "uutils-coreutils-musl-0.13.0", "https://github.com/uutils/coreutils/releases/download/0.13.0/coreutils-0.13.0-x86_64-unknown-linux-musl.tar.gz", "2f457e5cc3d29bf7b75de5bb2ef60dd6276d1df8b90694bd52b5ec818c738fa6"]
}

// What EmberOS's own compile needs beyond the source.
//
// The newest glibc symbols the program may ask for: Rocky Linux 10's glibc.
fn glibc_limit() { "2.39" }
// OpenSSL's header files, for the checksum utilities: they call the libcrypto
// of the system, as Rocky's GNU ones do. Of EmberOS's OpenSSL (`openssl-libs` in
// sources/ember-rpm-lock.rhai) or an older one of the same major version.
fn openssl_headers() {
    ["openssl-devel", "openssl-devel-3.5.8-2.el10_2.x86_64", "https://dl.rockylinux.org/vault/rocky/10.2/AppStream/x86_64/os/Packages/o/openssl-devel-3.5.8-2.el10_2.x86_64.rpm", "49d97ace403560d935fc283842a4b9040360a7a03f04119b598aa234d71719ee"]
}
