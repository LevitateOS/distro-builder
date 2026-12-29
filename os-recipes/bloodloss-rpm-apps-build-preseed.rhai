//! extends: locked-preseed.rhai
const RECIPE_API = 1;
// The locked Fedora RPMs that compiling the desktop apps (tools/gui/) needs beyond
// the base for BLOODLOSS (the apps-build lock).
const NEEDS = #{
    inputs: #{ store: "directory?" },
    outputs: #{ apps_build_rpms: "directory" },
    network: ["dl.fedoraproject.org:443", "kojipkgs.fedoraproject.org:443"],
    memory_mib: 8192,
    runtime: "minimal",
};
import "sources/bloodloss-rpm-apps-build-lock.rhai" as lock;
const PACKAGE = #{ name: "bloodloss-rpm-apps-build-preseed", description: "Locked Fedora 45 RPM set for compiling BLOODLOSS desktop apps" };
fn rows() { lock::packages() }
