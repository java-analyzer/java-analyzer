use std::{collections::BTreeMap, process::Command};

#[cfg(target_os = "linux")]
use std::fs;

use crate::report::current_utc_date;

use super::{ServerSpec, report::EnvironmentInfo};

pub(super) fn collect_environment(
    servers: &[ServerSpec],
    revision_override: Option<&str>,
) -> EnvironmentInfo {
    let os = std::env::consts::OS.to_string();
    let arch = std::env::consts::ARCH.to_string();
    let cpu_cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    let cpu_model = detect_cpu_model();
    let ram_gb = detect_ram_gb();
    let java_version = detect_java_version();
    let revision = revision_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(detect_revision);
    let date = current_utc_date();

    let mut server_versions = BTreeMap::new();
    for s in servers {
        server_versions.insert(s.name.clone(), s.cmd.clone());
    }

    EnvironmentInfo {
        os,
        arch,
        cpu_model,
        cpu_cores,
        ram_gb,
        java_version,
        revision,
        date,
        server_versions,
    }
}

fn detect_cpu_model() -> String {
    #[cfg(target_os = "macos")]
    if let Ok(out) = Command::new("sysctl")
        .args(["-n", "machdep.cpu.brand_string"])
        .output()
        && out.status.success()
    {
        let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !s.is_empty() {
            return s;
        }
    }
    #[cfg(target_os = "linux")]
    if let Ok(cpuinfo) = fs::read_to_string("/proc/cpuinfo") {
        for line in cpuinfo.lines() {
            if let Some((_, val)) = line.split_once(':')
                && line.starts_with("model name")
            {
                let s = val.trim().to_string();
                if !s.is_empty() {
                    return s;
                }
            }
        }
    }
    "unknown".to_string()
}

fn detect_ram_gb() -> String {
    #[cfg(target_os = "macos")]
    if let Ok(out) = Command::new("sysctl").args(["-n", "hw.memsize"]).output()
        && out.status.success()
        && let Ok(bytes) = String::from_utf8_lossy(&out.stdout).trim().parse::<u64>()
    {
        let gb = bytes as f64 / (1024.0 * 1024.0 * 1024.0);
        return format!("{gb:.0} GB");
    }
    #[cfg(target_os = "linux")]
    if let Ok(meminfo) = fs::read_to_string("/proc/meminfo") {
        for line in meminfo.lines() {
            if let Some(rest) = line.strip_prefix("MemTotal:") {
                let kb_str = rest.split_whitespace().next().unwrap_or("");
                if let Ok(kb) = kb_str.parse::<u64>() {
                    let gb = kb as f64 / (1024.0 * 1024.0);
                    return format!("{gb:.0} GB");
                }
            }
        }
    }
    "unknown".to_string()
}

fn detect_java_version() -> String {
    let Ok(out) = Command::new("java").arg("-version").output() else {
        return "not found".to_string();
    };
    let stderr_text = String::from_utf8_lossy(&out.stderr);
    let stdout_text = String::from_utf8_lossy(&out.stdout);
    let first = stderr_text
        .lines()
        .next()
        .or_else(|| stdout_text.lines().next())
        .unwrap_or("unknown")
        .trim();
    if first.is_empty() {
        "unknown".to_string()
    } else {
        first.to_string()
    }
}

fn detect_revision() -> String {
    if let Ok(out) = Command::new("jj")
        .args([
            "log",
            "-r",
            "@-",
            "--no-graph",
            "-T",
            "change_id.shortest(8) ++ \" (\" ++ commit_id.shortest(8) ++ \")\"",
        ])
        .output()
        && out.status.success()
    {
        let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !s.is_empty() {
            return s;
        }
    }
    if let Ok(out) = Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        && out.status.success()
    {
        let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !s.is_empty() {
            return s;
        }
    }
    "unknown".to_string()
}
