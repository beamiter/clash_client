use eframe::{App, Frame, egui};
use egui::{Align, Color32, Layout, RichText, ScrollArea, Ui};
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::process::{Child, Command};
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use std::time::{Duration, Instant};
use tokio::runtime::Runtime;
use tokio::sync::{Semaphore, mpsc};

// --- 主题色常量 ---

mod theme {
    use egui::Color32;

    pub const GREEN: Color32 = Color32::from_rgb(76, 175, 80);
    pub const LIGHT_GREEN: Color32 = Color32::from_rgb(139, 195, 74);
    pub const RED: Color32 = Color32::from_rgb(244, 67, 54);
    pub const BLUE: Color32 = Color32::from_rgb(33, 150, 243);
    pub const ORANGE: Color32 = Color32::from_rgb(255, 152, 0);
    pub const YELLOW: Color32 = Color32::from_rgb(255, 193, 7);
    pub const GREY: Color32 = Color32::from_rgb(158, 158, 158);
    pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(230, 230, 230);
    pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(170, 170, 170);
    pub const CARD_BG: Color32 = Color32::from_rgb(35, 35, 40);
    pub const NAV_ACTIVE_BG: Color32 = Color32::from_rgb(50, 50, 60);
    pub const PURPLE: Color32 = Color32::from_rgb(156, 39, 176);
    pub const PINK: Color32 = Color32::from_rgb(233, 30, 99);
    pub const TEAL: Color32 = Color32::from_rgb(0, 150, 136);
    pub const BROWN: Color32 = Color32::from_rgb(121, 85, 72);
    pub const INDIGO: Color32 = Color32::from_rgb(63, 81, 181);
    pub const DARK_GREY: Color32 = Color32::from_rgb(96, 125, 139);
}

fn card_frame() -> egui::Frame {
    egui::Frame::NONE
        .fill(theme::CARD_BG)
        .corner_radius(8.0)
        .inner_margin(egui::Margin::same(12))
}

fn status_color(text: &str) -> Color32 {
    if text.contains("成功") || text.contains("已保存") || text.contains("已更新") || text.contains("已导入") {
        theme::GREEN
    } else if text.contains("失败") || text.contains("不能为空") {
        theme::RED
    } else {
        theme::BLUE
    }
}

// --- 模块划分 ---

mod models {
    use super::*;
    use serde::{Deserialize, Serialize};

    #[derive(Deserialize, Serialize, Debug, Default, Clone)]
    #[serde(rename_all = "kebab-case")]
    pub struct ClashFullConfig {
        #[serde(rename = "mixed-port")]
        pub mixed_port: Option<u16>,
        #[serde(rename = "external-controller")]
        pub external_controller: Option<String>,
        #[serde(default)]
        pub proxies: Vec<ProxyConfigEntry>,
    }

    #[derive(Debug, PartialEq, Clone, Copy)]
    pub enum CentralView {
        Overview,
        Proxies,
        Connections,
        Logs,
        Settings,
    }

    #[derive(Debug, PartialEq, Clone, Copy)]
    pub enum ProxySortBy {
        Name,
        Latency,
    }

    #[derive(Debug, Clone)]
    pub struct ProxyLatencyResult {
        pub proxy_name: String,
        pub latency_ms: Option<u32>,
        pub status_message: String,
    }

