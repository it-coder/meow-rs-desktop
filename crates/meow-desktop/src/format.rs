//! Small presentation formatters kept free of kernel or UI dependencies.

use meow_desktop_core::{ConfigSummary, CorePhase, LogLevel, ProfileSummary, ProxyPhase};

pub fn bytes(value: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut amount = value as f64;
    let mut unit = 0;
    while amount >= 1024.0 && unit + 1 < UNITS.len() {
        amount /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{} {}", value, UNITS[unit])
    } else if amount >= 100.0 {
        format!("{amount:.0} {}", UNITS[unit])
    } else if amount >= 10.0 {
        format!("{amount:.1} {}", UNITS[unit])
    } else {
        format!("{amount:.2} {}", UNITS[unit])
    }
}

pub fn speed(value: u64) -> String {
    format!("{}/s", bytes(value))
}

pub fn delay(delay: Option<u16>) -> String {
    match delay {
        Some(ms) if ms <= 100 => format!("{ms} ms"),
        Some(ms) => format!("{ms} ms"),
        None => "—".to_string(),
    }
}

pub fn delay_color(delay: Option<u16>) -> u32 {
    match delay {
        Some(0..=150) => crate::theme::SUCCESS,
        Some(151..=400) => crate::theme::WARNING,
        Some(_) => crate::theme::DANGER,
        None => crate::theme::MUTED_LIGHT,
    }
}

pub fn relative_time(seconds: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(seconds);
    let delta = now.saturating_sub(seconds);
    match delta {
        0..=59 => "刚刚".to_string(),
        60..=3599 => format!("{} 分钟前", delta / 60),
        3600..=86399 => format!("{} 小时前", delta / 3600),
        _ => {
            let days = delta / 86400;
            format!("{days} 天前")
        }
    }
}

pub fn profile_source(source: &str) -> &str {
    match source {
        "default" => "内置起始配置",
        "manual" => "粘贴导入",
        "file" => "文件导入",
        other => other,
    }
}

pub fn profile_meta(profile: &ProfileSummary) -> String {
    format!(
        "{} · {} · {}",
        profile_source(&profile.source),
        bytes(profile.size_bytes),
        relative_time(profile.updated_at)
    )
}

pub fn phase_label(phase: CorePhase) -> &'static str {
    match phase {
        CorePhase::Stopped => "未启动",
        CorePhase::Starting => "启动中",
        CorePhase::Running => "运行中",
        CorePhase::Stopping => "正在停止",
        CorePhase::Faulted => "异常",
    }
}

pub fn phase_color(phase: CorePhase) -> u32 {
    match phase {
        CorePhase::Running => crate::theme::SUCCESS,
        CorePhase::Starting | CorePhase::Stopping => crate::theme::WARNING,
        CorePhase::Faulted => crate::theme::DANGER,
        CorePhase::Stopped => crate::theme::MUTED_LIGHT,
    }
}

pub fn proxy_phase_label(phase: ProxyPhase) -> &'static str {
    match phase {
        ProxyPhase::On => "已开启",
        ProxyPhase::Enabling | ProxyPhase::Disabling => "处理中",
        ProxyPhase::Error => "需要恢复",
        ProxyPhase::Off => "已关闭",
    }
}

pub fn proxy_phase_color(phase: ProxyPhase) -> u32 {
    match phase {
        ProxyPhase::On => crate::theme::SUCCESS,
        ProxyPhase::Enabling | ProxyPhase::Disabling => crate::theme::WARNING,
        ProxyPhase::Error => crate::theme::DANGER,
        ProxyPhase::Off => crate::theme::MUTED_LIGHT,
    }
}

pub fn log_level_label(level: LogLevel) -> &'static str {
    match level {
        LogLevel::Debug => "DEBUG",
        LogLevel::Info => "INFO",
        LogLevel::Warning => "WARN",
        LogLevel::Error => "ERROR",
    }
}

pub fn log_level_color(level: LogLevel) -> u32 {
    match level {
        LogLevel::Debug => crate::theme::MUTED,
        LogLevel::Info => crate::theme::INFO,
        LogLevel::Warning => crate::theme::WARNING,
        LogLevel::Error => crate::theme::DANGER,
    }
}

/// Kernel log timestamps may be RFC3339 ("2026-…T12:34:56Z") or HH:MM:SS.
/// Keep only a readable tail clock.
pub fn clock(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 19 && trimmed.as_bytes().get(4) == Some(&b'-') {
        return trimmed.get(11..19).unwrap_or(trimmed).to_string();
    }
    if trimmed.is_empty() {
        return "—".to_string();
    }
    trimmed.chars().take(8).collect()
}

pub fn one_line(text: &str, max_chars: usize) -> String {
    let single: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if single.chars().count() <= max_chars {
        return single;
    }
    let mut short: String = single.chars().take(max_chars.saturating_sub(1)).collect();
    short.push('…');
    short
}

