//! extends: locked-preseed.rhai
const RECIPE_API = 1;
// The locked Fedora RPMs the group recipes in recipes/ pin beyond the base
// for BLOODLOSS (the desktop lock).
const NEEDS = #{
    inputs: #{ store: "directory?" },
    outputs: #{ desktop_rpms: "directory" },
    network: ["dl.fedoraproject.org:443", "kojipkgs.fedoraproject.org:443"],
    memory_mib: 8192,
    runtime: "minimal",
};
import "sources/bloodloss-rpm-desktop-lock.rhai" as lock;
const PACKAGE = #{ name: "bloodloss-rpm-desktop-preseed", description: "Locked Fedora 45 desktop RPM set for BLOODLOSS" };
fn rows() { lock::packages() }
