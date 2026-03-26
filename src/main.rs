use eframe::{App, Frame, egui};
use egui::{Align, Color32, Layout, RichText, ScrollArea, Ui};
use std::sync::LazyLock;
use std::collections::HashMap;
use std::fs;
use std::process::{Child, Command};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use tokio::runtime::Runtime;
use tokio::sync::{Semaphore, mpsc};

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
        AllProxies,
        ConfigEditor,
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
        pub previous_upload: u64,
        pub previous_download: u64,
        pub last_update: Instant,
        pub api_connected: bool,
    }

    impl Default for NetworkStats {
        fn default() -> Self {
            Self {
                upload_speed: 0,
                download_speed: 0,
                previous_upload: 0,
                previous_download: 0,
                last_update: Instant::now(),
                api_connected: false,
            }
        }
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
    // 处理 URL-safe base64 和标准 base64，补齐 padding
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
            // 输出格式: "Mihomo Meta v1.19.21 ..." 或 "Clash v1.18.0 ..."
            s.split_whitespace()
                .find(|w| w.starts_with('v'))
                .map(|v| v.to_string())
        })
        .unwrap_or_else(|| "未知".to_string())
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

    api_port_for_monitor: Arc<RwLock<String>>,
    shared_http_client: reqwest::Client,
    is_testing_all_proxies: Arc<Mutex<bool>>,
    _is_testing_latency: Arc<Mutex<bool>>,

    all_proxies_test_status: String,
    proxy_sort_by: ProxySortBy,
    current_central_view: CentralView,

    latency_result_receiver: mpsc::Receiver<ProxyLatencyResult>,
    latency_result_sender: mpsc::Sender<ProxyLatencyResult>,

    subscribe_status: Arc<RwLock<String>>,
    is_importing: Arc<Mutex<bool>>,

    current_mihomo_version: String,
    latest_mihomo_version: Arc<RwLock<String>>,
    update_status: Arc<RwLock<String>>,
    is_updating: Arc<Mutex<bool>>,
}