    #[derive(Deserialize, Serialize, Debug, Default, Clone)]
    #[serde(rename_all = "kebab-case")]
    pub struct ProxyDetail {
        pub name: String,
        #[serde(rename = "type")]
        pub proxy_type: String,
        pub server: String,
        pub port: u16,
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct ProxyConfigEntry {
        #[serde(flatten)]
        pub details: ProxyDetail,
        #[serde(skip)]
        pub latency_ms: Option<u32>,
        #[serde(skip)]
        pub latency_test_status: String,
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
    pub struct ClashApiGeneralConfig {
        pub mode: String,
    }

    #[derive(Deserialize, Debug, Clone)]
    pub struct ClashApiSelectorProxyInfo {
        pub now: Option<String>,
    }

    #[derive(Deserialize, Debug, Clone)]
    pub struct ClashApiDelayResponse {
        pub delay: Option<u32>,
        pub message: Option<String>,
    }

    #[derive(Debug, Clone)]
    pub struct AppDynamicClashInfo {
        pub mode: String,
        pub current_global_proxy_name: Option<String>,
        pub current_global_proxy_latency: String,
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
    pub struct NetworkStats {
        pub upload_speed: u64,
        pub download_speed: u64,
        pub total_upload: u64,
        pub total_download: u64,
        pub previous_upload: u64,
        pub previous_download: u64,
        pub last_update: Instant,
        pub api_connected: bool,
        pub active_connections: usize,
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
    pub struct ConnectionInfo {
        pub host: String,
        pub network: String,
        pub rule: String,
        pub chains: String,
        pub upload: u64,
        pub download: u64,
    }

    #[derive(Debug, Clone)]
    pub struct LogEntry {
        pub time: String,
        pub level: String,
        pub message: String,
    }

    #[derive(Deserialize, Serialize, Debug, Clone)]
    #[serde(default)]
    pub struct AppState {
        pub config_path: String,
        pub clash_path: String,
        pub api_port: String,
        pub latency_test_url: String,
        pub latency_test_timeout_ms: u32,
        pub subscribe_url: String,
        pub ui_scale: f32,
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
                ui_scale: 1.2,
            }
        }
    }
}

use models::*;

// --- 全局运行时 ---
static TOKIO_RUNTIME: LazyLock<Runtime> =
    LazyLock::new(|| Runtime::new().expect("Failed to create Tokio runtime"));

// --- 工具函数 ---
fn extract_port_from_controller_string(controller_addr: &str) -> Option<String> {
    if let Some(port_str) = controller_addr.split(':').last() {
        if !port_str.is_empty() && port_str.chars().all(char::is_numeric) {
            return Some(port_str.to_string());
        }
    }
    None
}

fn base64_decode(input: &str) -> Result<String, String> {
    let input = input.replace('-', "+").replace('_', "/");
    let padded = match input.len() % 4 {
        2 => format!("{}==", input),
        3 => format!("{}=", input),
        _ => input,
    };

    let mut bytes = Vec::new();
    for chunk in padded.as_bytes().chunks(4) {
        if chunk.len() < 4 {
            break;
        }
        let vals: Result<Vec<u8>, _> = chunk.iter().map(|&c| b64_val(c)).collect();
        let vals = vals?;
        bytes.push((vals[0] << 2) | (vals[1] >> 4));
        if chunk[2] != b'=' {
            bytes.push((vals[1] << 4) | (vals[2] >> 2));
        }
        if chunk[3] != b'=' {
            bytes.push((vals[2] << 6) | vals[3]);
        }
    }
    String::from_utf8(bytes).map_err(|_| "非 UTF-8".to_string())
}

fn b64_val(c: u8) -> Result<u8, String> {
    match c {
        b'A'..=b'Z' => Ok(c - b'A'),
        b'a'..=b'z' => Ok(c - b'a' + 26),
        b'0'..=b'9' => Ok(c - b'0' + 52),
        b'+' => Ok(62),
        b'/' => Ok(63),
        b'=' => Ok(0),
        _ => Err("无效 base64 字符".to_string()),
    }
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

fn latency_color(latency_ms: Option<u32>) -> Color32 {
    match latency_ms {
        Some(ms) if ms < 100 => theme::GREEN,
        Some(ms) if ms < 200 => theme::LIGHT_GREEN,
        Some(ms) if ms < 500 => theme::YELLOW,
        Some(ms) if ms < 1000 => theme::ORANGE,
        Some(_) => theme::RED,
        None => theme::GREY,
    }
}

fn proxy_type_color(proxy_type: &str) -> Color32 {
    match proxy_type.to_lowercase().as_str() {
        "ss" | "shadowsocks" => theme::BLUE,
        "vmess" => theme::PURPLE,
        "trojan" => theme::PINK,
        "ssr" => theme::TEAL,
        "http" | "https" => theme::BROWN,
        "vless" => theme::INDIGO,
        _ => theme::DARK_GREY,
    }
}

// --- 核心应用逻辑 ---

struct ClashApp {
    app_state: AppState,
    is_running: bool,
    clash_process: Option<Child>,

    config_content: String,
    config_editor_status: String,

    stats: Arc<RwLock<NetworkStats>>,
    dynamic_clash_info: Arc<RwLock<AppDynamicClashInfo>>,
    all_proxies_for_ui: Arc<RwLock<Vec<ProxyConfigEntry>>>,
    connections: Arc<RwLock<Vec<ConnectionInfo>>>,
    logs: Arc<RwLock<VecDeque<LogEntry>>>,

    api_port_for_monitor: Arc<RwLock<String>>,
    shared_http_client: reqwest::Client,
    is_testing_all_proxies: Arc<Mutex<bool>>,

    all_proxies_test_status: String,
    proxy_sort_by: ProxySortBy,
    current_central_view: CentralView,
    proxy_search_query: String,

    latency_result_receiver: mpsc::Receiver<ProxyLatencyResult>,
    latency_result_sender: mpsc::Sender<ProxyLatencyResult>,

    subscribe_status: Arc<RwLock<String>>,
    is_importing: Arc<Mutex<bool>>,

    current_mihomo_version: String,
    latest_mihomo_version: Arc<RwLock<String>>,
    update_status: Arc<RwLock<String>>,
    is_updating: Arc<Mutex<bool>>,

    log_level_filter: String,
}

impl ClashApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        Self::configure_fonts(&cc.egui_ctx);

        let app_state: AppState = if let Some(storage) = cc.storage {
            eframe::get_value(storage, eframe::APP_KEY).unwrap_or_default()
        } else {
            AppState::default()
        };

        cc.egui_ctx.set_pixels_per_point(app_state.ui_scale);

        let stats = Arc::new(RwLock::new(NetworkStats::default()));
        let dynamic_clash_info = Arc::new(RwLock::new(AppDynamicClashInfo::default()));
        let all_proxies_for_ui = Arc::new(RwLock::new(Vec::new()));
        let connections = Arc::new(RwLock::new(Vec::new()));
        let logs = Arc::new(RwLock::new(VecDeque::with_capacity(500)));
        let api_port_for_monitor = Arc::new(RwLock::new(app_state.api_port.clone()));

        let (tx, rx) = mpsc::channel(100);

        let shared_http_client = reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();

        let current_mihomo_version = detect_mihomo_version(&app_state.clash_path);

        let mut app = Self {
            app_state,
            is_running: false,
            clash_process: None,
            config_content: String::new(),
            config_editor_status: String::new(),
            stats: stats.clone(),
            dynamic_clash_info: dynamic_clash_info.clone(),
            all_proxies_for_ui: all_proxies_for_ui.clone(),
            connections: connections.clone(),
            logs: logs.clone(),
            api_port_for_monitor: api_port_for_monitor.clone(),
            shared_http_client,
            is_testing_all_proxies: Arc::new(Mutex::new(false)),
            all_proxies_test_status: "未开始".to_string(),
            proxy_sort_by: ProxySortBy::Name,
            current_central_view: CentralView::Overview,
            proxy_search_query: String::new(),
            latency_result_receiver: rx,
            latency_result_sender: tx,
            subscribe_status: Arc::new(RwLock::new(String::new())),
            is_importing: Arc::new(Mutex::new(false)),
            current_mihomo_version,
            latest_mihomo_version: Arc::new(RwLock::new(String::new())),
            update_status: Arc::new(RwLock::new(String::new())),
            is_updating: Arc::new(Mutex::new(false)),
            log_level_filter: "info".to_string(),
        };

        app.load_config_from_file();

        // 后台监控任务：流量 + 连接 + Clash 信息
        let monitor_port = api_port_for_monitor.clone();
        let monitor_stats = stats.clone();
        let monitor_info = dynamic_clash_info.clone();
        let monitor_conns = connections.clone();

        TOKIO_RUNTIME.spawn(async move {
            let client = reqwest::Client::builder()
                .timeout(Duration::from_secs(2))
                .build()
                .unwrap();

            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;

                let port = { monitor_port.read().unwrap().clone() };
                if port.is_empty() {
                    let mut s = monitor_stats.write().unwrap();
                    s.api_connected = false;
                    continue;
                }

                let base_url = format!("http://127.0.0.1:{}", port);
                tokio::join!(
                    Self::update_traffic(&client, &base_url, &monitor_stats, &monitor_conns),
                    Self::update_clash_info(&client, &base_url, &monitor_info),
                );
            }
        });

        // 后台日志任务
        let log_port = api_port_for_monitor.clone();
        let log_buf = logs;

        TOKIO_RUNTIME.spawn(async move {
            let client = reqwest::Client::builder()
                .timeout(Duration::from_secs(3))
                .build()
                .unwrap();

            loop {
                tokio::time::sleep(Duration::from_secs(2)).await;

                let port = { log_port.read().unwrap().clone() };
                if port.is_empty() {
                    continue;
                }

                let url = format!("http://127.0.0.1:{}/logs?level=info", port);
                // 使用短超时轮询而非长连接，简化实现
                if let Ok(resp) = client.get(&url).timeout(Duration::from_secs(2)).send().await {
                    if let Ok(text) = resp.text().await {
                        for line in text.lines() {
                            if let Ok(json) = serde_json::from_str::<serde_json::Value>(line) {
                                let level = json["type"]
                                    .as_str()
                                    .unwrap_or("info")
                                    .to_string();
                                let message = json["payload"]
                                    .as_str()
                                    .unwrap_or("")
                                    .to_string();
                                if !message.is_empty() {
                                    let mut buf = log_buf.write().unwrap();
                                    buf.push_back(LogEntry {
                                        time: chrono::Local::now()
                                            .format("%H:%M:%S")
                                            .to_string(),
                                        level,
                                        message,
                                    });
                                    while buf.len() > 500 {
                                        buf.pop_front();
                                    }
                                }
                            }
                        }
                    }
                }
            }
        });

        app
    }

