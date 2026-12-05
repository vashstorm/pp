use super::{RemoteConfig, ServerConfig, StdioConfig, TransportConfig, validate_config};
use anyhow::{Result, bail, ensure};
use pp_core::cancellation;
use pp_core::cancellation::CancellationToken;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const INVALID: &str = "Invalid MCP config: check JSON syntax, duplicate keys, fields, and types";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntryView {
    pub name: String,
    pub source: String,
    pub path: PathBuf,
    pub status: &'static str,
}
#[derive(Clone, Debug, Default)]
pub struct View {
    pub entries: Vec<EntryView>,
    pub diagnostics: Vec<String>,
}

#[derive(Clone)]
pub(super) struct Entry {
    pub source: String,
    pub path: PathBuf,
    pub enabled: bool,
    pub config: Option<ServerConfig>,
    pub status: &'static str,
}
#[derive(Clone, Default)]
pub(super) struct Directory {
    pub path: PathBuf,
    pub entries: BTreeMap<String, Entry>,
    pub diagnostics: Vec<String>,
}
#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Native {
    #[serde(rename = "$schema", skip_serializing_if = "Option::is_none")]
    schema: Option<String>,
    #[serde(default)]
    mcp_servers: BTreeMap<String, Value>,
    #[serde(default)]
    enabled_servers: Vec<String>,
    #[serde(default)]
    disabled_servers: Vec<String>,
    #[serde(flatten)]
    extra: BTreeMap<String, Value>,
}
#[derive(Deserialize)]
struct Definition {
    #[serde(default, rename = "type")]
    transport: Option<String>,
    command: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    cwd: Option<PathBuf>,
    #[serde(default = "enabled")]
    #[serde(rename = "enabled")]
    _enabled: bool,
    #[serde(default = "timeout")]
    timeout: u64,
    #[serde(default)]
    read_only_tools: Vec<String>,
    #[serde(flatten)]
    extra: BTreeMap<String, Value>,
}
fn enabled() -> bool {
    true
}
fn timeout() -> u64 {
    30_000
}

#[derive(Deserialize)]
struct RemoteDefinition {
    #[serde(rename = "type")]
    transport: String,
    url: String,
    #[serde(default)]
    headers: BTreeMap<String, String>,
    #[serde(default)]
    env_headers: BTreeMap<String, String>,
    #[serde(default = "enabled", rename = "enabled")]
    _enabled: bool,
    #[serde(default = "timeout")]
    timeout: u64,
    #[serde(default)]
    read_only_tools: Vec<String>,
}

fn read_only_tools(names: Vec<String>) -> Result<BTreeSet<String>> {
    let mut tools = BTreeSet::new();
    for name in names {
        ensure!(
            !name.trim().is_empty()
                && name.len() <= 256
                && !name.contains(['*', '?', '[', ']', '\0'])
                && tools.insert(name),
            INVALID
        );
    }
    Ok(tools)
}

fn remote_config(
    url: &str,
    literal: &BTreeMap<String, String>,
    environment: &BTreeMap<String, String>,
    mut lookup: impl FnMut(&str) -> Result<Option<String>>,
) -> Result<RemoteConfig> {
    use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
    let url = reqwest::Url::parse(url).map_err(|_| anyhow::anyhow!(INVALID))?;
    ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none(),
        INVALID
    );
    let mut headers = HeaderMap::new();
    let name = |key: &str| -> Result<HeaderName> {
        let name = HeaderName::from_bytes(key.as_bytes()).map_err(|_| anyhow::anyhow!(INVALID))?;
        ensure!(
            !matches!(
                name.as_str(),
                "accept"
                    | "content-type"
                    | "mcp-session-id"
                    | "mcp-protocol-version"
                    | "host"
                    | "content-length"
                    | "transfer-encoding"
                    | "connection"
                    | "last-event-id"
                    | "accept-encoding"
                    | "te"
                    | "trailer"
                    | "upgrade"
            ),
            INVALID
        );
        Ok(name)
    };
    for (key, value) in literal {
        let key = name(key)?;
        ensure!(!headers.contains_key(&key) && !value.is_empty(), INVALID);
        let mut value = HeaderValue::from_str(value).map_err(|_| anyhow::anyhow!(INVALID))?;
        value.set_sensitive(true);
        headers.insert(key, value);
    }
    let mut seen = std::collections::BTreeSet::new();
    for (key, variable) in environment {
        let key = name(key)?;
        ensure!(
            seen.insert(key.as_str().to_owned())
                && !variable.is_empty()
                && !variable.contains(['=', '\0']),
            INVALID
        );
        if let Some(value) = lookup(variable)? {
            ensure!(!value.is_empty(), INVALID);
            let mut value = HeaderValue::from_str(&value).map_err(|_| anyhow::anyhow!(INVALID))?;
            value.set_sensitive(true);
            headers.insert(key, value);
        } else {
            ensure!(headers.contains_key(&key), INVALID);
        }
    }
    Ok(RemoteConfig { url, headers })
}

