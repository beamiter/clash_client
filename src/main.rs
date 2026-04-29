use crossterm::{
    event::{self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyModifiers},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{
    backend::CrosstermBackend,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Cell, List, ListItem, ListState, Paragraph, Row, Table, Tabs},
    Frame, Terminal,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io;
use std::process::{Child, Command};
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use std::time::{Duration, Instant};
use tokio::runtime::Runtime;
use tokio::sync::mpsc;

// =============================================================================
// MODELS
// =============================================================================

#[derive(Deserialize, Serialize, Debug, Default, Clone)]
#[serde(rename_all = "kebab-case")]
struct ClashFullConfig {
    #[serde(rename = "mixed-port")]
    mixed_port: Option<u16>,
    #[serde(rename = "external-controller")]
    external_controller: Option<String>,
    #[serde(default)]
    proxies: Vec<ProxyConfigEntry>,
}

#[derive(Debug, PartialEq, Clone, Copy)]
enum ViewMode {
    Overview,
    Proxies,
    Connections,
    Logs,
    Settings,
}

#[derive(Debug, PartialEq, Clone, Copy)]
enum ProxySortBy {
    Name,
    Latency,
}

#[derive(Debug, Clone)]
struct ProxyLatencyResult {
    proxy_name: String,
    latency_ms: Option<u32>,
    status_message: String,
}

#[derive(Deserialize, Serialize, Debug, Default, Clone)]
#[serde(rename_all = "kebab-case")]
struct ProxyDetail {
    name: String,
    #[serde(rename = "type")]
    proxy_type: String,
    server: String,
    port: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ProxyConfigEntry {
    #[serde(flatten)]
    details: ProxyDetail,
    #[serde(skip)]
    latency_ms: Option<u32>,
    #[serde(skip)]
    latency_test_status: String,
}

impl Default for ProxyConfigEntry {
    fn default() -> Self {
        Self {
            details: ProxyDetail::default(),
            latency_ms: None,
            latency_test_status: "N/A".to_string(),
        }
    }
}

#[derive(Deserialize, Debug, Clone)]
struct ClashApiGeneralConfig {
    mode: String,
}

#[derive(Deserialize, Debug, Clone)]
struct ClashApiSelectorProxyInfo {
    now: Option<String>,
}

#[derive(Deserialize, Debug, Clone)]
struct ClashApiDelayResponse {
    delay: Option<u32>,
    message: Option<String>,
}

#[derive(Debug, Clone)]
struct AppDynamicClashInfo {
    mode: String,
    current_global_proxy_name: Option<String>,
    current_global_proxy_latency: String,
}

impl Default for AppDynamicClashInfo {
    fn default() -> Self {
        Self {
            mode: "未知".to_string(),
            current_global_proxy_name: None,
            current_global_proxy_latency: "N/A".to_string(),
        }
    }
}

#[derive(Debug)]
struct NetworkStats {
    upload_speed: u64,
    download_speed: u64,
    total_upload: u64,
    total_download: u64,
    previous_upload: u64,
    previous_download: u64,
    last_update: Instant,
    api_connected: bool,
    active_connections: usize,
}

impl Default for NetworkStats {
    fn default() -> Self {
        Self {
            upload_speed: 0,
            download_speed: 0,
            total_upload: 0,
            total_download: 0,
            previous_upload: 0,
            previous_download: 0,
            last_update: Instant::now(),
            api_connected: false,
            active_connections: 0,
        }
    }
}

#[derive(Debug, Clone)]
struct ConnectionInfo {
    host: String,
    network: String,
    rule: String,
    chains: String,
    upload: u64,
    download: u64,
}

#[derive(Debug, Clone)]
struct LogEntry {
    time: String,
    level: String,
    message: String,
}

#[derive(Deserialize, Serialize, Debug, Clone)]
#[serde(default)]
struct AppState {
    config_path: String,
    clash_path: String,
    api_port: String,
    latency_test_url: String,
    latency_test_timeout_ms: u32,
    subscribe_url: String,
}

impl Default for AppState {
    fn default() -> Self {
        let default_config_path = dirs::config_dir()
            .map(|p| p.join("clash/config.yaml"))
            .unwrap_or_else(|| std::path::PathBuf::from("config.yaml"))
            .to_string_lossy()
            .to_string();

        Self {
            config_path: default_config_path,
            clash_path: "clash".to_string(),
            api_port: "9090".to_string(),
            latency_test_url: "http://www.gstatic.com/generate_204".to_string(),
            latency_test_timeout_ms: 5000,
            subscribe_url: String::new(),
        }
    }
}

// =============================================================================
// GLOBAL RUNTIME
// =============================================================================

static TOKIO_RUNTIME: LazyLock<Runtime> =
    LazyLock::new(|| Runtime::new().expect("Failed to create Tokio runtime"));

// =============================================================================
// UTILITIES
// =============================================================================

fn extract_port_from_controller_string(controller_addr: &str) -> Option<String> {
    if let Some(port_str) = controller_addr.split(':').last() {
        if !port_str.is_empty() && port_str.chars().all(char::is_numeric) {
            return Some(port_str.to_string());
        }
    }
    None
}

fn detect_mihomo_version(clash_path: &str) -> String {
    Command::new(clash_path)
        .arg("-v")
        .output()
        .ok()
        .and_then(|out| {
            let s = String::from_utf8_lossy(&out.stdout);
            s.split_whitespace()
                .find(|w| w.starts_with('v'))
                .map(|v| v.to_string())
        })
        .unwrap_or_else(|| "未知".to_string())
}

fn latency_color(latency_ms: Option<u32>) -> Color {
    match latency_ms {
        Some(ms) if ms < 100 => Color::Green,
        Some(ms) if ms < 200 => Color::LightGreen,
        Some(ms) if ms < 500 => Color::Yellow,
        Some(ms) if ms < 1000 => Color::Magenta,
        Some(_) => Color::Red,
        None => Color::Gray,
    }
}

fn proxy_type_color(proxy_type: &str) -> Color {
    match proxy_type.to_lowercase().as_str() {
        "ss" | "shadowsocks" => Color::Blue,
        "vmess" => Color::Magenta,
        "trojan" => Color::LightMagenta,
        "ssr" => Color::Cyan,
        "http" | "https" => Color::Yellow,
        "vless" => Color::LightBlue,
        _ => Color::Gray,
    }
}

fn format_bytes(bytes: u64) -> String {
    humansize::format_size(bytes, humansize::BINARY)
}

fn format_speed(bytes_per_sec: u64) -> String {
    format!("{}/s", format_bytes(bytes_per_sec))
}

// =============================================================================
// APPLICATION STATE
// =============================================================================

struct App {
    should_quit: bool,
    current_view: ViewMode,

    // Clash state
    app_state: AppState,
    is_running: bool,
    clash_process: Option<Child>,

    // Config editor
    config_content: String,
    config_status: String,

    // Shared data
    stats: Arc<RwLock<NetworkStats>>,
    dynamic_info: Arc<RwLock<AppDynamicClashInfo>>,
    proxies: Arc<RwLock<Vec<ProxyConfigEntry>>>,
    connections: Arc<RwLock<Vec<ConnectionInfo>>>,
    logs: Arc<RwLock<VecDeque<LogEntry>>>,

    api_port_for_monitor: Arc<RwLock<String>>,
    http_client: reqwest::Client,
    is_testing_all: Arc<Mutex<bool>>,

    // Proxy management
    all_proxies_test_status: String,
    proxy_sort_by: ProxySortBy,
    proxy_search_query: String,
    proxy_list_state: ListState,

    // Latency test
    latency_rx: mpsc::Receiver<ProxyLatencyResult>,
    latency_tx: mpsc::Sender<ProxyLatencyResult>,

    // Subscribe
    subscribe_status: Arc<RwLock<String>>,
    is_importing: Arc<Mutex<bool>>,

    // Mihomo version
    current_mihomo_version: String,
    latest_mihomo_version: Arc<RwLock<String>>,
    update_status: Arc<RwLock<String>>,
    is_updating: Arc<Mutex<bool>>,

    // Log filter
    log_level_filter: String,
    log_list_state: ListState,

    // UI state
    tabs: Vec<&'static str>,
    tab_index: usize,

    // Settings editor
    settings_mode: SettingsMode,
    settings_input: String,
}

#[derive(Debug, PartialEq, Clone, Copy)]
enum SettingsMode {
    None,
    EditConfigPath,
    EditClashPath,
    EditSubscribeUrl,
}

impl App {
    fn new() -> Self {
        let app_state = Self::load_state();

        let stats = Arc::new(RwLock::new(NetworkStats::default()));
        let dynamic_info = Arc::new(RwLock::new(AppDynamicClashInfo::default()));
        let proxies = Arc::new(RwLock::new(Vec::new()));
        let connections = Arc::new(RwLock::new(Vec::new()));
        let logs = Arc::new(RwLock::new(VecDeque::with_capacity(500)));
        let api_port_for_monitor = Arc::new(RwLock::new(app_state.api_port.clone()));

        let (tx, rx) = mpsc::channel(100);

        let http_client = reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();

        let current_mihomo_version = detect_mihomo_version(&app_state.clash_path);

        let mut app = Self {
            should_quit: false,
            current_view: ViewMode::Overview,

            app_state,
            is_running: false,
            clash_process: None,

            config_content: String::new(),
            config_status: String::new(),

            stats: stats.clone(),
            dynamic_info: dynamic_info.clone(),
            proxies: proxies.clone(),
            connections: connections.clone(),
            logs: logs.clone(),

            api_port_for_monitor: api_port_for_monitor.clone(),
            http_client: http_client.clone(),
            is_testing_all: Arc::new(Mutex::new(false)),

            all_proxies_test_status: String::new(),
            proxy_sort_by: ProxySortBy::Name,
            proxy_search_query: String::new(),
            proxy_list_state: ListState::default(),

            latency_rx: rx,
            latency_tx: tx,

            subscribe_status: Arc::new(RwLock::new(String::new())),
            is_importing: Arc::new(Mutex::new(false)),

            current_mihomo_version,
            latest_mihomo_version: Arc::new(RwLock::new("未检查".to_string())),
            update_status: Arc::new(RwLock::new(String::new())),
            is_updating: Arc::new(Mutex::new(false)),

            log_level_filter: "ALL".to_string(),
            log_list_state: ListState::default(),

            tabs: vec!["概览", "代理", "连接", "日志", "设置"],
            tab_index: 0,

            settings_mode: SettingsMode::None,
            settings_input: String::new(),
        };

        // Start monitoring
        Self::start_monitor_traffic(
            stats,
            dynamic_info,
            connections,
            logs,
            api_port_for_monitor,
            http_client,
        );

        app.load_config_from_file();
        app
    }

    fn load_state() -> AppState {
        let state_path = dirs::config_dir()
            .map(|p| p.join("clash_client/state.json"))
            .unwrap_or_else(|| std::path::PathBuf::from("state.json"));

        fs::read_to_string(&state_path)
            .ok()
            .and_then(|content| serde_json::from_str(&content).ok())
            .unwrap_or_default()
    }

    fn save_state(&self) {
        let state_path = dirs::config_dir()
            .map(|p| p.join("clash_client/state.json"))
            .unwrap_or_else(|| std::path::PathBuf::from("state.json"));

        if let Some(parent) = state_path.parent() {
            let _ = fs::create_dir_all(parent);
        }

        if let Ok(json) = serde_json::to_string_pretty(&self.app_state) {
            let _ = fs::write(&state_path, json);
        }
    }

    fn load_config_from_file(&mut self) {
        match fs::read_to_string(&self.app_state.config_path) {
            Ok(content) => {
                self.config_content = content;
                match serde_yaml::from_str::<ClashFullConfig>(&self.config_content) {
                    Ok(parsed) => {
                        self.config_status = format!("加载成功 ({})", chrono::Local::now().format("%H:%M:%S"));

                        {
                            let mut list = self.proxies.write().unwrap();
                            *list = parsed.proxies.clone();
                            for p in list.iter_mut() {
                                p.latency_ms = None;
                                p.latency_test_status = "N/A".to_string();
                            }
                        }

                        if let Some(ec) = parsed.external_controller {
                            if let Some(port) = extract_port_from_controller_string(&ec) {
                                if self.app_state.api_port != port {
                                    self.app_state.api_port = port.clone();
                                    *self.api_port_for_monitor.write().unwrap() = port;
                                }
                            }
                        }
                        self.sort_proxies();
                    }
                    Err(e) => self.config_status = format!("解析失败: {}", e),
                }
            }
            Err(e) => self.config_status = format!("读取失败: {}", e),
        }
    }

    fn save_config_to_file(&mut self) {
        if let Err(e) = fs::write(&self.app_state.config_path, &self.config_content) {
            self.config_status = format!("保存失败: {}", e);
        } else {
            self.config_status = format!("已保存 ({})", chrono::Local::now().format("%H:%M:%S"));
            self.load_config_from_file();
        }
    }

    fn start_clash(&mut self) {
        if self.is_running {
            return;
        }
        match Command::new(&self.app_state.clash_path)
            .arg("-f")
            .arg(&self.app_state.config_path)
            .spawn()
        {
            Ok(child) => {
                self.clash_process = Some(child);
                self.is_running = true;
                self.config_status = "Clash 已启动".to_string();
            }
            Err(e) => self.config_status = format!("启动失败: {}", e),
        }
    }

    fn stop_clash(&mut self) {
        if let Some(mut child) = self.clash_process.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.is_running = false;
        self.config_status = "Clash 已停止".to_string();
    }

    fn sort_proxies(&mut self) {
        let mut proxies = self.proxies.write().unwrap();
        match self.proxy_sort_by {
            ProxySortBy::Name => {
                proxies.sort_by(|a, b| a.details.name.cmp(&b.details.name));
            }
            ProxySortBy::Latency => {
                proxies.sort_by(|a, b| match (a.latency_ms, b.latency_ms) {
                    (Some(x), Some(y)) => x.cmp(&y),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => a.details.name.cmp(&b.details.name),
                });
            }
        }
    }

    fn test_all_proxies(&mut self) {
        let is_testing = *self.is_testing_all.lock().unwrap();
        if is_testing {
            return;
        }

        *self.is_testing_all.lock().unwrap() = true;
        self.all_proxies_test_status = "测试中...".to_string();

        let proxies = self.proxies.read().unwrap().clone();
        let client = self.http_client.clone();
        let api_port = self.app_state.api_port.clone();
        let test_url = self.app_state.latency_test_url.clone();
        let timeout = self.app_state.latency_test_timeout_ms;
        let tx = self.latency_tx.clone();
        let is_testing_all = self.is_testing_all.clone();

        TOKIO_RUNTIME.spawn(async move {
            let base_url = format!("http://127.0.0.1:{}", api_port);
            let semaphore = Arc::new(tokio::sync::Semaphore::new(10));

            let mut handles = Vec::new();

            for proxy in proxies {
                let permit = semaphore.clone().acquire_owned().await.unwrap();
                let client = client.clone();
                let base_url = base_url.clone();
                let test_url = test_url.clone();
                let tx = tx.clone();
                let proxy_name = proxy.details.name.clone();

                let handle = tokio::spawn(async move {
                    let delay_url = format!(
                        "{}/proxies/{}/delay?url={}&timeout={}",
                        base_url,
                        urlencoding::encode(&proxy_name),
                        urlencoding::encode(&test_url),
                        timeout
                    );

                    let result = match client.get(&delay_url).send().await {
                        Ok(resp) => match resp.json::<ClashApiDelayResponse>().await {
                            Ok(delay_resp) => ProxyLatencyResult {
                                proxy_name: proxy_name.clone(),
                                latency_ms: delay_resp.delay,
                                status_message: delay_resp
                                    .message
                                    .unwrap_or_else(|| "成功".to_string()),
                            },
                            Err(_) => ProxyLatencyResult {
                                proxy_name: proxy_name.clone(),
                                latency_ms: None,
                                status_message: "解析失败".to_string(),
                            },
                        },
                        Err(_) => ProxyLatencyResult {
                            proxy_name: proxy_name.clone(),
                            latency_ms: None,
                            status_message: "请求失败".to_string(),
                        },
                    };

                    let _ = tx.send(result).await;
                    drop(permit);
                });

                handles.push(handle);
            }

            for h in handles {
                let _ = h.await;
            }

            *is_testing_all.lock().unwrap() = false;
        });
    }

    fn process_latency_results(&mut self) {
        while let Ok(result) = self.latency_rx.try_recv() {
            let mut proxies = self.proxies.write().unwrap();
            if let Some(p) = proxies.iter_mut().find(|p| p.details.name == result.proxy_name) {
                p.latency_ms = result.latency_ms;
                p.latency_test_status = result.status_message;
            }
        }

        let is_testing = *self.is_testing_all.lock().unwrap();
        if !is_testing && !self.all_proxies_test_status.is_empty() {
            self.all_proxies_test_status = "测试完成".to_string();
        }
    }

    fn set_proxy_global(&self, name: String) {
        let client = self.http_client.clone();
        let api_port = self.app_state.api_port.clone();

        TOKIO_RUNTIME.spawn(async move {
            let url = format!("http://127.0.0.1:{}/proxies/GLOBAL", api_port);
            let mut body = HashMap::new();
            body.insert("name", name);
            let _ = client.put(&url).json(&body).send().await;
        });
    }

    fn import_from_url(&mut self) {
        let url = self.app_state.subscribe_url.trim().to_string();
        if url.is_empty() {
            *self.subscribe_status.write().unwrap() = "URL 不能为空".to_string();
            return;
        }

        {
            let mut importing = self.is_importing.lock().unwrap();
            if *importing {
                return;
            }
            *importing = true;
        }

        *self.subscribe_status.write().unwrap() = "正在下载...".to_string();

        let client = self.http_client.clone();
        let config_path = self.app_state.config_path.clone();
        let status = self.subscribe_status.clone();
        let is_importing = self.is_importing.clone();

        TOKIO_RUNTIME.spawn(async move {
            let result: Result<(), String> = async {
                let resp = client
                    .get(&url)
                    .send()
                    .await
                    .map_err(|e| format!("下载失败: {}", e))?;

                let bytes = resp
                    .bytes()
                    .await
                    .map_err(|e| format!("读取失败: {}", e))?;

                fs::write(&config_path, &bytes).map_err(|e| format!("写入失败: {}", e))?;

                Ok(())
            }
            .await;

            match result {
                Ok(()) => {
                    *status.write().unwrap() = "导入成功".to_string();
                }
                Err(e) => {
                    *status.write().unwrap() = e;
                }
            }

            *is_importing.lock().unwrap() = false;
        });
    }

    fn check_mihomo_update(&self) {
        let client = self.http_client.clone();
        let latest = self.latest_mihomo_version.clone();
        let status = self.update_status.clone();

        *status.write().unwrap() = "正在检查...".to_string();

        TOKIO_RUNTIME.spawn(async move {
            let result: Result<String, String> = async {
                let resp = client
                    .get("https://api.github.com/repos/MetaCubeX/mihomo/releases/latest")
                    .header("User-Agent", "clash-client")
                    .send()
                    .await
                    .map_err(|e| format!("请求失败: {}", e))?;

                let json: serde_json::Value = resp
                    .json()
                    .await
                    .map_err(|e| format!("解析失败: {}", e))?;

                json["tag_name"]
                    .as_str()
                    .map(|s| s.to_string())
                    .ok_or_else(|| "未找到版本号".to_string())
            }
            .await;

            match result {
                Ok(version) => {
                    *latest.write().unwrap() = version.clone();
                    *status.write().unwrap() = format!("最新版本: {}", version);
                }
                Err(e) => {
                    *status.write().unwrap() = e;
                }
            }
        });
    }

    fn start_monitor_traffic(
        stats: Arc<RwLock<NetworkStats>>,
        dynamic_info: Arc<RwLock<AppDynamicClashInfo>>,
        connections: Arc<RwLock<Vec<ConnectionInfo>>>,
        _logs: Arc<RwLock<VecDeque<LogEntry>>>,
        api_port: Arc<RwLock<String>>,
        client: reqwest::Client,
    ) {
        TOKIO_RUNTIME.spawn(async move {
            loop {
                let port = api_port.read().unwrap().clone();
                let base_url = format!("http://127.0.0.1:{}", port);

                // Update dynamic info
                Self::update_clash_info(&client, &base_url, &dynamic_info).await;

                // Update traffic stats
                Self::update_traffic(&client, &base_url, &stats).await;

                // Update connections
                Self::update_connections(&client, &base_url, &connections, &stats).await;

                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        });
    }

    async fn update_clash_info(
        client: &reqwest::Client,
        base_url: &str,
        info: &Arc<RwLock<AppDynamicClashInfo>>,
    ) {
        let config_url = format!("{}/configs", base_url);
        let mut new_mode = "获取失败".to_string();

        if let Ok(resp) = client.get(&config_url).send().await {
            if let Ok(cfg) = resp.json::<ClashApiGeneralConfig>().await {
                new_mode = cfg.mode;
            }
        }

        let mut new_global = None;
        if new_mode.to_lowercase() == "global" {
            let proxy_url = format!("{}/proxies/GLOBAL", base_url);
            if let Ok(resp) = client.get(&proxy_url).send().await {
                if let Ok(p) = resp.json::<ClashApiSelectorProxyInfo>().await {
                    new_global = p.now;
                }
            }
        }

        let mut i = info.write().unwrap();
        if i.mode != new_mode || i.current_global_proxy_name != new_global {
            i.current_global_proxy_latency = "N/A".to_string();
        }
        i.mode = new_mode;
        i.current_global_proxy_name = new_global;
    }

    async fn update_traffic(
        client: &reqwest::Client,
        base_url: &str,
        stats: &Arc<RwLock<NetworkStats>>,
    ) {
        #[derive(Deserialize)]
        struct TrafficResp {
            up: u64,
            down: u64,
        }

        let traffic_url = format!("{}/traffic", base_url);
        if let Ok(resp) = client.get(&traffic_url).send().await {
            if let Ok(traffic) = resp.json::<TrafficResp>().await {
                let mut s = stats.write().unwrap();
                let now = Instant::now();
                let elapsed = now.duration_since(s.last_update).as_secs_f64();

                if elapsed > 0.0 {
                    s.upload_speed = ((traffic.up.saturating_sub(s.previous_upload)) as f64 / elapsed) as u64;
                    s.download_speed = ((traffic.down.saturating_sub(s.previous_download)) as f64 / elapsed) as u64;
                }

                s.total_upload = traffic.up;
                s.total_download = traffic.down;
                s.previous_upload = traffic.up;
                s.previous_download = traffic.down;
                s.last_update = now;
                s.api_connected = true;
            }
        }
    }

    async fn update_connections(
        client: &reqwest::Client,
        base_url: &str,
        connections: &Arc<RwLock<Vec<ConnectionInfo>>>,
        stats: &Arc<RwLock<NetworkStats>>,
    ) {
        #[derive(Deserialize)]
        struct Connection {
            metadata: Metadata,
            upload: u64,
            download: u64,
            chains: Vec<String>,
        }

        #[derive(Deserialize)]
        struct Metadata {
            host: Option<String>,
            network: String,
            #[serde(rename = "sourceIP")]
            source_ip: Option<String>,
            #[serde(rename = "destinationIP")]
            destination_ip: Option<String>,
        }

        #[derive(Deserialize)]
        struct ConnectionsResp {
            connections: Vec<Connection>,
        }

        let conns_url = format!("{}/connections", base_url);
        if let Ok(resp) = client.get(&conns_url).send().await {
            if let Ok(data) = resp.json::<ConnectionsResp>().await {
                let count = data.connections.len();

                let conn_list: Vec<ConnectionInfo> = data
                    .connections
                    .into_iter()
                    .map(|c| ConnectionInfo {
                        host: c.metadata.host.unwrap_or_else(|| {
                            c.metadata
                                .destination_ip
                                .unwrap_or_else(|| "N/A".to_string())
                        }),
                        network: c.metadata.network,
                        rule: "N/A".to_string(),
                        chains: c.chains.join(" -> "),
                        upload: c.upload,
                        download: c.download,
                    })
                    .collect();

                *connections.write().unwrap() = conn_list;
                stats.write().unwrap().active_connections = count;
            }
        }
    }

    fn handle_key_event(&mut self, key: event::KeyEvent) {
        // Settings input mode
        if self.settings_mode != SettingsMode::None {
            match key.code {
                KeyCode::Esc => {
                    self.settings_mode = SettingsMode::None;
                    self.settings_input.clear();
                }
                KeyCode::Enter => {
                    match self.settings_mode {
                        SettingsMode::EditConfigPath => {
                            self.app_state.config_path = self.settings_input.clone();
                            self.load_config_from_file();
                        }
                        SettingsMode::EditClashPath => {
                            self.app_state.clash_path = self.settings_input.clone();
                            self.current_mihomo_version =
                                detect_mihomo_version(&self.app_state.clash_path);
                        }
                        SettingsMode::EditSubscribeUrl => {
                            self.app_state.subscribe_url = self.settings_input.clone();
                        }
                        _ => {}
                    }
                    self.settings_mode = SettingsMode::None;
                    self.settings_input.clear();
                    self.save_state();
                }
                KeyCode::Char(c) => {
                    self.settings_input.push(c);
                }
                KeyCode::Backspace => {
                    self.settings_input.pop();
                }
                _ => {}
            }
            return;
        }

        // Global keys
        match key.code {
            KeyCode::Char('q') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.should_quit = true;
            }
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.should_quit = true;
            }
            KeyCode::Tab => {
                self.tab_index = (self.tab_index + 1) % self.tabs.len();
                self.current_view = match self.tab_index {
                    0 => ViewMode::Overview,
                    1 => ViewMode::Proxies,
                    2 => ViewMode::Connections,
                    3 => ViewMode::Logs,
                    4 => ViewMode::Settings,
                    _ => ViewMode::Overview,
                };
            }
            KeyCode::Char('1') => {
                self.tab_index = 0;
                self.current_view = ViewMode::Overview;
            }
            KeyCode::Char('2') => {
                self.tab_index = 1;
                self.current_view = ViewMode::Proxies;
            }
            KeyCode::Char('3') => {
                self.tab_index = 2;
                self.current_view = ViewMode::Connections;
            }
            KeyCode::Char('4') => {
                self.tab_index = 3;
                self.current_view = ViewMode::Logs;
            }
            KeyCode::Char('5') => {
                self.tab_index = 4;
                self.current_view = ViewMode::Settings;
            }
            _ => {}
        }

        // View-specific keys
        match self.current_view {
            ViewMode::Overview => self.handle_overview_keys(key),
            ViewMode::Proxies => self.handle_proxies_keys(key),
            ViewMode::Connections => {}
            ViewMode::Logs => self.handle_logs_keys(key),
            ViewMode::Settings => self.handle_settings_keys(key),
        }
    }

    fn handle_overview_keys(&mut self, key: event::KeyEvent) {
        match key.code {
            KeyCode::Char('s') => {
                self.start_clash();
            }
            KeyCode::Char('x') => {
                self.stop_clash();
            }
            KeyCode::Char('r') => {
                self.stop_clash();
                std::thread::sleep(Duration::from_millis(500));
                self.start_clash();
            }
            _ => {}
        }
    }

    fn handle_proxies_keys(&mut self, key: event::KeyEvent) {
        match key.code {
            KeyCode::Char('t') => {
                self.test_all_proxies();
            }
            KeyCode::Char('n') => {
                self.proxy_sort_by = ProxySortBy::Name;
                self.sort_proxies();
            }
            KeyCode::Char('l') => {
                self.proxy_sort_by = ProxySortBy::Latency;
                self.sort_proxies();
            }
            KeyCode::Down | KeyCode::Char('j') => {
                let len = self.proxies.read().unwrap().len();
                if len > 0 {
                    let i = self.proxy_list_state.selected().unwrap_or(0);
                    self.proxy_list_state.select(Some((i + 1).min(len - 1)));
                }
            }
            KeyCode::Up | KeyCode::Char('k') => {
                let len = self.proxies.read().unwrap().len();
                if len > 0 {
                    let i = self.proxy_list_state.selected().unwrap_or(0);
                    self.proxy_list_state.select(Some(i.saturating_sub(1)));
                }
            }
            KeyCode::Enter => {
                if let Some(idx) = self.proxy_list_state.selected() {
                    let proxies = self.proxies.read().unwrap();
                    if let Some(proxy) = proxies.get(idx) {
                        let name = proxy.details.name.clone();
                        self.set_proxy_global(name);
                    }
                }
            }
            _ => {}
        }
    }

    fn handle_logs_keys(&mut self, key: event::KeyEvent) {
        match key.code {
            KeyCode::Char('c') => {
                self.logs.write().unwrap().clear();
            }
            KeyCode::Char('a') => {
                self.log_level_filter = "ALL".to_string();
            }
            KeyCode::Char('e') => {
                self.log_level_filter = "ERROR".to_string();
            }
            KeyCode::Char('w') => {
                self.log_level_filter = "WARNING".to_string();
            }
            KeyCode::Char('i') => {
                self.log_level_filter = "INFO".to_string();
            }
            _ => {}
        }
    }

    fn handle_settings_keys(&mut self, key: event::KeyEvent) {
        match key.code {
            KeyCode::Char('c') => {
                self.settings_mode = SettingsMode::EditConfigPath;
                self.settings_input = self.app_state.config_path.clone();
            }
            KeyCode::Char('p') => {
                self.settings_mode = SettingsMode::EditClashPath;
                self.settings_input = self.app_state.clash_path.clone();
            }
            KeyCode::Char('u') => {
                self.settings_mode = SettingsMode::EditSubscribeUrl;
                self.settings_input = self.app_state.subscribe_url.clone();
            }
            KeyCode::Char('i') => {
                self.import_from_url();
            }
            KeyCode::Char('m') => {
                self.check_mihomo_update();
            }
            KeyCode::Char('r') => {
                self.load_config_from_file();
            }
            _ => {}
        }
    }
}

// =============================================================================
// UI RENDERING
// =============================================================================

fn ui(f: &mut Frame, app: &mut App) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(0),
            Constraint::Length(1),
        ])
        .split(f.area());

    // Render tabs
    let titles: Vec<Line> = app
        .tabs
        .iter()
        .map(|t| Line::from(*t))
        .collect();
    let tabs = Tabs::new(titles)
        .block(Block::default().borders(Borders::ALL).title("Mihomo 控制面板"))
        .select(app.tab_index)
        .style(Style::default().fg(Color::White))
        .highlight_style(
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        );
    f.render_widget(tabs, chunks[0]);

    // Render main view
    match app.current_view {
        ViewMode::Overview => render_overview(f, app, chunks[1]),
        ViewMode::Proxies => render_proxies(f, app, chunks[1]),
        ViewMode::Connections => render_connections(f, app, chunks[1]),
        ViewMode::Logs => render_logs(f, app, chunks[1]),
        ViewMode::Settings => render_settings(f, app, chunks[1]),
    }

    // Render status bar
    let status_text = if app.settings_mode != SettingsMode::None {
        format!("输入模式 (Esc 取消, Enter 确认): {}", app.settings_input)
    } else {
        "Ctrl+Q: 退出 | Tab/1-5: 切换视图 | ?: 帮助".to_string()
    };
    let status = Paragraph::new(status_text)
        .style(Style::default().fg(Color::Gray));
    f.render_widget(status, chunks[2]);
}

