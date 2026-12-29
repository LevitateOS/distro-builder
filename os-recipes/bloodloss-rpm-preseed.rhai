//! extends: locked-preseed.rhai
const RECIPE_API = 1;
// The locked Fedora RPM set for BLOODLOSS, which the rootfs recipe imports as `rpms`.
const NEEDS = #{
    inputs: #{ store: "directory?" },
    outputs: #{ rpms: "directory" },
    network: ["dl.fedoraproject.org:443", "kojipkgs.fedoraproject.org:443"],
    memory_mib: 8192,
    runtime: "minimal",
};
const PACKAGE = #{ name: "bloodloss-rpm-preseed", description: "Locked Fedora 45 RPM set for BLOODLOSS" };
import "sources/bloodloss-rpm-lock.rhai" as lock;
fn rows() { lock::packages() }
