//! Typed client and response adapters for the loopback meow REST API.

use crate::types::{
    ConfigSummary, ConnectionView, LogEntry, LogLevel, ProxyGroup, ProxyNode, RuleView,
    TrafficState,
};
use reqwest::{Method, Url};
use serde_json::Value;
use std::collections::HashMap;
use std::time::Duration;

pub const DEFAULT_DELAY_URL: &str = "https://www.gstatic.com/generate_204";

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("HTTP 请求失败：{0}")]
    Http(#[from] reqwest::Error),
    #[error("内核返回 {code}：{message}")]
    Status { code: u16, message: String },
    #[error("响应解析失败：{0}")]
    Json(#[from] serde_json::Error),
    #[error("请求地址错误：{0}")]
    Url(String),
}

#[derive(Clone, Debug)]
pub struct ApiClient {
    http: reqwest::Client,
    base_url: String,
    ws_base: String,
    secret: String,
}

impl ApiClient {
    pub fn new(controller: &str, secret: &str) -> Result<Self, ApiError> {
        let http = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_secs(2))
            .timeout(Duration::from_secs(12))
            .build()?;
        let base_url = format!("http://{controller}");
        let ws_base = format!("ws://{controller}");
        Ok(Self {
            http,
            base_url,
            ws_base,
            secret: secret.to_string(),
        })
    }

    pub fn secret(&self) -> &str {
        &self.secret
    }

    pub fn ws_url(&self, path: &str) -> String {
        format!("{}{}", self.ws_base, path)
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    async fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value, ApiError> {
        let mut request = self
            .http
            .request(method, self.url(path))
            .bearer_auth(&self.secret);
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.send().await?;
        let status = response.status();
        if !status.is_success() {
            let text = response.text().await.unwrap_or_default();
            let message = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|value| {
                    value
                        .get("message")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| {
                    let trimmed = text.trim();
                    if trimmed.is_empty() {
                        status.canonical_reason().unwrap_or("请求失败").to_string()
                    } else {
                        trimmed.chars().take(300).collect()
                    }
                });
            return Err(ApiError::Status {
                code: status.as_u16(),
                message,
            });
        }
        let text = response.text().await?;
        if text.trim().is_empty() {
            return Ok(Value::Null);
        }
        Ok(serde_json::from_str(&text)?)
    }

    async fn get(&self, path: &str) -> Result<Value, ApiError> {
        self.request(Method::GET, path, None).await
    }

    pub async fn version(&self) -> Result<String, ApiError> {
        let value = self.get("/version").await?;
        Ok(value
            .get("version")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string())
    }

    pub async fn configs(&self) -> Result<ConfigSummary, ApiError> {
        Ok(parse_config(&self.get("/configs").await?))
    }

    pub async fn proxies(&self) -> Result<Vec<ProxyNode>, ApiError> {
        let value = self.get("/proxies").await?;
        let (_, proxies) = parse_proxies(&value);
        Ok(proxies)
    }

    pub async fn providers(&self) -> Result<Vec<ProxyNode>, ApiError> {
        let value = self.get("/providers/proxies").await?;
        Ok(parse_providers(&value))
    }

    pub async fn rules(&self) -> Result<Vec<RuleView>, ApiError> {
        Ok(parse_rules(&self.get("/rules").await?))
    }

    pub async fn connections(&self) -> Result<ConnectionsData, ApiError> {
        Ok(parse_connections(
            &self.get("/connections?interval=1000").await?,
        ))
    }

    pub async fn select_proxy(&self, group: &str, proxy: &str) -> Result<(), ApiError> {
        let path = format!("/proxies/{}", encode_segment(group));
        self.request(
            Method::PUT,
            &path,
            Some(serde_json::json!({ "name": proxy })),
        )
        .await?;
        Ok(())
    }

    pub async fn set_mode(&self, mode: &str) -> Result<(), ApiError> {
        self.request(
            Method::PATCH,
            "/configs",
            Some(serde_json::json!({ "mode": mode })),
        )
        .await?;
        Ok(())
    }

    pub async fn test_delay(&self, target: &str, group: bool) -> Result<Value, ApiError> {
        let kind = if group { "group" } else { "proxies" };
        let url = Url::parse(&self.url(&format!("/{kind}/{}/delay", encode_segment(target))))
            .map_err(|error| ApiError::Url(error.to_string()))?;
        let request = self
            .http
            .get(url)
            .bearer_auth(&self.secret)
            .query(&[("url", DEFAULT_DELAY_URL), ("timeout", "5000")]);
        let response = request.send().await?;
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        if !status.is_success() {
            let message = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|value| {
                    value
                        .get("message")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| text.chars().take(300).collect());
            return Err(ApiError::Status {
                code: status.as_u16(),
                message,
            });
        }
        Ok(if text.trim().is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&text)?
        })
    }

    pub async fn close_connection(&self, id: &str) -> Result<(), ApiError> {
        self.request(
            Method::DELETE,
            &format!("/connections/{}", encode_segment(id)),
            None,
        )
        .await?;
        Ok(())
    }

    pub async fn close_all_connections(&self) -> Result<(), ApiError> {
        self.request(Method::DELETE, "/connections", None).await?;
        Ok(())
    }
}