fn render_overview(f: &mut Frame, app: &App, area: Rect) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(7),
            Constraint::Length(5),
            Constraint::Min(0),
        ])
        .margin(1)
        .split(area);

    // Clash status
    let stats = app.stats.read().unwrap();
    let info = app.dynamic_info.read().unwrap();

    let status_color = if app.is_running {
        Color::Green
    } else {
        Color::Red
    };

    let status_text = vec![
        Line::from(vec![
            Span::raw("状态: "),
            Span::styled(
                if app.is_running { "运行中" } else { "已停止" },
                Style::default().fg(status_color).add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(vec![
            Span::raw("模式: "),
            Span::styled(&info.mode, Style::default().fg(Color::Cyan)),
        ]),
        Line::from(vec![
            Span::raw("当前代理: "),
            Span::styled(
                info.current_global_proxy_name
                    .as_deref()
                    .unwrap_or("无"),
                Style::default().fg(Color::Yellow),
            ),
        ]),
        Line::from(vec![
            Span::raw("API 状态: "),
            Span::styled(
                if stats.api_connected { "已连接" } else { "未连接" },
                Style::default().fg(if stats.api_connected {
                    Color::Green
                } else {
                    Color::Red
                }),
            ),
        ]),
        Line::from(vec![
            Span::raw("版本: "),
            Span::styled(&app.current_mihomo_version, Style::default().fg(Color::Magenta)),
        ]),
    ];

    let status_block = Paragraph::new(status_text)
        .block(Block::default().borders(Borders::ALL).title("系统状态"));
    f.render_widget(status_block, chunks[0]);

    // Traffic stats
    let traffic_text = vec![
        Line::from(vec![
            Span::raw("上传速度: "),
            Span::styled(
                format_speed(stats.upload_speed),
                Style::default().fg(Color::Green),
            ),
        ]),
        Line::from(vec![
            Span::raw("下载速度: "),
            Span::styled(
                format_speed(stats.download_speed),
                Style::default().fg(Color::Blue),
            ),
        ]),
        Line::from(vec![
            Span::raw("活动连接: "),
            Span::styled(
                stats.active_connections.to_string(),
                Style::default().fg(Color::Yellow),
            ),
        ]),
    ];

    let traffic_block = Paragraph::new(traffic_text)
        .block(Block::default().borders(Borders::ALL).title("网络统计"));
    f.render_widget(traffic_block, chunks[1]);

    // Help
    let help_text = vec![
        Line::from(""),
        Line::from("快捷键:"),
        Line::from("  s - 启动 Clash"),
        Line::from("  x - 停止 Clash"),
        Line::from("  r - 重启 Clash"),
        Line::from(""),
        Line::from(format!("状态: {}", app.config_status)),
    ];

    let help_block = Paragraph::new(help_text)
        .block(Block::default().borders(Borders::ALL).title("操作"));
    f.render_widget(help_block, chunks[2]);
}

fn render_proxies(f: &mut Frame, app: &mut App, area: Rect) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(3), Constraint::Min(0)])
        .margin(1)
        .split(area);

    // Header
    let header_text = format!(
        "排序: {} | 测试状态: {} | t:测试全部 n:按名称 l:按延迟 j/k:上下 Enter:选择",
        match app.proxy_sort_by {
            ProxySortBy::Name => "名称",
            ProxySortBy::Latency => "延迟",
        },
        app.all_proxies_test_status
    );
    let header = Paragraph::new(header_text).block(Block::default().borders(Borders::ALL));
    f.render_widget(header, chunks[0]);

    // Proxy list
    let proxies = app.proxies.read().unwrap();
    let items: Vec<ListItem> = proxies
        .iter()
        .map(|p| {
            let latency_str = p
                .latency_ms
                .map(|ms| format!("{}ms", ms))
                .unwrap_or_else(|| "N/A".to_string());

            let color = latency_color(p.latency_ms);
            let type_color = proxy_type_color(&p.details.proxy_type);

            let line = Line::from(vec![
                Span::styled(
                    format!("{:30}", p.details.name),
                    Style::default().fg(Color::White),
                ),
                Span::styled(
                    format!("{:10}", p.details.proxy_type),
                    Style::default().fg(type_color),
                ),
                Span::styled(
                    format!("{:40}", p.details.server),
                    Style::default().fg(Color::Gray),
                ),
                Span::styled(format!("{:8}", latency_str), Style::default().fg(color)),
            ]);

            ListItem::new(line)
        })
        .collect();

    let list = List::new(items)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(format!("代理列表 ({} 个)", proxies.len())),
        )
        .highlight_style(
            Style::default()
                .bg(Color::DarkGray)
                .add_modifier(Modifier::BOLD),
        );

    f.render_stateful_widget(list, chunks[1], &mut app.proxy_list_state);
}

