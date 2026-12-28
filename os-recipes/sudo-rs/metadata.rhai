// The sudo-rs release LevitateOS and EmberOS take their sudo from: the one pin,
// for both. `cargo xtask mirror` keeps the archive below in the LevitateOS
// mirror.
//
// A new version changes version, commit, rust and the archive (the digest is
// the asset's own: gh release view -R trifectatechfoundation/sudo-rs vVERSION
// --json assets), then regenerates THIRD-PARTY-LICENSES.txt beside this file,
// which must name the same version:
// `cargo run -p distro-builder -- --repo-root . artifact sudo-rs-notice`.

fn version() { "0.2.16" }
// The commit of the release tag; SOURCES.txt lists its source.
fn commit() { "2213dbc7fbf370de0032a1c7107ace62d44c453b" }
// The Rust upstream compiled the release with (`strings sudo | grep rustc`).
fn rust() { "1.85.1" }

// The release archive: [name, name-version, URL, SHA256]. A glibc program (2.34
// or later) that loads libpam and libgcc_s.
fn archive() {
    ["sudo-rs", "sudo-rs-0.2.16", "https://github.com/trifectatechfoundation/sudo-rs/releases/download/v0.2.16/sudo-0.2.16.tar.gz", "e4aec78d8287f34ccd59bdf7e5d0429383049447c55b5c0c1c02d7d5bd73d24f"]
}
