//! System summary for the terminal (`nexus7 fetch`) and the settings.
use crate::{config::Config, platform, theme::Theme, util};
use std::{
    fs,
    io::IsTerminal,
    path::Path,
    process::Command,
};

const LOGO: &[&str] = &[
    "  .:::.            .::::. ",
    " .#####:.         :#####: ",
    " .######:.        ######: ",
    " .#######:.       ######: ",
    " .########:.      ######: ",
    " .####:####:.     ######: ",
    " .####: :###:.    ######: ",
    " .####:  :###:.   ######: ",
    " .####:   :###:.  ######: ",
    " .####:    :###:. ######: ",
    " .####:     :###:.######: ",
    " .####:      :##########: ",
    " .####:       :#########: ",
    " .####:        :########: ",
    " .####:         :#######: ",
    " .####:          :#####:  ",
    "  ':::'           ':::'   ",
];

fn os() -> String {
    let text = fs::read_to_string("/etc/os-release").unwrap_or_default();
    let name = text.lines().find_map(|l| l.strip_prefix("PRETTY_NAME=")).map(|s| s.trim_matches('"').to_string());
    format!("{} {}", name.unwrap_or_else(|| "Linux".into()), std::env::consts::ARCH)
}

fn uptime() -> String {
    let s = fs::read_to_string("/proc/uptime").unwrap_or_default();
    let m = s.split('.').next().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0) / 60;
    match (m / 1440, m / 60 % 24, m % 60) {
        (0, 0, m) => format!("{m}m"),
        (0, h, m) => format!("{h}h {m}m"),
        (d, h, m) => format!("{d}d {h}h {m}m"),
    }
}

fn packages() -> Option<String> {
    if let Ok(s) = fs::read_to_string("/var/lib/dpkg/status") {
        let n = s.lines().filter(|l| *l == "Status: install ok installed").count();
        return Some(format!("{n} (dpkg)"));
    }
    let n = fs::read_dir("/var/lib/pacman/local").ok()?.flatten().filter(|e| e.path().is_dir()).count();
    Some(format!("{n} (pacman)"))
}

fn shell() -> Option<String> {
    let path = std::env::var("SHELL").ok()?;
    let name = Path::new(&path).file_name()?.to_string_lossy().into_owned();
    let out = Command::new(&path).arg("--version").output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
    let version = out.unwrap_or_default();
    let version = version
        .split_whitespace()
        .find(|w| w.starts_with(|c: char| c.is_ascii_digit()) && w.contains('.'))
        .map(|w| w.split('(').next().unwrap_or(w).to_string());
    Some(version.map_or(name.clone(), |v| format!("{name} {v}")))
}

fn cpu() -> Option<String> {
    let s = fs::read_to_string("/proc/cpuinfo").ok()?;
    let name = s.lines().find(|l| l.starts_with("model name"))?.split_once(": ")?.1.to_string();
    let name = name.replace("(R)", "").replace("(TM)", "").replace(" CPU", "");
    let name = name.split(" @ ").next()?.split_whitespace().collect::<Vec<_>>().join(" ");
    Some(format!("{name} ({})", std::thread::available_parallelism().map_or(1, |n| n.get())))
}

/// Label and value pairs.
pub fn facts() -> Vec<(&'static str, String)> {
    let cfg = Config::load().0;
    let kernel = fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default().trim().to_string();
    let (disk, disk_total) = platform::disk_usage(Path::new("/"));
    let mem = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let kb = |k: &str| {
        mem.lines().find_map(|l| l.strip_prefix(k)?.split_whitespace().next()?.parse::<u64>().ok()).unwrap_or(0) << 10
    };
    let total = kb("MemTotal:");
    let theme = std::env::var("NEXUS7_THEME").unwrap_or(cfg.theme);
    let mut v = vec![("OS", os()), ("Kernel", kernel), ("Uptime", uptime())];
    v.extend(packages().map(|p| ("Packages", p)));
    v.extend(shell().map(|s| ("Shell", s)));
    v.push(("DE", concat!("Nexus-7 ", env!("CARGO_PKG_VERSION")).into()));
    v.push(("Theme", theme));
    v.push(("Init", platform::detect().name().into()));
    v.extend(cpu().map(|c| ("CPU", c)));
    v.push(("Memory", format!("{} / {}", util::human(total.saturating_sub(kb("MemAvailable:"))), util::human(total))));
    v.push(("Disk", format!("{} / {}", util::human(disk), util::human(disk_total))));
    v
}

pub fn print() {
    let color = std::io::stdout().is_terminal();
    let theme = Theme::load(&Config::load().0.theme, None);
    let accent = theme.accent.parts();
    let paint = |code: &str, s: &str| {
        if color { format!("\x1b[{code}m{s}\x1b[0m") } else { s.to_string() }
    };
    let accent = format!("1;38;2;{};{};{}", accent[0], accent[1], accent[2]);
    let who = format!("{}@{}", util::user(), util::hostname());
    let mut right = vec![paint(&accent, &who), "-".repeat(who.chars().count())];
    right.extend(facts().iter().map(|(k, v)| format!("{}: {v}", paint(&accent, k))));
    right.push(String::new());
    if color {
        for base in [40, 100] {
            right.push((0..8).map(|i| format!("\x1b[{}m   ", base + i)).collect::<String>() + "\x1b[0m");
        }
    }
    println!();
    for i in 0..LOGO.len().max(right.len()) {
        let logo = LOGO.get(i).copied().unwrap_or("");
        println!("{}   {}", paint(&accent, &format!("{logo:<26}")), right.get(i).map_or("", String::as_str));
    }
    println!();
}