fn render_connections(f: &mut Frame, app: &App, area: Rect) {
    let connections = app.connections.read().unwrap();

    let header_cells = ["主机", "网络", "链路", "上传", "下载"]
        .iter()
        .map(|h| Cell::from(*h).style(Style::default().fg(Color::Yellow)));
    let header = Row::new(header_cells).height(1).bottom_margin(1);

    let rows = connections.iter().map(|c| {
        let cells = vec![
            Cell::from(c.host.clone()),
            Cell::from(c.network.clone()),
            Cell::from(c.chains.clone()),
            Cell::from(format_bytes(c.upload)),
            Cell::from(format_bytes(c.download)),
        ];
        Row::new(cells).height(1)
    });

    let table = Table::new(
        rows,
        [
            Constraint::Percentage(30),
            Constraint::Percentage(10),
            Constraint::Percentage(30),
            Constraint::Percentage(15),
            Constraint::Percentage(15),
        ],
    )
    .header(header)
    .block(
        Block::default()
            .borders(Borders::ALL)
            .title(format!("活动连接 ({} 个)", connections.len())),
    );

    f.render_widget(table, area);
}

fn render_logs(f: &mut Frame, app: &mut App, area: Rect) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(3), Constraint::Min(0)])
        .margin(1)
        .split(area);

    // Header
    let header_text = format!(
        "过滤: {} | c:清空 a:全部 e:错误 w:警告 i:信息",
        app.log_level_filter
    );
    let header = Paragraph::new(header_text).block(Block::default().borders(Borders::ALL));
    f.render_widget(header, chunks[0]);

    // Logs
    let logs = app.logs.read().unwrap();
    let filtered_logs: Vec<&LogEntry> = logs
        .iter()
        .filter(|log| {
            app.log_level_filter == "ALL"
                || log.level.to_uppercase().contains(&app.log_level_filter)
        })
        .collect();

    let items: Vec<ListItem> = filtered_logs
        .iter()
        .map(|log| {
            let level_color = match log.level.to_uppercase().as_str() {
                "ERROR" => Color::Red,
                "WARNING" | "WARN" => Color::Yellow,
                "INFO" => Color::Green,
                _ => Color::Gray,
            };

            let line = Line::from(vec![
                Span::styled(
                    format!("{:8}", log.time),
                    Style::default().fg(Color::DarkGray),
                ),
                Span::styled(
                    format!("{:8}", log.level),
                    Style::default().fg(level_color),
                ),
                Span::styled(&log.message, Style::default().fg(Color::White)),
            ]);

            ListItem::new(line)
        })
        .collect();

    let list = List::new(items).block(
        Block::default()
            .borders(Borders::ALL)
            .title(format!("日志 ({}/{})", filtered_logs.len(), logs.len())),
    );

    f.render_widget(list, chunks[1]);
}