fn encode_segment(segment: &str) -> String {
    // Minimal percent-encoding for path segments. UTF-8 bytes outside the
    // unreserved set (plus a few common sub-delims) are escaped.
    let mut encoded = String::with_capacity(segment.len());
    for byte in segment.as_bytes() {
        let ch = *byte as char;
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '~') {
            encoded.push(ch);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

#[derive(Clone, Debug, Default)]
pub struct ConnectionsData {
    pub connections: Vec<ConnectionView>,
    pub memory_bytes: u64,
    pub traffic: TrafficState,
}

fn get_u64(value: &Value, key: &str) -> u64 {
    value.get(key).and_then(Value::as_u64).unwrap_or(0)
}

fn get_u16(value: &Value, key: &str) -> u16 {
    get_u64(value, key).min(u16::MAX as u64) as u16
}

fn get_str(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn get_bool(value: &Value, key: &str, default: bool) -> bool {
    value.get(key).and_then(Value::as_bool).unwrap_or(default)
}

pub fn parse_config(value: &Value) -> ConfigSummary {
    ConfigSummary {
        mode: get_str(value, "mode"),
        log_level: get_str(value, "log-level"),
        mixed_port: get_u16(value, "mixed-port"),
        socks_port: get_u16(value, "socks-port"),
        http_port: get_u16(value, "port"),
        allow_lan: get_bool(value, "allow-lan", false),
        bind_address: get_str(value, "bind-address"),
        ipv6: get_bool(value, "ipv6", false),
        sniffing: get_bool(value, "sniffing", false),
        tun_enabled: value
            .get("tun")
            .and_then(|tun| tun.get("enable"))
            .and_then(Value::as_bool)
            .unwrap_or(false),
    }
}

fn parse_proxy_node(name: &str, value: &Value, provider: String) -> ProxyNode {
    let history: Vec<u16> = value
        .get("history")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.get("delay").and_then(Value::as_u64))
                .filter(|delay| *delay > 0)
                .map(|delay| delay.min(u16::MAX as u64) as u16)
                .collect()
        })
        .unwrap_or_default();
    let mut delay = value
        .get("delay")
        .and_then(Value::as_u64)
        .filter(|delay| *delay > 0)
        .map(|delay| delay.min(u16::MAX as u64) as u16);
    if delay.is_none() {
        delay = history.last().copied();
    }
    let all = value.get("all").and_then(Value::as_array).map(|members| {
        members
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect::<Vec<_>>()
    });
    ProxyNode {
        name: name.to_string(),
        kind: get_str(value, "type"),
        alive: get_bool(value, "alive", true),
        udp: get_bool(value, "udp", false),
        delay,
        history,
        provider,
        now: value.get("now").and_then(Value::as_str).map(str::to_owned),
        all,
        fixed: value
            .get("fixed")
            .and_then(Value::as_str)
            .map(str::to_owned),
        test_url: value
            .get("testUrl")
            .and_then(Value::as_str)
            .map(str::to_owned),
        hidden: get_bool(value, "hidden", false),
    }
}