impl ClashApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        Self::configure_fonts(&cc.egui_ctx);

        let app_state: AppState = if let Some(storage) = cc.storage {
            eframe::get_value(storage, eframe::APP_KEY).unwrap_or_default()
        } else {
            AppState::default()
        };

        let stats = Arc::new(RwLock::new(NetworkStats::default()));
        let dynamic_clash_info = Arc::new(RwLock::new(AppDynamicClashInfo::default()));
        let all_proxies_for_ui = Arc::new(RwLock::new(Vec::new()));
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
            api_port_for_monitor: api_port_for_monitor.clone(),
            shared_http_client,
            is_testing_all_proxies: Arc::new(Mutex::new(false)),
            _is_testing_latency: Arc::new(Mutex::new(false)),
            all_proxies_test_status: "未开始".to_string(),
            proxy_sort_by: ProxySortBy::Name,
            current_central_view: CentralView::AllProxies,
            latency_result_receiver: rx,
            latency_result_sender: tx,
            subscribe_status: Arc::new(RwLock::new(String::new())),
            is_importing: Arc::new(Mutex::new(false)),
            current_mihomo_version,
            latest_mihomo_version: Arc::new(RwLock::new(String::new())),
            update_status: Arc::new(RwLock::new(String::new())),
            is_updating: Arc::new(Mutex::new(false)),
        };

        app.load_config_from_file();

        let monitor_port = api_port_for_monitor.clone();
        let monitor_stats = stats.clone();
        let monitor_info = dynamic_clash_info.clone();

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
                    Self::update_traffic(&client, &base_url, &monitor_stats),
                    Self::update_clash_info(&client, &base_url, &monitor_info),
                );
            }
        });

        app
    }

    // --- 修复：跨平台字体加载 ---
    fn configure_fonts(ctx: &egui::Context) {
        let mut fonts = egui::FontDefinitions::default();
        let system_source = font_kit::source::SystemSource::new();

        // 尝试加载的中文字体列表（涵盖 Linux/Windows/macOS）
        let font_families = [
            "Noto Sans CJK SC",
            "WenQuanYi Micro Hei", // Linux 常见
            "Microsoft YaHei",     // Windows
            "PingFang SC",         // macOS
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
                        println!("Loaded system font: {}", font_name);
                        fonts.font_data.insert(
                            "my_font".to_owned(),
                            egui::FontData::from_owned(font_data.to_vec()).into(),
                        );
                        // 设置为首选字体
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
                        break; // 找到一个就退出
                    }
                }
            }
        }
        // 如果没找到中文字体，egui 将回退到默认字体（中文可能显示方框），但不会崩溃
        ctx.set_fonts(fonts);
    }

    async fn update_traffic(
        client: &reqwest::Client,
        base_url: &str,
        stats: &Arc<RwLock<NetworkStats>>,
    ) {
        let url = format!("{}/connections", base_url);
        match client.get(&url).send().await {
            Ok(resp) if resp.status().is_success() => {
                if let Ok(data) = resp.json::<serde_json::Value>().await {
                    let mut up = 0;
                    let mut down = 0;
                    if let Some(conns) = data["connections"].as_array() {
                        for c in conns {
                            up += c["upload"].as_u64().unwrap_or(0);
                            down += c["download"].as_u64().unwrap_or(0);
                        }
                    }

                    let mut s = stats.write().unwrap();
                    s.api_connected = true;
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

                // 尝试 base64 解码（部分订阅源返回 base64）
                let content = if let Ok(decoded) = base64_decode(&body.trim()) {
                    if decoded.is_empty() || !decoded.is_ascii() {
                        body
                    } else {
                        decoded
                    }
                } else {
                    body
                };

                // 验证是否为有效 YAML
                let mut yaml: serde_yaml::Value =
                    serde_yaml::from_str(&content)
                        .map_err(|e| format!("无效的配置格式: {}", e))?;

                // 清理 default-nameserver：移除非纯 IPv4 的条目（如 "system"、IPv6 地址）
                if let Some(dns) = yaml.get_mut("dns") {
                    if let Some(ns) = dns.get_mut("default-nameserver") {
                        if let Some(arr) = ns.as_sequence_mut() {
                            arr.retain(|v| {
                                if let Some(s) = v.as_str() {
                                    s.parse::<std::net::Ipv4Addr>().is_ok()
                                } else {
                                    false
                                }
                            });
                        }
                    }
                }

                let content = serde_yaml::to_string(&yaml)
                    .map_err(|e| format!("序列化配置失败: {}", e))?;

                // 写入配置文件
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
            // 导入成功后自动重载配置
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

    fn render_sidebar(&mut self, _ctx: &egui::Context, ui: &mut Ui) {
        ui.heading("Clash 控制面板");
        ui.add_space(8.0);

        ui.label(RichText::new("导航").strong().size(13.0));
        ui.add_space(2.0);
        ui.selectable_value(
            &mut self.current_central_view,
            CentralView::AllProxies,
            "🚦 所有节点",
        );
        ui.selectable_value(
            &mut self.current_central_view,
            CentralView::ConfigEditor,
            "📄 配置文件",
        );
        ui.add_space(6.0);
        ui.separator();
        ui.add_space(6.0);

        // 状态卡片
        use humansize::{BINARY, format_size};
        let (api_connected, up_speed, down_speed) = {
            let stats = self.stats.read().unwrap();
            (
                stats.api_connected,
                stats.upload_speed,
                stats.download_speed,
            )
        };

        egui::Frame::NONE
            .fill(ui.visuals().extreme_bg_color)
            .corner_radius(6.0)
            .inner_margin(egui::Margin::same(8))
            .show(ui, |ui| {
                ui.label(RichText::new("状态").strong().size(13.0));
                ui.add_space(4.0);

                ui.horizontal(|ui| {
                    ui.label(if self.is_running {
                        RichText::new("🟢 运行中").color(Color32::from_rgb(76, 175, 80))
                    } else {
                        RichText::new("🔴 已停止").color(Color32::from_rgb(158, 158, 158))
                    });
                    ui.label(if api_connected {
                        RichText::new("🔗 API联通").color(Color32::from_rgb(33, 150, 243))
                    } else {
                        RichText::new("⚠️ API断开").color(Color32::from_rgb(255, 152, 0))
                    });
                });

                ui.add_space(4.0);

                {
                    let info = self.dynamic_clash_info.read().unwrap();
                    ui.horizontal(|ui| {
                        ui.label("模式:");
                        ui.strong(&info.mode);
                    });
                    if info.mode.to_lowercase() == "global" {
                        ui.horizontal(|ui| {
                            ui.label("当前节点:");
                            ui.colored_label(
                                Color32::LIGHT_BLUE,
                                info.current_global_proxy_name.as_deref().unwrap_or("无"),
                            );
                        });
                        ui.horizontal(|ui| {
                            ui.label("延迟:");
                            ui.strong(&info.current_global_proxy_latency);
                        });
                    }
                }

                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("⬆").color(Color32::from_rgb(76, 175, 80)));
                    ui.label(format!("{}/s", format_size(up_speed, BINARY)));
                    ui.add_space(8.0);
                    ui.label(RichText::new("⬇").color(Color32::from_rgb(33, 150, 243)));
                    ui.label(format!("{}/s", format_size(down_speed, BINARY)));
                });
            });

        ui.add_space(8.0);

        // 启动/停止按钮 - 全宽彩色
        let (btn_text, btn_color) = if self.is_running {
            ("⏹️ 停止 Clash", Color32::from_rgb(244, 67, 54))
        } else {
            ("▶️ 启动 Clash", Color32::from_rgb(76, 175, 80))
        };
        let btn = egui::Button::new(RichText::new(btn_text).color(Color32::WHITE))
            .fill(btn_color)
            .min_size(egui::vec2(ui.available_width(), 32.0));
        if ui.add(btn).clicked() {
            if self.is_running {
                self.stop_clash();
            } else {
                self.start_clash();
            }
        }

        ui.add_space(8.0);
        ui.separator();

        ui.collapsing("⚙️ 设置", |ui| {
            ui.label("API 端口:");
            if ui
                .text_edit_singleline(&mut self.app_state.api_port)
                .changed()
            {
                *self.api_port_for_monitor.write().unwrap() = self.app_state.api_port.clone();
            }
            ui.label("Clash 路径:");
            ui.text_edit_singleline(&mut self.app_state.clash_path);
            ui.label("Config 路径:");
            ui.text_edit_singleline(&mut self.app_state.config_path);

            ui.add_space(4.0);
            ui.separator();
            ui.label(RichText::new("内核更新").strong());

            ui.horizontal(|ui| {
                ui.label(format!("当前: {}", self.current_mihomo_version));
                let latest = self.latest_mihomo_version.read().unwrap().clone();
                if !latest.is_empty() && latest != self.current_mihomo_version {
                    ui.label(
                        RichText::new(format!("→ {}", latest))
                            .color(Color32::from_rgb(255, 193, 7)),
                    );
                }
            });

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
                let color = if update_status.contains("成功") || update_status.contains("已更新") {
                    Color32::from_rgb(76, 175, 80)
                } else if update_status.contains("失败") {
                    Color32::from_rgb(244, 67, 54)
                } else {
                    Color32::from_rgb(33, 150, 243)
                };
                ui.label(RichText::new(&update_status).small().color(color));
            }
        });
    }

    fn latency_color(latency_ms: Option<u32>) -> Color32 {
        match latency_ms {
            Some(ms) if ms < 100 => Color32::from_rgb(76, 175, 80),
            Some(ms) if ms < 200 => Color32::from_rgb(139, 195, 74),
            Some(ms) if ms < 500 => Color32::from_rgb(255, 193, 7),
            Some(ms) if ms < 1000 => Color32::from_rgb(255, 152, 0),
            Some(_) => Color32::from_rgb(244, 67, 54),
            None => Color32::from_rgb(158, 158, 158),
        }
    }

    fn proxy_type_color(proxy_type: &str) -> Color32 {
        match proxy_type.to_lowercase().as_str() {
            "ss" | "shadowsocks" => Color32::from_rgb(33, 150, 243),
            "vmess" => Color32::from_rgb(156, 39, 176),
            "trojan" => Color32::from_rgb(233, 30, 99),
            "ssr" => Color32::from_rgb(0, 150, 136),
            "http" | "https" => Color32::from_rgb(121, 85, 72),
            "vless" => Color32::from_rgb(63, 81, 181),
            _ => Color32::from_rgb(96, 125, 139),
        }
    }

    fn render_proxy_list(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.heading("节点列表");
            let testing = *self.is_testing_all_proxies.lock().unwrap();
            if ui
                .add_enabled(!testing, egui::Button::new("🧪 测试延迟"))
                .clicked()
            {
                self.test_all_proxies();
            }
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
                        .desired_width(120.0),
                );
            } else {
                ui.label(&self.all_proxies_test_status);
            }
        });

        ui.horizontal(|ui| {
            ui.label("排序:");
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
        });

        ui.separator();

        let proxies = self.all_proxies_for_ui.read().unwrap();
        let global_name = self
            .dynamic_clash_info
            .read()
            .unwrap()
            .current_global_proxy_name
            .clone();

        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show_rows(ui, 30.0, proxies.len(), |ui, range| {
                for (i, entry) in proxies[range.clone()].iter().enumerate() {
                    let row_idx = range.start + i;
                    let bg = if row_idx % 2 == 0 {
                        Color32::TRANSPARENT
                    } else {
                        Color32::from_rgba_premultiplied(255, 255, 255, 6)
                    };
                    egui::Frame::NONE
                        .fill(bg)
                        .inner_margin(egui::Margin::symmetric(4, 2))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                let is_active =
                                    Some(&entry.details.name) == global_name.as_ref();
                                let name_text = if is_active {
                                    RichText::new(&entry.details.name)
                                        .color(Color32::LIGHT_GREEN)
                                        .strong()
                                } else {
                                    RichText::new(&entry.details.name)
                                        .color(Color32::from_rgb(220, 220, 220))
                                };
                                ui.label(name_text);

                                let type_color =
                                    Self::proxy_type_color(&entry.details.proxy_type);
                                ui.label(
                                    RichText::new(&entry.details.proxy_type)
                                        .small()
                                        .color(type_color),
                                );

                                ui.label(
                                    RichText::new(format!(
                                        "{}:{}",
                                        entry.details.server, entry.details.port
                                    ))
                                    .small()
                                    .color(Color32::from_rgb(170, 170, 170)),
                                );

                                ui.with_layout(
                                    Layout::right_to_left(Align::Center),
                                    |ui| {
                                        let color =
                                            Self::latency_color(entry.latency_ms);
                                        ui.colored_label(
                                            color,
                                            &entry.latency_test_status,
                                        );
                                        if ui.button("Set").clicked() {
                                            self.set_proxy_global(
                                                entry.details.name.clone(),
                                            );
                                        }
                                    },
                                );
                            });
                        });
                }
            });
    }

    fn render_config_editor(&mut self, ui: &mut Ui) {
        // 订阅导入区域
        egui::Frame::NONE
            .fill(ui.visuals().extreme_bg_color)
            .corner_radius(6.0)
            .inner_margin(egui::Margin::same(8))
            .show(ui, |ui| {
                ui.label(RichText::new("📥 订阅导入").strong().size(13.0));
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label("URL:");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.app_state.subscribe_url)
                            .hint_text("输入订阅链接...")
                            .desired_width(ui.available_width() - 80.0),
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
                    let color = if sub_status.contains("成功") {
                        Color32::from_rgb(76, 175, 80)
                    } else if sub_status.contains("失败") || sub_status.contains("不能为空") {
                        Color32::from_rgb(244, 67, 54)
                    } else {
                        Color32::from_rgb(33, 150, 243)
                    };
                    ui.colored_label(color, &sub_status);
                }
            });

        ui.add_space(6.0);

        // 文件操作按钮
        ui.horizontal(|ui| {
            if ui.button("🔄 重载").clicked() {
                self.load_config_from_file();
            }
            if ui.button("💾 保存").clicked() {
                self.save_config_to_file();
            }
            let status_color =
                if self.config_editor_status.contains("成功")
                    || self.config_editor_status.contains("已保存")
                {
                    Color32::from_rgb(76, 175, 80)
                } else if self.config_editor_status.contains("失败") {
                    Color32::from_rgb(244, 67, 54)
                } else {
                    Color32::GRAY
                };
            ui.colored_label(status_color, &self.config_editor_status);
        });

        ScrollArea::vertical().show(ui, |ui| {
            ui.add_sized(
                ui.available_size(),
                egui::TextEdit::multiline(&mut self.config_content)
                    .font(egui::TextStyle::Monospace)
                    .code_editor(),
            );
        });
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

        // 如果正在运行，先停止
        self.stop_clash();

        let status = self.update_status.clone();
        let is_updating = self.is_updating.clone();
        let clash_path = self.app_state.clash_path.clone();

        // 获取实际二进制路径（解析 PATH 中的 "clash"）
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

                // gz 解压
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

                // chmod +x
                Command::new("chmod")
                    .args(["+x", tmp_path])
                    .output()
                    .map_err(|e| format!("chmod 失败: {}", e))?;

                *status.write().unwrap() = "正在安装 (需要授权)...".to_string();

                // pkexec 提权复制
                let install = Command::new("pkexec")
                    .args(["cp", tmp_path, &real_clash_path])
                    .output()
                    .map_err(|e| format!("安装失败: {}", e))?;

                if !install.status.success() {
                    let stderr = String::from_utf8_lossy(&install.stderr);
                    return Err(format!("安装失败: {}", stderr.trim()));
                }

                // 清理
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
            .min_width(220.0)
            .max_width(280.0)
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                self.render_sidebar(ctx, ui);
            });

        egui::CentralPanel::default().show(ctx, |ui| {
            ui.add_space(4.0);
            match self.current_central_view {
                CentralView::AllProxies => self.render_proxy_list(ui),
                CentralView::ConfigEditor => self.render_config_editor(ui),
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
        viewport: egui::ViewportBuilder::default().with_inner_size([900.0, 600.0]),
        ..Default::default()
    };

    // --- 修复：返回值类型 ---
    eframe::run_native(
        "Clash 控制面板 Pro",
        options,
        Box::new(|cc| Ok(Box::new(ClashApp::new(cc)))),
    )
}
