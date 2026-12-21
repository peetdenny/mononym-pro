//! Records the commit the app was built from, so the version shown on
//! screen tells builds of the same version apart.

use std::process::Command;

fn main() {
    let commit = Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .map(|hash| hash.trim().to_string())
        .filter(|hash| !hash.is_empty())
        .unwrap_or_else(|| "local".to_string());
    println!("cargo:rustc-env=MONONYM_BUILD={commit}");

    // Rebuild when the checked-out commit changes.
    if let Ok(out) = Command::new("git")
        .args(["rev-parse", "--git-dir"])
        .output()
        && out.status.success()
    {
        let git_dir = String::from_utf8_lossy(&out.stdout).trim().to_string();
        watch(&format!("{git_dir}/HEAD"));
        if let Ok(out) = Command::new("git")
            .args(["rev-parse", "--symbolic-full-name", "HEAD"])
            .output()
        {
            let head = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if head.starts_with("refs/") {
                watch(&format!("{git_dir}/{head}"));
            }
        }
        watch(&format!("{git_dir}/packed-refs"));
    }
    println!("cargo:rerun-if-changed=build.rs");
}

/// Watch a file only if it exists: a missing one would rebuild every time.
fn watch(path: &str) {
    if std::path::Path::new(path).exists() {
        println!("cargo:rerun-if-changed={path}");
    }
}