/// Parse `GET /proxies` into `(groups, all_proxies)`. Groups are also present in
/// `all_proxies` so member resolution needs only one lookup list.
pub fn parse_proxies(value: &Value) -> (Vec<ProxyGroup>, Vec<ProxyNode>) {
    let mut groups = Vec::new();
    let mut proxies = Vec::new();
    let Some(map) = value.get("proxies").and_then(Value::as_object) else {
        return (groups, proxies);
    };
    for (name, proxy) in map {
        let node = parse_proxy_node(name, proxy, String::new());
        if let Some(members) = &node.all {
            groups.push(ProxyGroup {
                name: node.name.clone(),
                kind: node.kind.clone(),
                now: node.now.clone().unwrap_or_default(),
                all: members.clone(),
                alive: node.alive,
                delay: node.delay,
                fixed: node.fixed.clone(),
                hidden: node.hidden,
                test_url: node.test_url.clone(),
            });
        }
        proxies.push(node);
    }
    groups.sort_by(|a, b| {
        let a_global = a.name.eq_ignore_ascii_case("GLOBAL");
        let b_global = b.name.eq_ignore_ascii_case("GLOBAL");
        a_global.cmp(&b_global).then_with(|| a.name.cmp(&b.name))
    });
    proxies.sort_by(|a, b| a.name.cmp(&b.name));
    (groups, proxies)
}

/// Merge provider members into the route-table proxy list.
pub fn parse_providers(value: &Value) -> Vec<ProxyNode> {
    let mut nodes = Vec::new();
    let Some(providers) = value.get("providers").and_then(Value::as_object) else {
        return nodes;
    };
    for (provider_name, provider) in providers {
        if let Some(items) = provider.get("proxies").and_then(Value::as_array) {
            for item in items {
                let Some(name) = item.get("name").and_then(Value::as_str) else {
                    continue;
                };
                let mut node = parse_proxy_node(name, item, provider_name.clone());
                if node.provider.is_empty() {
                    node.provider = provider_name.clone();
                }
                nodes.push(node);
            }
        }
    }
    nodes
}

pub fn merge_proxies(proxies: &mut Vec<ProxyNode>, extra: Vec<ProxyNode>) {
    let mut known: HashMap<String, usize> = proxies
        .iter()
        .enumerate()
        .map(|(index, node)| (node.name.clone(), index))
        .collect();
    for node in extra {
        if let Some(index) = known.get(&node.name).copied() {
            if proxies[index].delay.is_none() {
                proxies[index].delay = node.delay;
            }
            if proxies[index].history.is_empty() {
                proxies[index].history = node.history;
            }
            if proxies[index].provider.is_empty() {
                proxies[index].provider = node.provider;
            }
        } else {
            known.insert(node.name.clone(), proxies.len());
            proxies.push(node);
        }
    }
    proxies.sort_by(|a, b| a.name.cmp(&b.name));
}

pub fn parse_rules(value: &Value) -> Vec<RuleView> {
    let Some(items) = value.get("rules").and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .enumerate()
        .map(|(fallback_index, item)| {
            let extra = item.get("extra").cloned().unwrap_or(Value::Null);
            RuleView {
                index: item
                    .get("index")
                    .and_then(Value::as_u64)
                    .map(|index| index as usize)
                    .unwrap_or(fallback_index),
                kind: get_str(item, "type"),
                payload: get_str(item, "payload"),
                proxy: get_str(item, "proxy"),
                size: item.get("size").and_then(Value::as_i64).unwrap_or(0),
                disabled: get_bool(&extra, "disabled", false),
                hit_count: get_u64(&extra, "hitCount"),
            }
        })
        .collect()
}