fn json_value(text: &str) -> Result<Value> {
    struct StrictJsonValue(Value);

    impl<'de> Deserialize<'de> for StrictJsonValue {
        fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
        where
            D: serde::Deserializer<'de>,
        {
            use serde::de::{self, MapAccess, SeqAccess, Visitor};
            use std::fmt;

            struct ValueVisitor;

            impl<'de> Visitor<'de> for ValueVisitor {
                type Value = StrictJsonValue;

                fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                    formatter.write_str("a JSON value without duplicate keys")
                }

                fn visit_bool<E>(self, v: bool) -> std::result::Result<Self::Value, E> {
                    Ok(StrictJsonValue(Value::Bool(v)))
                }

                fn visit_i64<E>(self, v: i64) -> std::result::Result<Self::Value, E> {
                    Ok(StrictJsonValue(Value::Number(v.into())))
                }

                fn visit_u64<E>(self, v: u64) -> std::result::Result<Self::Value, E> {
                    Ok(StrictJsonValue(Value::Number(v.into())))
                }

                fn visit_f64<E: de::Error>(self, v: f64) -> std::result::Result<Self::Value, E> {
                    serde_json::Number::from_f64(v)
                        .map(|n| StrictJsonValue(Value::Number(n)))
                        .ok_or_else(|| E::custom("non-finite number"))
                }

                fn visit_str<E: de::Error>(self, v: &str) -> std::result::Result<Self::Value, E> {
                    Ok(StrictJsonValue(Value::String(v.to_owned())))
                }

                fn visit_string<E>(self, v: String) -> std::result::Result<Self::Value, E> {
                    Ok(StrictJsonValue(Value::String(v)))
                }

                fn visit_none<E>(self) -> std::result::Result<Self::Value, E> {
                    Ok(StrictJsonValue(Value::Null))
                }

                fn visit_unit<E>(self) -> std::result::Result<Self::Value, E> {
                    Ok(StrictJsonValue(Value::Null))
                }

                fn visit_some<D2: serde::Deserializer<'de>>(
                    self,
                    deserializer: D2,
                ) -> std::result::Result<Self::Value, D2::Error> {
                    StrictJsonValue::deserialize(deserializer)
                }

                fn visit_seq<A: SeqAccess<'de>>(
                    self,
                    mut seq: A,
                ) -> std::result::Result<Self::Value, A::Error> {
                    let mut items = Vec::new();
                    while let Some(elem) = seq.next_element::<StrictJsonValue>()? {
                        items.push(elem.0);
                    }
                    Ok(StrictJsonValue(Value::Array(items)))
                }

                fn visit_map<A: MapAccess<'de>>(
                    self,
                    mut map: A,
                ) -> std::result::Result<Self::Value, A::Error> {
                    let mut object = serde_json::Map::new();
                    while let Some(key) = map.next_key::<String>()? {
                        let value = map.next_value::<StrictJsonValue>()?.0;
                        if object.insert(key, value).is_some() {
                            return Err(de::Error::custom("duplicate key"));
                        }
                    }
                    Ok(StrictJsonValue(Value::Object(object)))
                }
            }

            deserializer.deserialize_any(ValueVisitor)
        }
    }

    let mut deserializer = serde_json::Deserializer::from_str(text);
    let parsed =
        StrictJsonValue::deserialize(&mut deserializer).map_err(|_| anyhow::anyhow!(INVALID))?;
    deserializer.end().map_err(|_| anyhow::anyhow!(INVALID))?;
    Ok(parsed.0)
}
fn read_native(path: &Path) -> Result<Native> {
    match fs::read_to_string(path) {
        Ok(text) => {
            serde_json::from_value(json_value(&text)?).map_err(|_| anyhow::anyhow!(INVALID))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Native::default()),
        Err(_) => bail!("cannot read MCP config"),
    }
}

