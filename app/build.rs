//! Puts the commit the app is built from in `WTF_COMMIT`, with `-dirty` when
//! the checkout has changes. A build from a release tarball has no `.git`,
//! and so no commit: its version alone names it.

fn main() {
    let commit = std::process::Command::new("git")
        .args([
            "describe",
            "--always",
            "--dirty",
            "--abbrev=7",
            "--exclude=*",
        ])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string());
    if let Some(commit) = commit {
        println!("cargo:rustc-env=WTF_COMMIT={commit}");
    }
    // A new commit, or a change to the sources, marks the build again.
    for path in [
        "../.git/HEAD",
        "../.git/refs",
        "../.git/index",
        "src",
        "../core/src",
    ] {
        println!("cargo:rerun-if-changed={path}");
    }
}