fn parse_connection(value: &Value) -> ConnectionView {
    let metadata = value.get("metadata").cloned().unwrap_or(Value::Null);
    let chains = value
        .get("chains")
        .and_then(Value::as_array)
        .map(|chains| {
            chains
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    ConnectionView {
        id: get_str(value, "id"),
        host: get_str(&metadata, "host"),
        destination_ip: get_str(&metadata, "destinationIP"),
        destination_port: get_u16(&metadata, "destinationPort"),
        network: get_str(&metadata, "network"),
        kind: get_str(&metadata, "type"),
        inbound: get_str(&metadata, "inboundName"),
        process: get_str(&metadata, "process"),
        upload: get_u64(value, "upload"),
        download: get_u64(value, "download"),
        start: get_str(value, "start"),
        chains,
        rule: get_str(value, "rule"),
        rule_payload: get_str(value, "rulePayload"),
    }
}

pub fn parse_connections(value: &Value) -> ConnectionsData {
    let connections = value
        .get("connections")
        .and_then(Value::as_array)
        .map(|items| items.iter().map(parse_connection).collect())
        .unwrap_or_default();
    ConnectionsData {
        connections,
        memory_bytes: get_u64(value, "memory"),
        traffic: TrafficState {
            up: 0,
            down: 0,
            up_total: get_u64(value, "uploadTotal"),
            down_total: get_u64(value, "downloadTotal"),
        },
    }
}

pub fn parse_traffic(value: &Value) -> TrafficState {
    TrafficState {
        up: get_u64(value, "up"),
        down: get_u64(value, "down"),
        up_total: get_u64(value, "upTotal"),
        down_total: get_u64(value, "downTotal"),
    }
}

pub fn parse_log(value: &Value) -> LogEntry {
    let level_raw = value
        .get("level")
        .and_then(Value::as_str)
        .or_else(|| value.get("type").and_then(Value::as_str))
        .unwrap_or("info");
    let message = value
        .get("message")
        .and_then(Value::as_str)
        .or_else(|| value.get("payload").and_then(Value::as_str))
        .unwrap_or_default();
    LogEntry {
        time: value
            .get("time")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        level: LogLevel::parse(level_raw),
        source: "api".to_string(),
        message: message.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_groups_and_members() {
        let value = json!({
            "proxies": {
                "Proxy": {
                    "name": "Proxy",
                    "type": "Selector",
                    "alive": true,
                    "history": [],
                    "all": ["DIRECT", "node-a"],
                    "now": "node-a"
                },
                "node-a": {
                    "name": "node-a",
                    "type": "Shadowsocks",
                    "alive": true,
                    "history": [{"delay": 83}],
                    "udp": true
                }
            }
        });
        let (groups, proxies) = parse_proxies(&value);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].now, "node-a");
        assert!(groups[0].is_selector());
        assert_eq!(proxies.len(), 2);
        let node = proxies.iter().find(|node| node.name == "node-a").unwrap();
        assert_eq!(node.delay, Some(83));
        assert!(node.udp);
    }

    #[test]
    fn parses_connections_and_traffic() {
        let value = json!({
            "uploadTotal": 10,
            "downloadTotal": 20,
            "memory": 1024,
            "connections": [{
                "id": "abc",
                "metadata": {
                    "host": "example.test",
                    "destinationIP": "192.0.2.10",
                    "destinationPort": 443,
                    "network": "tcp",
                    "type": "HTTP",
                    "inboundName": "mixed"
                },
                "upload": 3,
                "download": 5,
                "start": "2026-12-29T00:00:00Z",
                "chains": ["node-a", "Proxy"],
                "rule": "DomainSuffix",
                "rulePayload": "example.test"
            }]
        });
        let data = parse_connections(&value);
        assert_eq!(data.traffic.down_total, 20);
        assert_eq!(data.connections.len(), 1);
        assert_eq!(data.connections[0].display_host(), "example.test");
        assert_eq!(data.connections[0].chains, vec!["node-a", "Proxy"]);
    }

    #[test]
    fn parses_config_with_kernel_key_names() {
        let config = parse_config(&json!({
            "mode": "rule",
            "log-level": "info",
            "mixed-port": 7890,
            "allow-lan": false,
            "bind-address": "*",
            "tun": {"enable": false}
        }));
        assert_eq!(config.mixed_port, 7890);
        assert_eq!(config.log_level, "info");
        assert!(!config.tun_enabled);
    }
}