impl Directory {
    /// `discover_user_sources` is decided by how `McpManager` is constructed: production instances discover Claude/Codex
    /// sources under HOME, isolated instances only read `path`; the test dependency is compiled without `cfg(test)`.
    pub fn load(
        path: &Path,
        discover_user_sources: bool,
        plugins: Option<&pp_config::plugins::SharedPlugins>,
    ) -> Result<Self> {
        let home = discover_user_sources
            .then(|| std::env::var_os("HOME").map(PathBuf::from))
            .flatten();
        let plugin_sources = plugins
            .and_then(|shared| shared.lock().ok())
            .map(|guard| guard.mcp_sources())
            .unwrap_or_default();
        Self::load_with_sources(path, home.as_deref(), &plugin_sources)
    }
    #[cfg(test)]
    fn load_at(path: &Path, home: Option<&Path>) -> Result<Self> {
        Self::load_with_sources(path, home, &[])
    }
    fn load_with_sources(
        path: &Path,
        home: Option<&Path>,
        plugin_sources: &[(String, PathBuf, pp_config::plugins::PluginMcpSource)],
    ) -> Result<Self> {
        let native = read_native(path)?;
        let mut dir = Self {
            path: path.into(),
            ..Self::default()
        };
        dir.add(native.mcp_servers, "pp", path, false);
        for (plugin_name, plugin_root, source) in plugin_sources {
            let source_path = match source {
                pp_config::plugins::PluginMcpSource::File(file) => file.clone(),
                pp_config::plugins::PluginMcpSource::Inline(_) => {
                    plugin_root.join(".claude-plugin/plugin.json")
                }
            };
            match pp_config::plugins::extract_mcp_servers_map(source, plugin_root) {
                Ok(map) => {
                    let label = format!("plugin:{plugin_name}");
                    dir.add(map, &label, &source_path, false);
                }
                Err(error) => {
                    dir.diagnostics.push(format!(
                        "invalid plugin MCP config ({plugin_name}): {error:#}"
                    ));
                }
            }
        }
        if let Some(home) = home {
            for relative in [
                ".claude.json",
                ".claude/mcp.json",
                ".claude/.mcp.json",
                ".codex/config.toml",
            ] {
                let file = home.join(relative);
                let text = match fs::read_to_string(&file) {
                    Ok(text) => text,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(_) => {
                        dir.diagnostics
                            .push(format!("cannot read MCP source: {relative}"));
                        continue;
                    }
                };
                let codex = relative.ends_with(".toml");
                let parsed = if codex {
                    toml::from_str::<Value>(&text).map_err(|_| anyhow::anyhow!(INVALID))
                } else {
                    json_value(&text)
                };
                match parsed {
                    Ok(value) => {
                        let key = if codex { "mcp_servers" } else { "mcpServers" };
                        if let Some(servers) = value.get(key) {
                            if let Some(map) = servers.as_object() {
                                dir.add(
                                    map.clone().into_iter().collect(),
                                    if codex { "Codex" } else { "Claude Code" },
                                    &file,
                                    codex,
                                );
                            } else {
                                dir.diagnostics
                                    .push(format!("invalid MCP source field: {relative}"));
                            }
                        }
                    }
                    Err(_) => dir
                        .diagnostics
                        .push(format!("invalid MCP source format: {relative}")),
                }
            }
        }
        ensure!(
            dir.entries.len() <= 32,
            "MCP server count exceeds the limit of 32"
        );
        for (name, entry) in &mut dir.entries {
            // Plugin servers follow their plugin's state; per-server overrides never apply to them.
            if entry.source.starts_with("plugin:") {
                continue;
            }
            if native.enabled_servers.contains(name) {
                entry.enabled = true;
            }
            if native.disabled_servers.contains(name) {
                entry.enabled = false;
            }
        }
        Ok(dir)
    }
    fn add(&mut self, servers: BTreeMap<String, Value>, source: &str, path: &Path, codex: bool) {
        for (name, mut value) in servers {
            if self.entries.contains_key(&name) {
                continue;
            }
            let original_enabled = value
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let parsed = (|| -> Result<ServerConfig> {
                if codex {
                    value = normalize_codex(&value)?;
                }
                let is_plugin = source.starts_with("plugin:");
                if source != "pp"
                    && !is_plugin
                    && (value.get("read_only_tools").is_some()
                        || value.get("url").is_some()
                        || value
                            .get("type")
                            .and_then(Value::as_str)
                            .is_some_and(|t| t != "stdio"))
                {
                    bail!("unsupported");
                }
                let remote = value
                    .get("type")
                    .and_then(Value::as_str)
                    .is_some_and(|t| matches!(t, "http" | "sse"));
                let config = if remote {
                    let def: RemoteDefinition =
                        serde_json::from_value(value).map_err(|_| anyhow::anyhow!(INVALID))?;
                    let config = remote_config(&def.url, &def.headers, &def.env_headers, |name| {
                        match std::env::var(name) {
                            Ok(value) => Ok(Some(value)),
                            Err(std::env::VarError::NotPresent) => Ok(None),
                            Err(_) => bail!("invalid MCP header environment"),
                        }
                    })?;
                    ServerConfig {
                        transport: if def.transport == "http" {
                            TransportConfig::Http(config)
                        } else {
                            TransportConfig::Sse(config)
                        },
                        timeout_seconds: 30,
                        timeout_millis: Some(def.timeout),
                        read_only_tools: read_only_tools(def.read_only_tools)?,
                    }
                } else {
                    let def: Definition =
                        serde_json::from_value(value).map_err(|_| anyhow::anyhow!(INVALID))?;
                    ensure!(
                        def.transport.as_deref().is_none_or(|t| t == "stdio")
                            && (source == "pp" || is_plugin || def.extra.is_empty()),
                        "unsupported"
                    );
                    let cwd = def.cwd.map(|cwd| {
                        if cwd.is_absolute() {
                            cwd
                        } else {
                            path.parent().unwrap_or(Path::new(".")).join(cwd)
                        }
                    });
                    ServerConfig {
                        transport: TransportConfig::Stdio(StdioConfig {
                            command: def.command,
                            args: def.args,
                            env: def.env,
                            cwd,
                        }),
                        timeout_seconds: 30,
                        timeout_millis: Some(def.timeout),
                        read_only_tools: read_only_tools(def.read_only_tools)?,
                    }
                };
                validate_config(&BTreeMap::from([(name.clone(), config.clone())]))?;
                Ok(config)
            })();
            self.entries.insert(
                name,
                Entry {
                    source: source.into(),
                    path: path.into(),
                    enabled: original_enabled,
                    status: if parsed.is_ok() {
                        "not connected"
                    } else {
                        "unsupported / invalid config"
                    },
                    config: parsed.ok(),
                },
            );
        }
    }
    pub fn save_enabled(&self, name: &str, enabled: bool, token: &CancellationToken) -> Result<()> {
        let entry = self
            .entries
            .get(name)
            .ok_or_else(|| anyhow::anyhow!("unknown MCP server"))?;
        ensure!(
            !entry.source.starts_with("plugin:"),
            "MCP server {name} belongs to {}; enable or disable the plugin instead",
            entry.source
        );
        update_native_file(&self.path, token, |config| {
            config.enabled_servers.retain(|n| n != name);
            config.disabled_servers.retain(|n| n != name);
            if enabled {
                config.enabled_servers.push(name.into());
            } else {
                config.disabled_servers.push(name.into());
            }
            Ok(true)
        })
    }
}

