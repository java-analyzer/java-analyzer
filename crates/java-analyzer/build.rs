use std::{path::Path, process::Command};

fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn short_rev(value: &str, max_chars: usize) -> String {
    value.trim().chars().take(max_chars).collect()
}

fn run_cmd(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program).args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn main() {
    println!("cargo:rerun-if-env-changed=JAVA_ANALYZER_COMMIT");
    println!("cargo:rerun-if-env-changed=GITHUB_SHA");

    let git_head = Path::new("../../.git/HEAD");
    if git_head.exists() {
        println!("cargo:rerun-if-changed=../../.git/HEAD");
    }
    let jj_heads = Path::new("../../.jj/repo/op_heads/heads");
    if jj_heads.exists() {
        println!("cargo:rerun-if-changed=../../.jj/repo/op_heads/heads");
    }

    let commit = non_empty_env("JAVA_ANALYZER_COMMIT")
        .or_else(|| non_empty_env("GITHUB_SHA"))
        .map(|v| short_rev(&v, 12))
        .or_else(|| {
            run_cmd(
                "jj",
                &[
                    "--no-pager",
                    "log",
                    "--no-graph",
                    "-r",
                    "latest(ancestors(@) & ~empty())",
                    "-T",
                    "commit_id.short(12)",
                ],
            )
        })
        .or_else(|| run_cmd("git", &["rev-parse", "--short=12", "HEAD"]))
        .unwrap_or_else(|| "unknown".to_string());

    let change_id = run_cmd(
        "jj",
        &[
            "--no-pager",
            "log",
            "--no-graph",
            "-r",
            "latest(ancestors(@) & ~empty())",
            "-T",
            "change_id.short(8)",
        ],
    )
    .unwrap_or_default();

    let target = non_empty_env("TARGET").unwrap_or_else(|| "unknown".to_string());
    let profile = non_empty_env("PROFILE").unwrap_or_else(|| "unknown".to_string());

    println!("cargo:rustc-env=JAVA_ANALYZER_COMMIT={commit}");
    println!("cargo:rustc-env=JAVA_ANALYZER_CHANGE_ID={change_id}");
    println!("cargo:rustc-env=JAVA_ANALYZER_TARGET={target}");
    println!("cargo:rustc-env=JAVA_ANALYZER_PROFILE={profile}");
}