pub fn mode_help(mode: &str) -> &'static str {
    match mode {
        "rule" => "按规则分流",
        "global" => "全部走当前节点",
        "direct" => "全部直接连接",
        _ => "",
    }
}

/// Local listeners that are actually active for a running config. Clash
/// profiles commonly use separate `port` (HTTP) and `socks-port` instead of
/// the single `mixed-port`, so the UI must not assume mixed-port exists.
pub fn proxy_endpoints(config: &ConfigSummary) -> Vec<(&'static str, u16)> {
    let mut endpoints = Vec::new();
    if config.mixed_port > 0 {
        endpoints.push(("Mixed", config.mixed_port));
    }
    if config.http_port > 0 {
        endpoints.push(("HTTP", config.http_port));
    }
    if config.socks_port > 0 {
        endpoints.push(("SOCKS", config.socks_port));
    }
    endpoints
}

pub fn rule_kind(kind: &str) -> String {
    let mapped = match kind {
        "Match" => "MATCH",
        "Domain" => "DOMAIN",
        "DomainSuffix" => "DOMAIN-SUFFIX",
        "DomainKeyword" => "DOMAIN-KEYWORD",
        "DomainRegex" => "DOMAIN-REGEX",
        "DomainWildcard" => "DOMAIN-WILDCARD",
        "IpCidr" => "IP-CIDR",
        "IpCidr6" => "IP-CIDR6",
        "SrcIpCidr" => "SRC-IP-CIDR",
        "Geoip" => "GEOIP",
        "GeoSite" => "GEOSITE",
        "RuleSet" => "RULE-SET",
        "ProcessName" => "PROCESS-NAME",
        "ProcessPath" => "PROCESS-PATH",
        "DstPort" => "DST-PORT",
        "SrcPort" => "SRC-PORT",
        "Network" => "NETWORK",
        "And" => "AND",
        "Or" => "OR",
        "Not" => "NOT",
        other => other,
    };
    mapped.to_ascii_uppercase()
}

pub fn delay_soft_bg(delay: Option<u16>) -> u32 {
    match delay {
        Some(0..=150) => crate::theme::SUCCESS_SOFT,
        Some(151..=400) => crate::theme::WARNING_SOFT,
        Some(_) => crate::theme::DANGER_SOFT,
        None => crate::theme::SOFT,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_bytes_and_speed() {
        assert_eq!(bytes(0), "0 B");
        assert_eq!(bytes(1023), "1023 B");
        assert_eq!(bytes(1024), "1.00 KB");
        assert_eq!(bytes(10 * 1024 * 1024), "10.0 MB");
        assert_eq!(speed(1536), "1.50 KB/s");
    }

    #[test]
    fn shortens_kernel_timestamps() {
        assert_eq!(clock("2026-12-29T06:39:05.146879Z"), "06:39:05");
        assert_eq!(clock("06:39:05"), "06:39:05");
        assert_eq!(clock(""), "—");
    }

    #[test]
    fn labels_rules_and_phases() {
        assert_eq!(rule_kind("DomainSuffix"), "DOMAIN-SUFFIX");
        assert_eq!(rule_kind("Match"), "MATCH");
        assert_eq!(rule_kind("CustomRule"), "CUSTOMRULE");
        assert_eq!(phase_label(CorePhase::Running), "运行中");
        assert_eq!(phase_label(CorePhase::Faulted), "异常");
        assert_eq!(proxy_phase_label(ProxyPhase::On), "已开启");
        assert_eq!(proxy_phase_label(ProxyPhase::Enabling), "处理中");
        assert_eq!(proxy_phase_label(ProxyPhase::Disabling), "处理中");
        assert_eq!(proxy_phase_label(ProxyPhase::Error), "需要恢复");
        assert_eq!(proxy_phase_label(ProxyPhase::Off), "已关闭");
        assert_eq!(proxy_phase_color(ProxyPhase::On), crate::theme::SUCCESS);
        assert_eq!(proxy_phase_color(ProxyPhase::Error), crate::theme::DANGER);
    }

    #[test]
    fn truncates_long_single_line_text() {
        assert_eq!(one_line("a\n b   c", 20), "a b c");
        assert_eq!(one_line("abcdefghij", 5), "abcd…");
    }

    #[test]
    fn lists_http_and_socks_ports_for_split_clash_profiles() {
        let config = ConfigSummary {
            mode: "rule".into(),
            log_level: "error".into(),
            mixed_port: 0,
            socks_port: 7891,
            http_port: 7890,
            allow_lan: false,
            bind_address: String::new(),
            ipv6: true,
            sniffing: false,
            tun_enabled: false,
        };
        assert_eq!(
            proxy_endpoints(&config),
            vec![("HTTP", 7890), ("SOCKS", 7891)]
        );
    }
}