/// Removes `names` from `disabledServers` in `mcp.json` when present, leaving absent files untouched.
pub fn clear_disabled_servers(
    path: &Path,
    names: &[String],
    token: &CancellationToken,
) -> Result<()> {
    if names.is_empty() || !path.exists() {
        return Ok(());
    }
    let current = read_native(path)?;
    if !current
        .disabled_servers
        .iter()
        .any(|disabled| names.iter().any(|name| name == disabled))
    {
        return Ok(());
    }
    update_native_file(path, token, |config| {
        let before = config.disabled_servers.len();
        config
            .disabled_servers
            .retain(|entry| !names.iter().any(|name| name == entry));
        Ok(config.disabled_servers.len() != before)
    })
}

fn update_native_file(
    path: &Path,
    token: &CancellationToken,
    mutator: impl FnOnce(&mut Native) -> Result<bool>,
) -> Result<()> {
    let parent = path.parent().ok_or_else(|| anyhow::anyhow!(INVALID))?;
    fs::create_dir_all(parent)
        .map_err(|_| anyhow::anyhow!("cannot create MCP config directory"))?;
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(parent.join("mcp.lock"))
        .map_err(|_| anyhow::anyhow!("cannot open MCP config lock"))?;
    ensure!(
        lock.metadata().is_ok_and(|m| m.is_file()),
        "MCP config lock must be a regular file"
    );
    let start = Instant::now();
    loop {
        cancellation::check(token)?;
        match rustix::fs::flock(&lock, rustix::fs::FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => break,
            Err(rustix::io::Errno::INTR | rustix::io::Errno::WOULDBLOCK) => {}
            Err(_) => bail!("cannot acquire MCP config lock"),
        }
        ensure!(
            start.elapsed() < Duration::from_secs(30),
            "timed out waiting for the MCP config lock"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    // Re-read after taking the lock so services and enable/disable settings just saved by another process are kept.
    let mut config = read_native(path)?;
    if !mutator(&mut config)? {
        return Ok(());
    }
    let data = serde_json::to_vec_pretty(&config).map_err(|_| anyhow::anyhow!(INVALID))?;
    let save = || -> std::io::Result<()> {
        let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
        tmp.as_file()
            .set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
        tmp.write_all(&data)?;
        tmp.write_all(b"\n")?;
        tmp.as_file().sync_all()?;
        tmp.persist(path).map_err(|e| e.error)?;
        Ok(())
    };
    cancellation::check(token)?;
    save().map_err(|_| anyhow::anyhow!("failed to save MCP config"))?;
    Ok(())
}

fn normalize_codex(value: &Value) -> Result<Value> {
    let map = value.as_object().ok_or_else(|| anyhow::anyhow!(INVALID))?;
    // Unsupported limit, authorization or transport options must not be silently dropped before starting.
    let allowed = [
        "command",
        "args",
        "env",
        "env_vars",
        "cwd",
        "enabled",
        "tool_timeout_sec",
        "startup_timeout_sec",
    ];
    ensure!(
        map.keys().all(|key| allowed.contains(&key.as_str())),
        "unsupported"
    );
    let mut result = map.clone();
    if let Some(vars) = result.remove("env_vars") {
        let names: Vec<String> =
            serde_json::from_value(vars).map_err(|_| anyhow::anyhow!(INVALID))?;
        let mut env: BTreeMap<String, String> =
            serde_json::from_value(result.remove("env").unwrap_or(json!({})))
                .map_err(|_| anyhow::anyhow!(INVALID))?;
        for name in names {
            if let Ok(value) = std::env::var(&name) {
                env.insert(name, value);
            }
        }
        result.insert("env".into(), json!(env));
    }
    // The current implementation uses a single request deadline; explicitly different startup/tool timeouts are not downgraded.
    let tool = result.remove("tool_timeout_sec");
    let startup = result.remove("startup_timeout_sec");
    ensure!(
        tool.is_none() || startup.is_none() || tool == startup,
        "unsupported"
    );
    if let Some(seconds) = tool.or(startup) {
        let millis = seconds
            .as_f64()
            .filter(|v| v.is_finite() && *v > 0.0 && *v <= (u64::MAX / 1000) as f64)
            .map(|s| (s * 1000.0).ceil() as u64)
            .ok_or_else(|| anyhow::anyhow!(INVALID))?;
        result.insert("timeout".into(), json!(millis));
    }
    Ok(Value::Object(result))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn stdio(entry: &Entry) -> &StdioConfig {
        let TransportConfig::Stdio(config) = &entry.config.as_ref().unwrap().transport else {
            panic!("expected stdio")
        };
        config
    }
    fn put(path: &Path, value: Value) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, value.to_string()).unwrap();
    }
    #[test]
    fn mcp_discovery_precedence_remote_headers_and_native_fields() {
        {
            let home = tempfile::tempdir().unwrap();
            let pp = home.path().join(".pp/agent/mcp.json");
            put(
                &pp,
                json!({"mcpServers":{"same":{"command":"pp"}},"enabledServers":["off"],"disabledServers":["same","off"]}),
            );
            put(
                &home.path().join(".claude.json"),
                json!({"projects":{"ignored":{"mcpServers":{"project":{"command":"bad"}}}},"mcpServers":{"same":{"command":"claude"},"off":{"command":"off","enabled":false},"claude":{"command":"claude"}}}),
            );
            put(
                &home.path().join(".claude/mcp.json"),
                json!({"mcpServers":{"claude":{"command":"shadowed"},"alternate":{"command":"alternate"}}}),
            );
            fs::create_dir_all(home.path().join(".codex")).unwrap();
            fs::write(home.path().join(".codex/config.toml"), "[mcp_servers.same]\ncommand='codex'\n[mcp_servers.codex]\ncommand='codex'\ncwd='server'\ntool_timeout_sec=2\n").unwrap();
            let dir = Directory::load_at(&pp, Some(home.path())).unwrap();
            assert_eq!(dir.entries.len(), 5);
            assert_eq!(stdio(&dir.entries["same"]).command, "pp");
            assert_eq!(stdio(&dir.entries["claude"]).command, "claude");
            assert!(!dir.entries["same"].enabled);
            assert!(!dir.entries["off"].enabled);
            let codex = dir.entries["codex"].config.as_ref().unwrap();
            assert_eq!(codex.timeout(), Duration::from_secs(2));
            assert_eq!(
                stdio(&dir.entries["codex"]).cwd.as_deref(),
                Some(home.path().join(".codex/server").as_path())
            );
        }
        {
            let url = "https://mcp.context7.com/mcp";
            let literal = BTreeMap::from([("Context7-API-Key".into(), "literal-secret".into())]);
            let environment = BTreeMap::from([("context7-api-key".into(), "PP_TEST_KEY".into())]);
            let config = remote_config(url, &literal, &environment, |_| {
                Ok(Some("env-secret".into()))
            })
            .unwrap();
            assert_eq!(config.headers["context7-api-key"], "env-secret");
            let config = remote_config(url, &literal, &environment, |_| Ok(None)).unwrap();
            assert_eq!(config.headers["Context7-API-Key"], "literal-secret");
            assert!(
                remote_config(url, &literal, &environment, |_| Ok(Some(String::new()))).is_err()
            );
            assert!(remote_config(url, &BTreeMap::new(), &environment, |_| Ok(None)).is_err());
            assert!(
                remote_config(url, &BTreeMap::new(), &environment, |_| Ok(Some(
                    "only-env".into()
                )))
                .is_ok()
            );
            assert!(remote_config(url, &literal, &BTreeMap::new(), |_| unreachable!()).is_ok());
            for key in [
                "bad header",
                "Accept",
                "mcp-session-id",
                "MCP-Protocol-Version",
                "Host",
                "Connection",
                "Content-Length",
            ] {
                let headers = BTreeMap::from([(key.into(), "secret".into())]);
                assert!(
                    remote_config(url, &headers, &BTreeMap::new(), |_| unreachable!()).is_err()
                );
            }
            let duplicate = BTreeMap::from([
                ("X-Key".into(), "one".into()),
                ("x-key".into(), "two".into()),
            ]);
            assert!(remote_config(url, &duplicate, &BTreeMap::new(), |_| unreachable!()).is_err());
            assert!(
                remote_config(url, &BTreeMap::new(), &duplicate, |_| Ok(Some(
                    "key".into()
                )))
                .is_err()
            );
            for value in ["", "key\r\nInjected: secret"] {
                assert!(
                    remote_config(
                        url,
                        &BTreeMap::from([("X-Key".into(), value.into())]),
                        &BTreeMap::new(),
                        |_| unreachable!()
                    )
                    .is_err()
                );
            }
            for url in [
                "file:///secret",
                "https://user:secret@example.com/mcp",
                "https://example.com/mcp#secret",
                "secret",
            ] {
                assert!(
                    remote_config(url, &literal, &BTreeMap::new(), |_| unreachable!()).is_err()
                );
            }
        }
        {
            let home = tempfile::tempdir().unwrap();
            let pp = home.path().join("mcp.json");
            let remote = json!({"type":"http","url":"http://127.0.0.1:1/mcp","headers":{"X-Key":"literal"},"env_headers":{"x-key":"PP_TEST_MCP_ENV_MISSING_536F"},"command":"unused","extra":[1]});
            let extra = json!({"version":2});
            put(
                &pp,
                json!({"mcpServers":{"remote":remote,"sse":{"type":"sse","url":"https://example.com/sse"}},"extra":extra}),
            );
            put(
                &home.path().join(".claude.json"),
                json!({"mcpServers":{"foreign":remote}}),
            );
            fs::create_dir_all(home.path().join(".codex")).unwrap();
            fs::write(
                home.path().join(".codex/config.toml"),
                "[mcp_servers.codex]\nurl='https://example.com/mcp'\n",
            )
            .unwrap();
            let dir = Directory::load_at(&pp, Some(home.path())).unwrap();
            assert!(matches!(
                dir.entries["remote"].config.as_ref().unwrap().transport,
                TransportConfig::Http(_)
            ));
            assert!(matches!(
                dir.entries["sse"].config.as_ref().unwrap().transport,
                TransportConfig::Sse(_)
            ));
            assert!(dir.entries["foreign"].config.is_none());
            assert!(dir.entries["codex"].config.is_none());
            dir.save_enabled("remote", false, &CancellationToken::new())
                .unwrap();
            let saved = read_native(&pp).unwrap();
            assert_eq!(saved.mcp_servers["remote"], remote);
            assert_eq!(saved.extra["extra"], extra);
            for field in [json!({"timeout":0}), json!({"timeout":null})] {
                let mut bad = remote.clone();
                bad.as_object_mut()
                    .unwrap()
                    .extend(field.as_object().unwrap().clone());
                put(&pp, json!({"mcpServers":{"bad":bad}}));
                assert!(
                    Directory::load_at(&pp, None).unwrap().entries["bad"]
                        .config
                        .is_none()
                );
            }
            put(
                &pp,
                json!({"mcpServers":{"no_type":{"url":"https://example.com/mcp"}}}),
            );
            assert!(
                Directory::load_at(&pp, None).unwrap().entries["no_type"]
                    .config
                    .is_none()
            );
        }
        {
            let home = tempfile::tempdir().unwrap();
            let pp = home.path().join("mcp.json");
            let entries = json!({
                "legacy":{"command":"x"},
                "local":{"command":"x","read_only_tools":["read:raw","查找"]},
                "remote":{"type":"http","url":"https://example.com/mcp","read_only_tools":["echo"]},
                "blank":{"command":"x","read_only_tools":[" "]},
                "duplicate":{"command":"x","read_only_tools":["echo","echo"]},
                "wildcard":{"command":"x","read_only_tools":["echo*"]}
            });
            put(&pp, json!({"mcpServers":entries}));
            put(
                &home.path().join(".claude.json"),
                json!({
                    "mcpServers":{"external":{"command":"x","read_only_tools":["echo"]}}
                }),
            );
            let directory = Directory::load_at(&pp, Some(home.path())).unwrap();
            let config = |name: &str| directory.entries[name].config.as_ref();
            assert!(config("legacy").unwrap().read_only_tools.is_empty());
            assert!(
                config("local")
                    .unwrap()
                    .read_only_tools
                    .contains("read:raw")
            );
            assert!(config("remote").unwrap().read_only_tools.contains("echo"));
            for invalid in ["blank", "duplicate", "wildcard", "external"] {
                assert!(config(invalid).is_none(), "{invalid}");
            }
        }
    }

    #[test]
    fn mcp_config_strict_json_atomic_save_and_foreign_isolation() {
        {
            let home = tempfile::tempdir().unwrap();
            let pp = home.path().join("mcp.json");
            for text in [
                "{mcpServers:{}}",
                r#"{"mcpServers":{"a":{"command":"x","command":"secret-value"}}}"#,
                r#"{"enabledServers":null}"#,
            ] {
                fs::write(&pp, text).unwrap();
                let error = Directory::load_at(&pp, None).err().unwrap();
                assert!(!error.to_string().contains("secret-value"));
            }
            put(
                &pp,
                json!({"mcpServers":{"good":{"command":"x","timeout":1,"extra":{"unused":true}},"bad":{"command":"x","timeout":0},"remote":{"type":"http","url":"secret-value"}}}),
            );
            let dir = Directory::load_at(&pp, None).unwrap();
            assert!(dir.entries["good"].config.is_some());
            for name in ["bad", "remote"] {
                assert!(dir.entries[name].config.is_none());
            }
            assert!(dir.diagnostics.is_empty());
        }
        {
            use std::os::unix::fs::PermissionsExt;
            let home = tempfile::tempdir().unwrap();
            let pp = home.path().join("mcp.json");
            put(
                &pp,
                json!({"mcpServers":{"a":{"command":"a"},"b":{"command":"b","enabled":false}}}),
            );
            let dir = Directory::load_at(&pp, None).unwrap();
            let another = dir.clone();
            let first = std::thread::spawn(move || {
                dir.save_enabled("a", false, &CancellationToken::new())
                    .unwrap()
            });
            let second = std::thread::spawn(move || {
                another
                    .save_enabled("b", true, &CancellationToken::new())
                    .unwrap()
            });
            first.join().unwrap();
            second.join().unwrap();
            let config = read_native(&pp).unwrap();
            assert_eq!(config.disabled_servers, ["a"]);
            assert_eq!(config.enabled_servers, ["b"]);
            assert_eq!(config.mcp_servers["a"]["command"], "a");
            assert_eq!(
                fs::metadata(&pp).unwrap().permissions().mode() & 0o777,
                0o600
            );
            let dir = Directory::load_at(&pp, None).unwrap();
            fs::write(&pp, "broken secret-value").unwrap();
            assert!(
                dir.save_enabled("a", true, &CancellationToken::new())
                    .is_err()
            );
            assert_eq!(fs::read_to_string(&pp).unwrap(), "broken secret-value");
        }
        {
            let home = tempfile::tempdir().unwrap();
            let pp = home.path().join("mcp.json");
            put(
                &home.path().join(".claude.json"),
                json!({"mcpServers":{"remote":{"type":"http","url":"secret-url"}}}),
            );
            fs::create_dir_all(home.path().join(".codex")).unwrap();
            fs::write(home.path().join(".codex/config.toml"), "secret-broken").unwrap();
            let dir = Directory::load_at(&pp, Some(home.path())).unwrap();
            assert!(dir.entries["remote"].config.is_none());
            assert_eq!(dir.diagnostics.len(), 1);
            assert!(!dir.diagnostics[0].contains("secret"));
        }
        {
            let home = tempfile::tempdir().unwrap();
            let pp = home.path().join("mcp.json");
            put(
                &pp,
                json!({"mcpServers":{"shared":{"command":"pp-cmd"}},"disabledServers":["plug-tool"]}),
            );
            let plugin_root = home.path().join("plugin");
            fs::create_dir_all(&plugin_root).unwrap();
            let mcp_file = plugin_root.join(".mcp.json");
            put(
                &mcp_file,
                json!({
                    "mcpServers": {
                        "shared": {"command": "${CLAUDE_PLUGIN_ROOT}/ignored"},
                        "plug-tool": {"command": "${CLAUDE_PLUGIN_ROOT}/bin/tool", "args": ["--root", "${PP_PLUGIN_ROOT}"]},
                        "plug-http": {"type": "http", "url": "https://example.com/mcp"}
                    }
                }),
            );
            let sources = vec![(
                "demo".to_owned(),
                plugin_root.clone(),
                pp_config::plugins::PluginMcpSource::File(mcp_file),
            )];
            let dir = Directory::load_with_sources(&pp, None, &sources).unwrap();
            assert_eq!(dir.entries["shared"].source, "pp");
            assert_eq!(dir.entries["plug-tool"].source, "plugin:demo");
            // The stale `disabledServers` entry for a plugin server is ignored.
            assert!(dir.entries["plug-tool"].enabled);
            assert!(dir.entries["plug-http"].enabled);
            let TransportConfig::Stdio(stdio) =
                &dir.entries["plug-tool"].config.as_ref().unwrap().transport
            else {
                panic!("expected stdio plugin MCP");
            };
            assert_eq!(stdio.command, format!("{}/bin/tool", plugin_root.display()));
            assert_eq!(
                stdio.args,
                vec!["--root", &plugin_root.display().to_string()]
            );

            // Plugin servers cannot be toggled on their own, and stale overrides never apply to them.
            let err = dir
                .save_enabled("plug-http", false, &CancellationToken::new())
                .unwrap_err();
            assert!(err.to_string().contains("plugin"), "{err:#}");
            put(
                &pp,
                json!({
                    "mcpServers": {"shared": {"command": "pp-cmd"}},
                    "disabledServers": ["plug-http", "plug-tool"]
                }),
            );
            let overridden = Directory::load_with_sources(&pp, None, &sources).unwrap();
            assert!(overridden.entries["plug-tool"].enabled);
            assert!(overridden.entries["plug-http"].enabled);

            // `clear_disabled_servers` removes only requested plugin servers and preserves others.
            put(
                &pp,
                json!({
                    "mcpServers": {"shared": {"command": "pp-cmd"}},
                    "disabledServers": ["plug-tool", "shared"],
                    "extraField": {"keep": true}
                }),
            );
            clear_disabled_servers(&pp, &["plug-tool".into()], &CancellationToken::new()).unwrap();
            let updated = read_native(&pp).unwrap();
            assert_eq!(updated.disabled_servers, vec!["shared"]);
            assert_eq!(updated.extra["extraField"], json!({"keep": true}));
        }
    }
}