    fn configure_fonts(ctx: &egui::Context) {
        let mut fonts = egui::FontDefinitions::default();
        let system_source = font_kit::source::SystemSource::new();

        let font_families = [
            "Noto Sans CJK SC",
            "WenQuanYi Micro Hei",
            "Microsoft YaHei",
            "PingFang SC",
            "SimHei",
            "Arial Unicode MS",
        ];

        for font_name in font_families {
            if let Ok(handle) = system_source.select_best_match(
                &[font_kit::family_name::FamilyName::Title(
                    font_name.to_string(),
                )],
                &font_kit::properties::Properties::new(),
            ) {
                if let Ok(font) = handle.load() {
                    if let Some(font_data) = font.copy_font_data() {
                        fonts.font_data.insert(
                            "my_font".to_owned(),
                            egui::FontData::from_owned(font_data.to_vec()).into(),
                        );
                        fonts
                            .families
                            .entry(egui::FontFamily::Proportional)
                            .or_default()
                            .insert(0, "my_font".to_owned());
                        fonts
                            .families
                            .entry(egui::FontFamily::Monospace)
                            .or_default()
                            .insert(0, "my_font".to_owned());
                        break;
                    }
                }
            }
        }
        ctx.set_fonts(fonts);
    }

    async fn update_traffic(
        client: &reqwest::Client,
        base_url: &str,
        stats: &Arc<RwLock<NetworkStats>>,
        conns: &Arc<RwLock<Vec<ConnectionInfo>>>,
    ) {
        let url = format!("{}/connections", base_url);
        match client.get(&url).send().await {
            Ok(resp) if resp.status().is_success() => {
                if let Ok(data) = resp.json::<serde_json::Value>().await {
                    let mut up = 0u64;
                    let mut down = 0u64;
                    let mut conn_list = Vec::new();

                    if let Some(conn_arr) = data["connections"].as_array() {
                        for c in conn_arr {
                            let cu = c["upload"].as_u64().unwrap_or(0);
                            let cd = c["download"].as_u64().unwrap_or(0);
                            up += cu;
                            down += cd;

                            let meta = &c["metadata"];
                            let host = meta["host"]
                                .as_str()
                                .filter(|s| !s.is_empty())
                                .or_else(|| meta["destinationIP"].as_str())
                                .unwrap_or("-")
                                .to_string();
                            let network = meta["network"]
                                .as_str()
                                .unwrap_or("TCP")
                                .to_uppercase();
                            let rule = c["rule"].as_str().unwrap_or("-").to_string();
                            let chains: Vec<&str> = c["chains"]
                                .as_array()
                                .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
                                .unwrap_or_default();
                            let chains_str = if chains.is_empty() {
                                "DIRECT".to_string()
                            } else {
                                chains.join(" > ")
                            };

                            conn_list.push(ConnectionInfo {
                                host,
                                network,
                                rule,
                                chains: chains_str,
                                upload: cu,
                                download: cd,
                            });
                        }
                    }

                    let mut s = stats.write().unwrap();
                    s.api_connected = true;
                    s.total_upload = up;
                    s.total_download = down;
                    s.active_connections = conn_list.len();
                    let now = Instant::now();
                    let elapsed = now.duration_since(s.last_update).as_secs_f64();
                    if elapsed >= 0.1 {
                        s.upload_speed =
                            ((up.saturating_sub(s.previous_upload)) as f64 / elapsed) as u64;
                        s.download_speed =
                            ((down.saturating_sub(s.previous_download)) as f64 / elapsed) as u64;
                        s.previous_upload = up;
                        s.previous_download = down;
                        s.last_update = now;
                    }
                    drop(s);

                    *conns.write().unwrap() = conn_list;
                }
            }
            _ => {
                let mut s = stats.write().unwrap();
                s.api_connected = false;
                s.upload_speed = 0;
                s.download_speed = 0;
            }
        }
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

    fn load_config_from_file(&mut self) {
        match fs::read_to_string(&self.app_state.config_path) {
            Ok(content) => {
                self.config_content = content;
                match serde_yaml::from_str::<ClashFullConfig>(&self.config_content) {
                    Ok(parsed) => {
                        self.config_editor_status =
                            format!("加载成功 ({})", chrono::Local::now().format("%H:%M:%S"));

                        {
                            let mut list = self.all_proxies_for_ui.write().unwrap();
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
                        self.sort_proxies_for_ui();
                    }
                    Err(e) => self.config_editor_status = format!("解析失败: {}", e),
                }
            }
            Err(e) => self.config_editor_status = format!("读取失败: {}", e),
        }
    }

    fn save_config_to_file(&mut self) {
        if let Err(e) = fs::write(&self.app_state.config_path, &self.config_content) {
            self.config_editor_status = format!("保存失败: {}", e);
        } else {
            self.config_editor_status =
                format!("已保存 ({})", chrono::Local::now().format("%H:%M:%S"));
            self.load_config_from_file();
        }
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

        let client = self.shared_http_client.clone();
        let config_path = self.app_state.config_path.clone();
        let status = self.subscribe_status.clone();
        let is_importing = self.is_importing.clone();

        TOKIO_RUNTIME.spawn(async move {
            let result = async {
                let resp = client
                    .get(&url)
                    .header("User-Agent", "clash")
                    .send()
                    .await
                    .map_err(|e| format!("请求失败: {}", e))?;

                if !resp.status().is_success() {
                    return Err(format!("HTTP {}", resp.status()));
                }

                let body = resp
                    .text()
                    .await
                    .map_err(|e| format!("读取响应失败: {}", e))?;

                let content = if let Ok(decoded) = base64_decode(&body.trim()) {
                    if decoded.is_empty() || !decoded.is_ascii() {
                        body
                    } else {
                        decoded
                    }
                } else {
                    body
                };

                serde_yaml::from_str::<serde_yaml::Value>(&content)
                    .map_err(|e| format!("无效的配置格式: {}", e))?;

                fs::write(&config_path, &content)
                    .map_err(|e| format!("写入文件失败: {}", e))?;

                Ok::<_, String>(())
            }
            .await;

            let msg = match result {
                Ok(()) => format!(
                    "导入成功 ({})",
                    chrono::Local::now().format("%H:%M:%S")
                ),
                Err(e) => format!("导入失败: {}", e),
            };

            *status.write().unwrap() = msg;
            *is_importing.lock().unwrap() = false;
        });
    }

    fn check_import_complete(&mut self) {
        let status = self.subscribe_status.read().unwrap().clone();
        if status.contains("导入成功") {
            *self.subscribe_status.write().unwrap() =
                format!("已导入并重载 ({})", chrono::Local::now().format("%H:%M:%S"));
            self.load_config_from_file();
        }
    }

    fn test_all_proxies(&mut self) {
        let mut is_testing = self.is_testing_all_proxies.lock().unwrap();
        if *is_testing {
            return;
        }
        *is_testing = true;
        self.all_proxies_test_status = "准备测试...".to_string();

        let proxies: Vec<ProxyDetail> = self
            .all_proxies_for_ui
            .read()
            .unwrap()
            .iter()
            .map(|p| p.details.clone())
            .collect();

        if proxies.is_empty() {
            self.all_proxies_test_status = "列表为空".to_string();
            *is_testing = false;
            return;
        }

        {
            let mut list = self.all_proxies_for_ui.write().unwrap();
            for p in list.iter_mut() {
                p.latency_test_status = "待测试...".to_string();
                p.latency_ms = None;
            }
        }

        let api_port: Arc<str> = self.app_state.api_port.clone().into();
        let test_url: Arc<str> = self.app_state.latency_test_url.clone().into();
        let timeout = self.app_state.latency_test_timeout_ms;
        let tx = self.latency_result_sender.clone();

        let semaphore = Arc::new(Semaphore::new(50));

        TOKIO_RUNTIME.spawn(async move {
            let client = reqwest::Client::builder()
                .timeout(Duration::from_millis(timeout as u64 + 1000))
                .build()
                .unwrap();

            for proxy in proxies {
                let p_name = proxy.name.clone();
                let port = api_port.clone();
                let t_url = test_url.clone();
                let tx_inner = tx.clone();
                let client_inner = client.clone();
                let sem_clone = semaphore.clone();

                tokio::spawn(async move {
                    let _permit = sem_clone.acquire().await.unwrap();

                    let url_name = urlencoding::encode(&p_name);
                    let url_test = urlencoding::encode(&t_url);
                    let req_url = format!(
                        "http://127.0.0.1:{}/proxies/{}/delay?timeout={}&url={}",
                        port, url_name, timeout, url_test
                    );

                    let (latency, status) = match client_inner.get(&req_url).send().await {
                        Ok(resp) => {
                            if resp.status().is_success() {
                                if let Ok(json) = resp.json::<ClashApiDelayResponse>().await {
                                    if let Some(d) = json.delay {
                                        (Some(d), format!("{} ms", d))
                                    } else {
                                        (None, json.message.unwrap_or_else(|| "超时".into()))
                                    }
                                } else {
                                    (None, "解析错误".into())
                                }
                            } else {
                                (None, "请求失败".into())
                            }
                        }
                        Err(_) => (None, "连接失败".into()),
                    };

                    let _ = tx_inner
                        .send(ProxyLatencyResult {
                            proxy_name: p_name,
                            latency_ms: latency,
                            status_message: status,
                        })
                        .await;
                });
            }
        });
    }

    fn sort_proxies_for_ui(&mut self) {
        let mut list = self.all_proxies_for_ui.write().unwrap();
        match self.proxy_sort_by {
            ProxySortBy::Name => list.sort_by(|a, b| a.details.name.cmp(&b.details.name)),
            ProxySortBy::Latency => list.sort_by(|a, b| match (a.latency_ms, b.latency_ms) {
                (Some(x), Some(y)) => x.cmp(&y),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => a.details.name.cmp(&b.details.name),
            }),
        }
    }

    fn process_latency_results(&mut self) {
        let max_per_frame = 20;
        let mut results = Vec::new();
        let mut channel_closed = false;

        while results.len() < max_per_frame {
            match self.latency_result_receiver.try_recv() {
                Ok(res) => results.push(res),
                Err(mpsc::error::TryRecvError::Empty) => break,
                Err(_) => {
                    channel_closed = true;
                    break;
                }
            }
        }

        if channel_closed {
            *self.is_testing_all_proxies.lock().unwrap() = false;
        }

        let mut need_sort = false;
        if !results.is_empty() {
            let mut list = self.all_proxies_for_ui.write().unwrap();
            for res in results {
                if let Some(p) = list.iter_mut().find(|p| p.details.name == res.proxy_name) {
                    p.latency_ms = res.latency_ms;
                    p.latency_test_status = res.status_message;
                    need_sort = self.proxy_sort_by == ProxySortBy::Latency;
                }
            }
        }

        if need_sort {
            self.sort_proxies_for_ui();
        }

        let is_testing = *self.is_testing_all_proxies.lock().unwrap();
        if is_testing {
            let list = self.all_proxies_for_ui.read().unwrap();
            let all_done = list.iter().all(|p| {
                p.latency_test_status != "待测试..." && p.latency_test_status != "准备测试..."
            });
            if all_done {
                drop(list);
                *self.is_testing_all_proxies.lock().unwrap() = false;
                self.all_proxies_test_status = "测试完成".to_string();
                if self.proxy_sort_by == ProxySortBy::Latency {
                    self.sort_proxies_for_ui();
                }
            } else {
                self.all_proxies_test_status = "正在测试...".to_string();
            }
        }
    }

    // ==================== UI 渲染 ====================

    fn render_sidebar(&mut self, _ctx: &egui::Context, ui: &mut Ui) {
        use humansize::{BINARY, format_size};

        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.heading(RichText::new("Mihomo").color(theme::TEXT_PRIMARY));
        });
        ui.add_space(8.0);

        // 导航项
        let nav_items = [
            (CentralView::Overview, "  概览"),
            (CentralView::Proxies, "  代理"),
            (CentralView::Connections, "  连接"),
            (CentralView::Logs, "  日志"),
            (CentralView::Settings, "  设置"),
        ];

        for (view, label) in nav_items {
            let is_active = self.current_central_view == view;
            let text = if is_active {
                RichText::new(label).color(Color32::WHITE).strong()
            } else {
                RichText::new(label).color(theme::TEXT_SECONDARY)
            };

            let btn = egui::Button::new(text)
                .fill(if is_active {
                    theme::NAV_ACTIVE_BG
                } else {
                    Color32::TRANSPARENT
                })
                .corner_radius(6.0)
                .min_size(egui::vec2(ui.available_width(), 28.0));

            if ui.add(btn).clicked() {
                self.current_central_view = view;
            }
        }

        // 底部区域：流量 + 启动/停止
        ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
            ui.add_space(4.0);

            // 启动/停止按钮
            let (btn_text, btn_color) = if self.is_running {
                ("  停止", theme::RED)
            } else {
                ("  启动", theme::GREEN)
            };
            let btn = egui::Button::new(RichText::new(btn_text).color(Color32::WHITE))
                .fill(btn_color)
                .corner_radius(6.0)
                .min_size(egui::vec2(ui.available_width(), 32.0));
            if ui.add(btn).clicked() {
                if self.is_running {
                    self.stop_clash();
                } else {
                    self.start_clash();
                }
            }

            ui.add_space(4.0);
            ui.separator();
            ui.add_space(2.0);

            // 流量信息
            let (api_connected, up_speed, down_speed) = {
                let stats = self.stats.read().unwrap();
                (stats.api_connected, stats.upload_speed, stats.download_speed)
            };

            if api_connected {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("⬇").color(theme::BLUE).small());
                    ui.label(
                        RichText::new(format!("{}/s", format_size(down_speed, BINARY)))
                            .color(theme::TEXT_SECONDARY)
                            .small(),
                    );
                    ui.label(RichText::new("⬆").color(theme::GREEN).small());
                    ui.label(
                        RichText::new(format!("{}/s", format_size(up_speed, BINARY)))
                            .color(theme::TEXT_SECONDARY)
                            .small(),
                    );
                });
            } else {
                ui.label(
                    RichText::new("  未连接").color(theme::GREY).small(),
                );
            }

            ui.add_space(2.0);

            // 状态指示
            ui.horizontal(|ui| {
                let dot = if self.is_running { "●" } else { "○" };
                let color = if self.is_running { theme::GREEN } else { theme::GREY };
                ui.label(RichText::new(dot).color(color).small());
                let info = self.dynamic_clash_info.read().unwrap();
                ui.label(
                    RichText::new(&info.mode).color(theme::TEXT_SECONDARY).small(),
                );
            });
        });
    }

    fn render_overview(&mut self, ui: &mut Ui) {
        use humansize::{BINARY, format_size};

        ScrollArea::vertical().show(ui, |ui| {
            // 顶部状态卡片行
            ui.horizontal(|ui| {
                let card_width = (ui.available_width() - 16.0) / 3.0;

                // 状态卡片
                card_frame()
                    .show(ui, |ui| {
                        ui.set_min_width(card_width);
                        ui.label(RichText::new("运行状态").color(theme::TEXT_SECONDARY).small());
                        ui.add_space(4.0);
                        if self.is_running {
                            ui.label(RichText::new("运行中").color(theme::GREEN).strong().size(16.0));
                        } else {
                            ui.label(RichText::new("已停止").color(theme::GREY).strong().size(16.0));
                        }
                    });

                ui.add_space(8.0);

                // 模式卡片
                card_frame()
                    .show(ui, |ui| {
                        ui.set_min_width(card_width);
                        ui.label(RichText::new("代理模式").color(theme::TEXT_SECONDARY).small());
                        ui.add_space(4.0);
                        let info = self.dynamic_clash_info.read().unwrap();
                        ui.label(
                            RichText::new(&info.mode)
                                .color(theme::BLUE)
                                .strong()
                                .size(16.0),
                        );
                    });

                ui.add_space(8.0);

                // 内核版本卡片
                card_frame()
                    .show(ui, |ui| {
                        ui.set_min_width(card_width);
                        ui.label(RichText::new("内核版本").color(theme::TEXT_SECONDARY).small());
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(&self.current_mihomo_version)
                                .color(theme::TEXT_PRIMARY)
                                .strong()
                                .size(16.0),
                        );
                    });
            });

            ui.add_space(8.0);

            // 当前代理卡片
            card_frame().show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(RichText::new("当前代理").color(theme::TEXT_SECONDARY).small());
                ui.add_space(4.0);

                let info = self.dynamic_clash_info.read().unwrap();
                let proxy_name = info
                    .current_global_proxy_name
                    .as_deref()
                    .unwrap_or("无");

                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(proxy_name)
                            .color(theme::GREEN)
                            .strong()
                            .size(15.0),
                    );
                    ui.add_space(16.0);
                    ui.label(
                        RichText::new(format!("延迟: {}", info.current_global_proxy_latency))
                            .color(theme::TEXT_SECONDARY),
                    );
                });
            });

            ui.add_space(8.0);

            // 网络流量卡片
            card_frame().show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(RichText::new("网络流量").color(theme::TEXT_SECONDARY).small());
                ui.add_space(4.0);

                let stats = self.stats.read().unwrap();
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("⬆").color(theme::GREEN));
                            ui.label(
                                RichText::new(format!("{}/s", format_size(stats.upload_speed, BINARY)))
                                    .color(theme::TEXT_PRIMARY)
                                    .size(15.0),
                            );
                        });
                        ui.label(
                            RichText::new(format!("总计: {}", format_size(stats.total_upload, BINARY)))
                                .color(theme::TEXT_SECONDARY)
                                .small(),
                        );
                    });

                    ui.add_space(40.0);

                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("⬇").color(theme::BLUE));
                            ui.label(
                                RichText::new(format!(
                                    "{}/s",
                                    format_size(stats.download_speed, BINARY)
                                ))
                                .color(theme::TEXT_PRIMARY)
                                .size(15.0),
                            );
                        });
                        ui.label(
                            RichText::new(format!(
                                "总计: {}",
                                format_size(stats.total_download, BINARY)
                            ))
                            .color(theme::TEXT_SECONDARY)
                            .small(),
                        );
                    });

                    ui.add_space(40.0);

                    ui.vertical(|ui| {
                        ui.label(RichText::new("活跃连接").color(theme::TEXT_SECONDARY).small());
                        ui.label(
                            RichText::new(format!("{}", stats.active_connections))
                                .color(theme::TEXT_PRIMARY)
                                .size(15.0),
                        );
                    });
                });
            });

            ui.add_space(8.0);

            // 订阅管理卡片
            card_frame().show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(RichText::new("订阅管理").color(theme::TEXT_SECONDARY).small());
                ui.add_space(4.0);

                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.app_state.subscribe_url)
                            .hint_text("输入订阅链接...")
                            .desired_width(ui.available_width() - 70.0),
                    );
                    let importing = *self.is_importing.lock().unwrap();
                    if ui
                        .add_enabled(!importing, egui::Button::new("导入"))
                        .clicked()
                    {
                        self.import_from_url();
                    }
                });

                let sub_status = self.subscribe_status.read().unwrap().clone();
                if !sub_status.is_empty() {
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new(&sub_status)
                            .small()
                            .color(status_color(&sub_status)),
                    );
                }
            });
        });
    }

    fn render_proxy_list(&mut self, ui: &mut Ui) {
        // 顶部工具栏
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.proxy_search_query)
                    .hint_text("搜索节点...")
                    .desired_width(200.0),
            );

            ui.add_space(8.0);
            ui.label(RichText::new("排序:").color(theme::TEXT_SECONDARY));
            if ui
                .selectable_value(&mut self.proxy_sort_by, ProxySortBy::Name, "名称")
                .changed()
            {
                self.sort_proxies_for_ui();
            }
            if ui
                .selectable_value(&mut self.proxy_sort_by, ProxySortBy::Latency, "延迟")
                .changed()
            {
                self.sort_proxies_for_ui();
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let testing = *self.is_testing_all_proxies.lock().unwrap();
                if testing {
                    let list = self.all_proxies_for_ui.read().unwrap();
                    let total = list.len();
                    let done = list
                        .iter()
                        .filter(|p| {
                            p.latency_test_status != "待测试..."
                                && p.latency_test_status != "准备测试..."
                        })
                        .count();
                    drop(list);
                    let fraction = if total > 0 {
                        done as f32 / total as f32
                    } else {
                        0.0
                    };
                    ui.add(
                        egui::ProgressBar::new(fraction)
                            .text(format!("{}/{}", done, total))
                            .desired_width(100.0),
                    );
                } else {
                    if ui.button("测试全部").clicked() {
                        self.test_all_proxies();
                    }
                    ui.label(
                        RichText::new(&self.all_proxies_test_status)
                            .small()
                            .color(theme::TEXT_SECONDARY),
                    );
                }
            });
        });

        ui.add_space(4.0);

        // 节点网格卡片
        let proxies = self.all_proxies_for_ui.read().unwrap();
        let global_name = self
            .dynamic_clash_info
            .read()
            .unwrap()
            .current_global_proxy_name
            .clone();

        let search = self.proxy_search_query.to_lowercase();
        let filtered: Vec<&ProxyConfigEntry> = proxies
            .iter()
            .filter(|p| {
                search.is_empty()
                    || p.details.name.to_lowercase().contains(&search)
                    || p.details.server.to_lowercase().contains(&search)
            })
            .collect();

        // 节点总数
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!("共 {} 个节点", filtered.len()))
                    .small()
                    .color(theme::TEXT_SECONDARY),
            );
            if !search.is_empty() {
                ui.label(
                    RichText::new(format!("(筛选自 {})", proxies.len()))
                        .small()
                        .color(theme::TEXT_SECONDARY),
                );
            }
        });

        ui.add_space(2.0);
        ui.separator();
        ui.add_space(2.0);

        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show_rows(ui, 38.0, filtered.len(), |ui, range| {
                for (i, entry) in filtered[range.clone()].iter().enumerate() {
                    let row_idx = range.start + i;
                    let is_active = Some(&entry.details.name) == global_name.as_ref();

                    let bg = if is_active {
                        Color32::from_rgba_premultiplied(76, 175, 80, 20)
                    } else if row_idx % 2 == 1 {
                        Color32::from_rgba_premultiplied(255, 255, 255, 6)
                    } else {
                        Color32::TRANSPARENT
                    };

                    egui::Frame::NONE
                        .fill(bg)
                        .corner_radius(4.0)
                        .inner_margin(egui::Margin::symmetric(8, 6))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                // 活跃指示竖线
                                if is_active {
                                    let (rect, _) = ui.allocate_exact_size(
                                        egui::vec2(3.0, 18.0),
                                        egui::Sense::hover(),
                                    );
                                    ui.painter().rect_filled(
                                        rect,
                                        1.5,
                                        theme::GREEN,
                                    );
                                    ui.add_space(4.0);
                                }

                                // 节点名称
                                let name_color = if is_active {
                                    theme::GREEN
                                } else {
                                    theme::TEXT_PRIMARY
                                };
                                ui.label(
                                    RichText::new(&entry.details.name)
                                        .color(name_color)
                                        .strong(),
                                );

                                // 类型药丸标签
                                let type_color = proxy_type_color(&entry.details.proxy_type);
                                let type_bg = Color32::from_rgba_premultiplied(
                                    type_color.r(),
                                    type_color.g(),
                                    type_color.b(),
                                    30,
                                );
                                egui::Frame::NONE
                                    .fill(type_bg)
                                    .corner_radius(10.0)
                                    .inner_margin(egui::Margin::symmetric(6, 1))
                                    .show(ui, |ui| {
                                        ui.label(
                                            RichText::new(
                                                entry.details.proxy_type.to_uppercase(),
                                            )
                                            .small()
                                            .color(type_color),
                                        );
                                    });

                                // 服务器地址
                                ui.label(
                                    RichText::new(format!(
                                        "{}:{}",
                                        entry.details.server, entry.details.port
                                    ))
                                    .small()
                                    .color(theme::TEXT_SECONDARY),
                                );

                                // 右侧：延迟条 + 延迟文字 + Set
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if !is_active && ui.small_button("Set").clicked() {
                                        self.set_proxy_global(entry.details.name.clone());
                                    }

                                    let lat_color = latency_color(entry.latency_ms);

                                    // 延迟文字
                                    ui.label(
                                        RichText::new(&entry.latency_test_status)
                                            .color(lat_color),
                                    );

                                    // 延迟色点
                                    if entry.latency_ms.is_some() {
                                        let (rect, _) = ui.allocate_exact_size(
                                            egui::vec2(8.0, 8.0),
                                            egui::Sense::hover(),
                                        );
                                        ui.painter().circle_filled(
                                            rect.center(),
                                            4.0,
                                            lat_color,
                                        );
                                    }
                                });
                            });
                        });
                }
            });
    }

    fn render_connections(&self, ui: &mut Ui) {
        use humansize::{BINARY, format_size};

        let stats = self.stats.read().unwrap();
        let conns = self.connections.read().unwrap();

        // 头部统计
        ui.horizontal(|ui| {
            card_frame().show(ui, |ui| {
                ui.label(RichText::new(format!("活跃连接: {}", stats.active_connections))
                    .color(theme::TEXT_PRIMARY)
                    .strong());
            });
            ui.add_space(8.0);
            card_frame().show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("⬆").color(theme::GREEN));
                    ui.label(
                        RichText::new(format_size(stats.total_upload, BINARY))
                            .color(theme::TEXT_PRIMARY),
                    );
                    ui.add_space(12.0);
                    ui.label(RichText::new("⬇").color(theme::BLUE));
                    ui.label(
                        RichText::new(format_size(stats.total_download, BINARY))
                            .color(theme::TEXT_PRIMARY),
                    );
                });
            });
        });

        drop(stats);

        ui.add_space(8.0);

        // 表头
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            let w = ui.available_width();
            ui.allocate_ui_with_layout(
                egui::vec2(w * 0.30, 20.0),
                Layout::left_to_right(Align::Center),
                |ui| ui.label(RichText::new("主机").color(theme::TEXT_SECONDARY).small()),
            );
            ui.allocate_ui_with_layout(
                egui::vec2(w * 0.15, 20.0),
                Layout::left_to_right(Align::Center),
                |ui| ui.label(RichText::new("网络").color(theme::TEXT_SECONDARY).small()),
            );
            ui.allocate_ui_with_layout(
                egui::vec2(w * 0.20, 20.0),
                Layout::left_to_right(Align::Center),
                |ui| ui.label(RichText::new("规则").color(theme::TEXT_SECONDARY).small()),
            );
            ui.allocate_ui_with_layout(
                egui::vec2(w * 0.20, 20.0),
                Layout::left_to_right(Align::Center),
                |ui| ui.label(RichText::new("代理链").color(theme::TEXT_SECONDARY).small()),
            );
            ui.allocate_ui_with_layout(
                egui::vec2(w * 0.15, 20.0),
                Layout::left_to_right(Align::Center),
                |ui| ui.label(RichText::new("流量").color(theme::TEXT_SECONDARY).small()),
            );
        });

        ui.separator();

        // 连接列表
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show_rows(ui, 22.0, conns.len(), |ui, range| {
                let w = ui.available_width();
                for (i, conn) in conns[range.clone()].iter().enumerate() {
                    let row_idx = range.start + i;
                    let bg = if row_idx % 2 == 0 {
                        Color32::TRANSPARENT
                    } else {
                        Color32::from_rgba_premultiplied(255, 255, 255, 4)
                    };
                    egui::Frame::NONE
                        .fill(bg)
                        .inner_margin(egui::Margin::symmetric(0, 1))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 0.0;
                                ui.allocate_ui_with_layout(
                                    egui::vec2(w * 0.30, 20.0),
                                    Layout::left_to_right(Align::Center),
                                    |ui| {
                                        ui.label(
                                            RichText::new(&conn.host)
                                                .small()
                                                .color(theme::TEXT_PRIMARY),
                                        );
                                    },
                                );
                                ui.allocate_ui_with_layout(
                                    egui::vec2(w * 0.15, 20.0),
                                    Layout::left_to_right(Align::Center),
                                    |ui| {
                                        ui.label(
                                            RichText::new(&conn.network)
                                                .small()
                                                .color(theme::TEXT_SECONDARY),
                                        );
                                    },
                                );
                                ui.allocate_ui_with_layout(
                                    egui::vec2(w * 0.20, 20.0),
                                    Layout::left_to_right(Align::Center),
                                    |ui| {
                                        ui.label(
                                            RichText::new(&conn.rule)
                                                .small()
                                                .color(theme::YELLOW),
                                        );
                                    },
                                );
                                ui.allocate_ui_with_layout(
                                    egui::vec2(w * 0.20, 20.0),
                                    Layout::left_to_right(Align::Center),
                                    |ui| {
                                        ui.label(
                                            RichText::new(&conn.chains)
                                                .small()
                                                .color(theme::TEXT_SECONDARY),
                                        );
                                    },
                                );
                                ui.allocate_ui_with_layout(
                                    egui::vec2(w * 0.15, 20.0),
                                    Layout::left_to_right(Align::Center),
                                    |ui| {
                                        ui.label(
                                            RichText::new(format!(
                                                "↑{} ↓{}",
                                                format_size(conn.upload, BINARY),
                                                format_size(conn.download, BINARY)
                                            ))
                                            .small()
                                            .color(theme::TEXT_SECONDARY),
                                        );
                                    },
                                );
                            });
                        });
                }
            });
    }

    fn render_logs(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("级别:").color(theme::TEXT_SECONDARY));
            for level in ["info", "warning", "error", "debug"] {
                if ui
                    .selectable_label(self.log_level_filter == level, level)
                    .clicked()
                {
                    self.log_level_filter = level.to_string();
                }
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("清除").clicked() {
                    self.logs.write().unwrap().clear();
                }
            });
        });

        ui.add_space(4.0);
        ui.separator();

        let logs = self.logs.read().unwrap();
        let level_priority = |l: &str| match l {
            "debug" => 0,
            "info" => 1,
            "warning" => 2,
            "error" => 3,
            _ => 1,
        };
        let min_level = level_priority(&self.log_level_filter);

        let filtered: Vec<&LogEntry> = logs
            .iter()
            .filter(|e| level_priority(&e.level) >= min_level)
            .collect();

        ScrollArea::vertical()
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .show_rows(ui, 18.0, filtered.len(), |ui, range| {
                for entry in &filtered[range] {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(&entry.time)
                                .small()
                                .color(theme::TEXT_SECONDARY)
                                .font(egui::FontId::monospace(11.0)),
                        );
                        let level_color = match entry.level.as_str() {
                            "error" => theme::RED,
                            "warning" => theme::ORANGE,
                            "debug" => theme::GREY,
                            _ => theme::BLUE,
                        };
                        ui.label(
                            RichText::new(format!("[{}]", entry.level.to_uppercase()))
                                .small()
                                .color(level_color)
                                .font(egui::FontId::monospace(11.0)),
                        );
                        ui.label(
                            RichText::new(&entry.message)
                                .small()
                                .color(theme::TEXT_PRIMARY)
                                .font(egui::FontId::monospace(11.0)),
                        );
                    });
                }
            });
    }

    fn render_settings(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        ScrollArea::vertical().show(ui, |ui| {
            // 通用设置
            card_frame().show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(RichText::new("通用设置").color(theme::TEXT_PRIMARY).strong());
                ui.add_space(8.0);

                egui::Grid::new("general_settings")
                    .num_columns(2)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        ui.label(RichText::new("API 端口:").color(theme::TEXT_SECONDARY));
                        if ui
                            .add(egui::TextEdit::singleline(&mut self.app_state.api_port).desired_width(200.0))
                            .changed()
                        {
                            *self.api_port_for_monitor.write().unwrap() =
                                self.app_state.api_port.clone();
                        }
                        ui.end_row();

                        ui.label(RichText::new("Clash 路径:").color(theme::TEXT_SECONDARY));
                        ui.add(egui::TextEdit::singleline(&mut self.app_state.clash_path).desired_width(300.0));
                        ui.end_row();

                        ui.label(RichText::new("Config 路径:").color(theme::TEXT_SECONDARY));
                        ui.add(egui::TextEdit::singleline(&mut self.app_state.config_path).desired_width(300.0));
                        ui.end_row();

                        ui.label(RichText::new("界面缩放:").color(theme::TEXT_SECONDARY));
                        ui.horizontal(|ui| {
                            if ui.add(egui::Slider::new(&mut self.app_state.ui_scale, 0.8..=2.0).step_by(0.1)).changed() {
                                ctx.set_pixels_per_point(self.app_state.ui_scale);
                            }
                            ui.label(RichText::new(format!("{:.0}%", self.app_state.ui_scale * 100.0)).color(theme::TEXT_SECONDARY));
                        });
                        ui.end_row();
                    });
            });

            ui.add_space(8.0);

            // 延迟测试设置
            card_frame().show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(RichText::new("延迟测试").color(theme::TEXT_PRIMARY).strong());
                ui.add_space(8.0);

                egui::Grid::new("latency_settings")
                    .num_columns(2)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        ui.label(RichText::new("测试 URL:").color(theme::TEXT_SECONDARY));
                        ui.add(
                            egui::TextEdit::singleline(&mut self.app_state.latency_test_url)
                                .desired_width(300.0),
                        );
                        ui.end_row();

                        ui.label(RichText::new("超时 (ms):").color(theme::TEXT_SECONDARY));
                        ui.add(
                            egui::DragValue::new(&mut self.app_state.latency_test_timeout_ms)
                                .range(1000..=30000)
                                .speed(100),
                        );
                        ui.end_row();
                    });
            });

            ui.add_space(8.0);

            // 内核更新
            card_frame().show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(RichText::new("内核更新").color(theme::TEXT_PRIMARY).strong());
                ui.add_space(8.0);

                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("当前版本: {}", self.current_mihomo_version))
                            .color(theme::TEXT_PRIMARY),
                    );
                    let latest = self.latest_mihomo_version.read().unwrap().clone();
                    if !latest.is_empty() && latest != self.current_mihomo_version {
                        ui.label(RichText::new(format!("  →  {}", latest)).color(theme::YELLOW));
                    }
                });

                ui.add_space(4.0);

                let is_updating = *self.is_updating.lock().unwrap();
                ui.horizontal(|ui| {
                    if is_updating {
                        ui.disable();
                    }
                    if ui.button("检查更新").clicked() {
                        self.check_mihomo_update();
                    }
                    let latest = self.latest_mihomo_version.read().unwrap().clone();
                    let has_new = !latest.is_empty() && latest != self.current_mihomo_version;
                    if has_new && ui.button("下载更新").clicked() {
                        self.download_and_update_mihomo();
                    }
                });

                let update_status = self.update_status.read().unwrap().clone();
                if !update_status.is_empty() {
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new(&update_status)
                            .small()
                            .color(status_color(&update_status)),
                    );
                }
            });

            ui.add_space(8.0);

            // 配置编辑器
            card_frame().show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(RichText::new("配置编辑器").color(theme::TEXT_PRIMARY).strong());

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let status_color = status_color(&self.config_editor_status);
                        ui.label(
                            RichText::new(&self.config_editor_status)
                                .small()
                                .color(status_color),
                        );
                        if ui.small_button("保存").clicked() {
                            self.save_config_to_file();
                        }
                        if ui.small_button("重载").clicked() {
                            self.load_config_from_file();
                        }
                    });
                });

                ui.add_space(4.0);

                ScrollArea::vertical()
                    .max_height(400.0)
                    .show(ui, |ui| {
                        ui.add_sized(
                            egui::vec2(ui.available_width(), 380.0),
                            egui::TextEdit::multiline(&mut self.config_content)
                                .font(egui::TextStyle::Monospace)
                                .code_editor(),
                        );
                    });
            });
        });
    }

    // ==================== 业务逻辑 ====================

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
            }
            Err(e) => self.config_editor_status = format!("启动失败: {}", e),
        }
    }

    fn stop_clash(&mut self) {
        if let Some(mut child) = self.clash_process.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.is_running = false;
    }

    fn check_mihomo_update(&self) {
        let client = self.shared_http_client.clone();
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
                Ok(tag) => {
                    *latest.write().unwrap() = tag.clone();
                    *status.write().unwrap() = format!("最新版本: {}", tag);
                }
                Err(e) => {
                    *status.write().unwrap() = format!("检查失败: {}", e);
                }
            }
        });
    }

    fn download_and_update_mihomo(&mut self) {
        {
            let mut updating = self.is_updating.lock().unwrap();
            if *updating {
                return;
            }
            *updating = true;
        }

        let version = self.latest_mihomo_version.read().unwrap().clone();
        if version.is_empty() {
            *self.update_status.write().unwrap() = "请先检查更新".to_string();
            *self.is_updating.lock().unwrap() = false;
            return;
        }

        self.stop_clash();

        let status = self.update_status.clone();
        let is_updating = self.is_updating.clone();
        let clash_path = self.app_state.clash_path.clone();

        let real_clash_path = if clash_path == "clash" || !clash_path.contains('/') {
            Command::new("which")
                .arg(&clash_path)
                .output()
                .ok()
                .and_then(|o| {
                    let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
                    if s.is_empty() { None } else { Some(s) }
                })
                .unwrap_or_else(|| "/usr/local/bin/clash".to_string())
        } else {
            clash_path
        };

        *status.write().unwrap() = "正在下载...".to_string();

        TOKIO_RUNTIME.spawn(async move {
            let result: Result<(), String> = async {
                let url = format!(
                    "https://github.com/MetaCubeX/mihomo/releases/download/{}/mihomo-linux-amd64-v3-{}.gz",
                    version, version
                );

                let resp = reqwest::Client::builder()
                    .timeout(Duration::from_secs(300))
                    .build()
                    .unwrap()
                    .get(&url)
                    .header("User-Agent", "clash-client")
                    .send()
                    .await
                    .map_err(|e| format!("下载失败: {}", e))?;

                if !resp.status().is_success() {
                    return Err(format!("HTTP {}", resp.status()));
                }

                let gz_bytes = resp
                    .bytes()
                    .await
                    .map_err(|e| format!("读取失败: {}", e))?;

                *status.write().unwrap() = "正在解压...".to_string();

                use flate2::read::GzDecoder;
                use std::io::Read;
                let mut decoder = GzDecoder::new(&gz_bytes[..]);
                let mut bin = Vec::new();
                decoder
                    .read_to_end(&mut bin)
                    .map_err(|e| format!("解压失败: {}", e))?;

                let tmp_path = "/tmp/mihomo_update";
                fs::write(tmp_path, &bin)
                    .map_err(|e| format!("写入临时文件失败: {}", e))?;

                Command::new("chmod")
                    .args(["+x", tmp_path])
                    .output()
                    .map_err(|e| format!("chmod 失败: {}", e))?;

                *status.write().unwrap() = "正在安装 (需要授权)...".to_string();

                let install = Command::new("pkexec")
                    .args(["cp", tmp_path, &real_clash_path])
                    .output()
                    .map_err(|e| format!("安装失败: {}", e))?;

                if !install.status.success() {
                    let stderr = String::from_utf8_lossy(&install.stderr);
                    return Err(format!("安装失败: {}", stderr.trim()));
                }

                let _ = fs::remove_file(tmp_path);

                Ok(())
            }
            .await;

            let msg = match result {
                Ok(()) => format!("更新成功 ({})", chrono::Local::now().format("%H:%M:%S")),
                Err(e) => format!("更新失败: {}", e),
            };

            *status.write().unwrap() = msg;
            *is_updating.lock().unwrap() = false;
        });
    }

    fn check_update_complete(&mut self) {
        let status = self.update_status.read().unwrap().clone();
        if status.contains("更新成功") {
            self.current_mihomo_version = detect_mihomo_version(&self.app_state.clash_path);
            *self.update_status.write().unwrap() = format!(
                "已更新到 {} ({})",
                self.current_mihomo_version,
                chrono::Local::now().format("%H:%M:%S")
            );
        }
    }

    fn set_proxy_global(&self, name: String) {
        let port = self.app_state.api_port.clone();
        let client = self.shared_http_client.clone();
        TOKIO_RUNTIME.spawn(async move {
            let url = format!("http://127.0.0.1:{}/proxies/GLOBAL", port);
            let mut map = HashMap::new();
            map.insert("name", name);
            let _ = client.put(url).json(&map).send().await;
        });
    }
}