fn render_settings(f: &mut Frame, app: &App, area: Rect) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(10),
            Constraint::Length(6),
            Constraint::Min(0),
        ])
        .margin(1)
        .split(area);

    // Config settings
    let config_text = vec![
        Line::from(""),
        Line::from(vec![
            Span::raw("配置路径: "),
            Span::styled(&app.app_state.config_path, Style::default().fg(Color::Cyan)),
        ]),
        Line::from(vec![
            Span::raw("Clash 路径: "),
            Span::styled(&app.app_state.clash_path, Style::default().fg(Color::Cyan)),
        ]),
        Line::from(vec![
            Span::raw("API 端口: "),
            Span::styled(&app.app_state.api_port, Style::default().fg(Color::Cyan)),
        ]),
        Line::from(""),
        Line::from("快捷键:"),
        Line::from("  c - 编辑配置路径"),
        Line::from("  p - 编辑 Clash 路径"),
        Line::from("  r - 重新加载配置"),
    ];

    let config_block = Paragraph::new(config_text)
        .block(Block::default().borders(Borders::ALL).title("配置"));
    f.render_widget(config_block, chunks[0]);

    // Subscribe settings
    let subscribe_status = app.subscribe_status.read().unwrap().clone();
    let subscribe_text = vec![
        Line::from(""),
        Line::from(vec![
            Span::raw("订阅 URL: "),
            Span::styled(&app.app_state.subscribe_url, Style::default().fg(Color::Yellow)),
        ]),
        Line::from(vec![
            Span::raw("状态: "),
            Span::styled(&subscribe_status, Style::default().fg(Color::Green)),
        ]),
        Line::from(""),
        Line::from("  u - 编辑订阅 URL | i - 导入订阅"),
    ];

    let subscribe_block = Paragraph::new(subscribe_text)
        .block(Block::default().borders(Borders::ALL).title("订阅管理"));
    f.render_widget(subscribe_block, chunks[1]);

    // Mihomo update
    let latest = app.latest_mihomo_version.read().unwrap().clone();
    let update_status = app.update_status.read().unwrap().clone();
    let update_text = vec![
        Line::from(""),
        Line::from(vec![
            Span::raw("当前版本: "),
            Span::styled(&app.current_mihomo_version, Style::default().fg(Color::Magenta)),
        ]),
        Line::from(vec![
            Span::raw("最新版本: "),
            Span::styled(&latest, Style::default().fg(Color::Cyan)),
        ]),
        Line::from(vec![
            Span::raw("状态: "),
            Span::styled(&update_status, Style::default().fg(Color::Yellow)),
        ]),
        Line::from(""),
        Line::from("  m - 检查更新"),
    ];

    let update_block = Paragraph::new(update_text)
        .block(Block::default().borders(Borders::ALL).title("Mihomo 更新"));
    f.render_widget(update_block, chunks[2]);
}

// =============================================================================
// MAIN
// =============================================================================

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Setup terminal
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, EnableMouseCapture)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    // Create app
    let mut app = App::new();

    // Main loop
    let tick_rate = Duration::from_millis(100);
    let mut last_tick = Instant::now();

    loop {
        terminal.draw(|f| ui(f, &mut app))?;

        let timeout = tick_rate
            .checked_sub(last_tick.elapsed())
            .unwrap_or_else(|| Duration::from_secs(0));

        if event::poll(timeout)? {
            if let Event::Key(key) = event::read()? {
                app.handle_key_event(key);
            }
        }

        if last_tick.elapsed() >= tick_rate {
            app.process_latency_results();
            last_tick = Instant::now();
        }

        if app.should_quit {
            break;
        }
    }

    // Cleanup
    app.stop_clash();
    app.save_state();

    // Restore terminal
    disable_raw_mode()?;
    execute!(
        terminal.backend_mut(),
        LeaveAlternateScreen,
        DisableMouseCapture
    )?;
    terminal.show_cursor()?;

    Ok(())
}