#[cfg(test)]
mod lifecycle_tests {
    use super::*;
    use crate::{Access, Action, McpManager};
    #[test]
    fn mcp_plan_management_never_spawns_and_cleanup_tracks_later_connections() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mcp.json");
        let log = dir.path().join("server-log");
        fs::write(&path, json!({"mcpServers":{"local":{"command":"bash","args":[format!("{}/../../tests/fixtures/mcp_server.sh", env!("CARGO_MANIFEST_DIR"))],"env":{"MCP_LOG":log.to_str().unwrap(),"MCP_VALUE":"test"}}}}).to_string()).unwrap();
        let token = CancellationToken::new();
        let manager = McpManager::new_isolated(path, dir.path().to_path_buf());
        manager.connect_enabled(&token, Access::ReadOnly).unwrap();
        manager
            .manage(&Action::Disable("local".into()), &token, Access::ReadOnly)
            .unwrap();
        manager
            .manage(&Action::Enable("local".into()), &token, Access::ReadOnly)
            .unwrap();
        assert!(!log.exists());
        assert!(manager.definitions(Access::Full).is_empty());
        assert!(
            manager
                .manage(&Action::Reconnect("local".into()), &token, Access::ReadOnly)
                .is_err()
        );
        manager
            .manage(&Action::Reconnect("local".into()), &token, Access::Full)
            .unwrap();
        assert!(log.exists());
        assert!(!manager.definitions(Access::Full).is_empty());
        // An exit grant does not exist before connecting: shutdown must still close processes created afterwards.
        let server = manager.test_server("local").expect("connected server");
        manager.shutdown().unwrap();
        assert!(server.connection.lock().unwrap().child.is_none());
        // A reconnect after shutdown must not revive the process: the state stays in the failed terminal state and the tool table is empty.
        manager
            .manage(&Action::Reconnect("local".into()), &token, Access::Full)
            .unwrap();
        assert!(manager.definitions(Access::Full).is_empty());
        assert!(
            manager.view(Access::Full).entries[0]
                .status
                .starts_with("failed")
        );
        assert_eq!(manager.test_connection_count(), 0);
    }
}