// --- eframe 实现 ---

impl App for ClashApp {
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, eframe::APP_KEY, &self.app_state);
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut Frame) {
        self.process_latency_results();
        self.check_import_complete();
        self.check_update_complete();

        egui::SidePanel::left("sidebar")
            .min_width(160.0)
            .max_width(180.0)
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                self.render_sidebar(ctx, ui);
            });

        egui::CentralPanel::default().show(ctx, |ui| {
            ui.add_space(4.0);
            match self.current_central_view {
                CentralView::Overview => self.render_overview(ui),
                CentralView::Proxies => self.render_proxy_list(ui),
                CentralView::Connections => self.render_connections(ui),
                CentralView::Logs => self.render_logs(ui),
                CentralView::Settings => self.render_settings(ctx, ui),
            }
        });

        let is_testing = *self.is_testing_all_proxies.lock().unwrap();
        let is_importing = *self.is_importing.lock().unwrap();
        let is_updating = *self.is_updating.lock().unwrap();
        if is_testing || is_importing || is_updating {
            ctx.request_repaint_after(Duration::from_millis(100));
        } else {
            ctx.request_repaint_after(Duration::from_secs(1));
        }
    }
}

fn main() -> Result<(), eframe::Error> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1000.0, 650.0]),
        ..Default::default()
    };

    eframe::run_native(
        "Mihomo 控制面板",
        options,
        Box::new(|cc| Ok(Box::new(ClashApp::new(cc)))),
    )
}
