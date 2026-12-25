use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result};
use eframe::egui::{self, Color32, RichText, Stroke, Vec2};
use tokio::runtime::Runtime;
use tray_icon::{
    Icon, TrayIcon, TrayIconBuilder,
    menu::{Menu, MenuEvent, MenuItem},
};
use uuid::Uuid;

use crate::ui;
use crate::{
    autostart,
    config::{CloseBehavior, Config, RuntimeSecrets},
    gateway::ServerHandle,
    storage::Storage,
    ui::{DashboardSnapshot, KeySummary, RequestSummary},
};

const APP_NAME: &str = "AYY Claude Gateway";
const ICON_BYTES: &[u8] = include_bytes!("../assets/ayy-claude-gateway.png");

pub struct AppController {
    config_path: PathBuf,
    config: Config,
    secrets: RuntimeSecrets,
    storage: Arc<Storage>,
    server: ServerHandle,
    runtime: Runtime,
    foreground: bool,
}

impl AppController {
    pub fn new(
        config_path: PathBuf,
        config: Config,
        secrets: RuntimeSecrets,
        storage: Arc<Storage>,
        server: ServerHandle,
        runtime: Runtime,
        foreground: bool,
    ) -> Result<Self> {
        Ok(Self {
            config_path,
            config,
            secrets,
            storage,
            server,
            runtime,
            foreground,
        })
    }

    pub fn run(self) -> Result<()> {
        let icon = eframe::icon_data::from_png_bytes(ICON_BYTES)
            .ok()
            .map(Arc::new);
        let options = eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_title(APP_NAME)
                .with_app_id("com.ayy.claude-gateway")
                .with_inner_size([900.0, 620.0])
                .with_min_inner_size([760.0, 520.0])
                .with_icon(icon.unwrap_or_default())
                .with_visible(true),
            ..Default::default()
        };
        eframe::run_native(
            APP_NAME,
            options,
            Box::new(move |cc| Ok(Box::new(GatewayApp::new(self, &cc.egui_ctx)))),
        )
        .map_err(|error| anyhow::anyhow!("配置窗口启动失败: {error}"))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Overview,
    Gateway,
    Upstream,
    Models,
    Runtime,
    About,
    Keys,
    Requests,
    Usage,
}

struct GatewayApp {
    config_path: PathBuf,
    config: Config,
    secrets: RuntimeSecrets,
    storage: Arc<Storage>,
    server: Option<ServerHandle>,
    runtime: Runtime,
    _tray: Option<TrayIcon>,
    page: Page,
    status: String,
    address: String,
    endpoint: String,
    upstream_key: String,
    client_key: String,
    show_window: bool,
    first_frame: bool,
    theme_applied: bool,
    force_exit: bool,
    logo: egui::TextureHandle,
    dashboard: DashboardSnapshot,
    request_filter: String,
}

impl GatewayApp {
    fn new(controller: AppController, ctx: &egui::Context) -> Self {
        let address = controller.server.addr.to_string();
        let logo_image = image::load_from_memory(ICON_BYTES)
            .map(|image| image.to_rgba8())
            .unwrap_or_else(|_| {
                image::RgbaImage::from_pixel(1, 1, image::Rgba([30, 111, 220, 255]))
            });
        let logo_size = [logo_image.width() as usize, logo_image.height() as usize];
        let logo_pixels = logo_image.as_raw();
        let logo = ctx.load_texture(
            "ayy-claude-gateway-logo",
            egui::ColorImage::from_rgba_unmultiplied(logo_size, logo_pixels),
            egui::TextureOptions::LINEAR,
        );
        let dashboard = dashboard_snapshot(&controller.storage, &controller.config);
        Self {
            _tray: create_tray().ok(),
            page: Page::Overview,
            endpoint: controller.config.upstream.base_url.clone(),
            upstream_key: controller.secrets.upstream_api_key.clone(),
            client_key: controller.secrets.client_api_key.clone(),
            config_path: controller.config_path,
            config: controller.config,
            secrets: controller.secrets,
            storage: controller.storage,
            server: Some(controller.server),
            runtime: controller.runtime,
            status: "Gateway 正在运行".into(),
            address,
            show_window: controller.foreground,
            first_frame: !controller.foreground,
            theme_applied: false,
            force_exit: false,
            logo,
            dashboard,
            request_filter: String::new(),
        }
    }

    fn refresh_dashboard(&mut self) {
        self.dashboard = dashboard_snapshot(&self.storage, &self.config);
    }

    fn apply_theme(ctx: &egui::Context) {
        let mut visuals = egui::Visuals::light();
        visuals.window_fill = Color32::from_rgb(247, 249, 252);
        visuals.panel_fill = Color32::from_rgb(247, 249, 252);
        visuals.widgets.inactive.bg_fill = Color32::from_rgb(242, 245, 249);
        visuals.widgets.hovered.bg_fill = Color32::from_rgb(229, 239, 252);
        visuals.widgets.active.bg_fill = Color32::from_rgb(30, 111, 220);
        visuals.widgets.active.fg_stroke = Stroke::new(1.0, Color32::WHITE);
        visuals.selection.bg_fill = Color32::from_rgb(30, 111, 220);
        ctx.set_visuals(visuals);
        let mut style = (*ctx.style_of(egui::Theme::Light)).clone();
        style.spacing.item_spacing = Vec2::new(10.0, 10.0);
        style.spacing.button_padding = Vec2::new(14.0, 8.0);
        style.visuals.widgets.noninteractive.corner_radius = egui::CornerRadius::same(10);
        style.visuals.widgets.inactive.corner_radius = egui::CornerRadius::same(8);
        style.visuals.widgets.hovered.corner_radius = egui::CornerRadius::same(8);
        style.visuals.widgets.active.corner_radius = egui::CornerRadius::same(8);
        ctx.set_style_of(egui::Theme::Light, style);
    }

    fn save(&mut self) {
        self.config.upstream.base_url = self.endpoint.trim().to_owned();
        let client_key = if self.client_key.trim().is_empty() {
            if self.secrets.client_api_key.trim().is_empty() {
                format!("local_{}", Uuid::new_v4().simple())
            } else {
                self.secrets.client_api_key.clone()
            }
        } else {
            self.client_key.trim().to_owned()
        };
        self.client_key = client_key.clone();
        let result = if self.upstream_key.trim().is_empty() {
            Ok(())
        } else {
            self.config.credentials.upstream_api_key = self.upstream_key.trim().to_owned();
            Ok(())
        };
        if result.is_ok() {
            self.config.credentials.gateway_api_key = client_key.clone();
        }
        let result = result.and_then(|_| self.config.save(&self.config_path));
        match result {
            Ok(()) => {
                self.secrets.upstream_api_key = self.upstream_key.trim().to_owned();
                self.secrets.client_api_key = self.client_key.trim().to_owned();
                self.status = "配置已保存，重启 Gateway 后生效".into();
                if let Ok(executable) = std::env::current_exe() {
                    let _ = autostart::set_enabled(
                        &executable,
                        &self.config_path,
                        self.config.runtime.auto_start,
                    );
                }
            }
            Err(error) => self.status = format!("保存失败: {error:#}"),
        }
    }

    fn show_window(&mut self, ctx: &egui::Context) {
        self.show_window = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }

    fn hide_to_tray(&mut self, ctx: &egui::Context) {
        self.show_window = false;
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
    }

    fn request_exit(&mut self, ctx: &egui::Context) {
        self.force_exit = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn handle_tray_events(&mut self, ctx: &egui::Context) {
        while let Ok(event) = MenuEvent::receiver().try_recv() {
            match event.id.as_ref() {
                "show-window" | "overview" => {
                    self.page = if event.id.as_ref() == "overview" {
                        Page::Overview
                    } else {
                        self.page
                    };
                    self.show_window(ctx);
                }
                "toggle-light" => {
                    self.config.runtime.light_mode = !self.config.runtime.light_mode;
                    self.status = if self.config.runtime.light_mode {
                        "已开启轻量模式".into()
                    } else {
                        "已关闭轻量模式".into()
                    };
                    let _ = self.config.save(&self.config_path);
                }
                "toggle-autostart" => {
                    self.config.runtime.auto_start = !self.config.runtime.auto_start;
                    if let Ok(executable) = std::env::current_exe() {
                        match autostart::set_enabled(
                            &executable,
                            &self.config_path,
                            self.config.runtime.auto_start,
                        ) {
                            Ok(()) => {
                                self.status = if self.config.runtime.auto_start {
                                    "已启用开机自启".into()
                                } else {
                                    "已关闭开机自启".into()
                                }
                            }
                            Err(error) => self.status = format!("自启设置失败: {error:#}"),
                        }
                    }
                    let _ = self.config.save(&self.config_path);
                }
                "close-tray" => {
                    self.config.runtime.close_behavior = CloseBehavior::Tray;
                    let _ = self.config.save(&self.config_path);
                }
                "close-exit" => {
                    self.config.runtime.close_behavior = CloseBehavior::Exit;
                    let _ = self.config.save(&self.config_path);
                }
                "open-config-dir" => open_path(self.config_path.parent()),
                "quit" => self.request_exit(ctx),
                _ => {}
            }
        }
    }

    fn handle_close_request(&mut self, ctx: &egui::Context) {
        let close_requested = ctx.input(|input| input.viewport().close_requested());
        if !close_requested || self.force_exit {
            return;
        }
        match self.config.runtime.close_behavior {
            CloseBehavior::Tray => {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.hide_to_tray(ctx);
            }
            CloseBehavior::Exit => self.force_exit = true,
        }
    }

    fn card<R>(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui) -> R) -> R {
        egui::Frame::group(ui.style())
            .fill(Color32::WHITE)
            .stroke(Stroke::new(1.0, Color32::from_rgb(229, 233, 240)))
            .corner_radius(egui::CornerRadius::same(14))
            .inner_margin(egui::Margin::same(18))
            .show(ui, add_contents)
            .inner
    }

    fn stat_card(&self, ui: &mut egui::Ui, label: &str, value: &str, accent: Color32) {
        Self::card(ui, |ui| {
            ui.label(
                RichText::new(label)
                    .size(12.0)
                    .color(Color32::from_rgb(110, 121, 137)),
            );
            ui.add_space(4.0);
            ui.label(RichText::new(value).size(20.0).strong().color(accent));
        });
    }

    fn navigation(&mut self, ui: &mut egui::Ui) {
        ui.add_space(16.0);
        ui.horizontal(|ui| {
            ui.add(egui::Image::from_texture(&self.logo).fit_to_exact_size(Vec2::splat(38.0)));
            ui.vertical(|ui| {
                ui.label(
                    RichText::new(APP_NAME)
                        .strong()
                        .size(15.0)
                        .color(Color32::from_rgb(25, 45, 70)),
                );
                ui.label(
                    RichText::new("Local inference gateway")
                        .size(10.0)
                        .color(Color32::from_rgb(120, 132, 150)),
                );
            });
        });
        ui.add_space(24.0);
        ui.label(
            RichText::new("工作台")
                .size(11.0)
                .color(Color32::from_rgb(135, 146, 160)),
        );
        ui.add_space(6.0);
        for (page, label) in [
            (Page::Overview, "概览"),
            (Page::Gateway, "Gateway"),
            (Page::Upstream, "上游服务"),
            (Page::Models, "模型路由"),
            (Page::Keys, "Gateway Keys"),
            (Page::Requests, "最近请求"),
            (Page::Usage, "用量统计"),
            (Page::Runtime, "运行设置"),
            (Page::About, "关于"),
        ] {
            let selected = self.page == page;
            let button = egui::Button::new(RichText::new(label).size(13.0).color(if selected {
                Color32::from_rgb(20, 85, 170)
            } else {
                Color32::from_rgb(65, 78, 96)
            }))
            .fill(if selected {
                Color32::from_rgb(227, 239, 255)
            } else {
                Color32::TRANSPARENT
            })
            .stroke(Stroke::NONE)
            .corner_radius(egui::CornerRadius::same(8));
            if ui.add_sized([178.0, 38.0], button).clicked() {
                self.page = page;
            }
        }
        ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
            ui.label(
                RichText::new("v0.1.0")
                    .size(10.0)
                    .color(Color32::from_rgb(145, 154, 167)),
            );
        });
    }

    fn header(&self, ui: &mut egui::Ui, title: &str) {
        ui.horizontal(|ui| {
            ui.heading(
                RichText::new(title)
                    .size(23.0)
                    .strong()
                    .color(Color32::from_rgb(25, 45, 70)),
            );
            ui.add_space(12.0);
            ui.label(
                RichText::new("● 运行中")
                    .size(12.0)
                    .color(Color32::from_rgb(35, 145, 95)),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    RichText::new(&self.status)
                        .size(11.0)
                        .color(Color32::from_rgb(110, 121, 137)),
                );
            });
        });
        ui.add_space(18.0);
    }

    fn overview_page(&mut self, ui: &mut egui::Ui) {
        self.header(ui, "概览");
        ui.columns(3, |columns| {
            self.stat_card(
                &mut columns[0],
                "Gateway 状态",
                "运行中",
                Color32::from_rgb(35, 145, 95),
            );
            self.stat_card(
                &mut columns[1],
                "监听地址",
                &self.address,
                Color32::from_rgb(30, 111, 220),
            );
            self.stat_card(
                &mut columns[2],
                "默认模型",
                &self.config.upstream.default_model,
                Color32::from_rgb(110, 76, 180),
            );
        });
        ui.add_space(14.0);
        Self::card(ui, |ui| {
            ui.label(RichText::new("运行状态").size(15.0).strong());
            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                status_badge(ui, "轻量模式", self.config.runtime.light_mode);
                status_badge(ui, "开机自启", self.config.runtime.auto_start);
                status_badge(
                    ui,
                    "关闭到托盘",
                    self.config.runtime.close_behavior == CloseBehavior::Tray,
                );
            });
        });
        ui.add_space(14.0);
        Self::card(ui, |ui| {
            ui.label(RichText::new("快捷操作").size(15.0).strong());
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if ui.button("打开 Gateway 配置").clicked() {
                    self.page = Page::Gateway;
                }
                if ui.button("测试连接").clicked() {
                    self.status = "连接测试将在保存后执行".into();
                }
                if ui.button("复制 Desktop 配置").clicked() {
                    ui.ctx().copy_text(format!(
                        "http://{}:{}\nBearer\n{}",
                        self.config.server.bind, self.config.server.port, self.client_key
                    ));
                    self.status = "Desktop 配置已复制".into();
                }
                if ui.button("隐藏到托盘").clicked() {
                    self.hide_to_tray(ui.ctx());
                }
            });
        });
    }

    fn gateway_page(&mut self, ui: &mut egui::Ui) {
        self.header(ui, "Gateway");
        Self::card(ui, |ui| {
            ui.label(RichText::new("本地监听").size(15.0).strong());
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.label("监听地址");
                ui.label(format!(
                    "{}:{}",
                    self.config.server.bind, self.config.server.port
                ));
            });
            ui.horizontal(|ui| {
                ui.label("鉴权");
                ui.label(if self.config.server.require_client_key {
                    "Bearer / x-api-key"
                } else {
                    "关闭"
                });
            });
            ui.horizontal(|ui| {
                ui.label("Desktop Gateway key");
                ui.add(egui::TextEdit::singleline(&mut self.client_key));
                if ui.button("复制").clicked() {
                    ui.ctx().copy_text(self.client_key.clone());
                }
            });
        });
    }

    fn upstream_page(&mut self, ui: &mut egui::Ui) {
        self.header(ui, "上游服务");
        Self::card(ui, |ui| {
            ui.label(RichText::new("OpenAI-compatible 上游").size(15.0).strong());
            ui.add_space(10.0);
            labeled_text(ui, "Base URL", &mut self.endpoint, false);
            labeled_text(ui, "API key", &mut self.upstream_key, true);
            labeled_text(
                ui,
                "默认模型",
                &mut self.config.upstream.default_model,
                false,
            );
            ui.horizontal(|ui| {
                ui.label("请求超时");
                ui.add(
                    egui::DragValue::new(&mut self.config.upstream.timeout_seconds).range(1..=3600),
                );
                ui.label("秒");
            });
            ui.checkbox(&mut self.config.upstream.verify_tls, "校验 TLS 证书");
            ui.add_space(10.0);
            if ui.button("保存上游配置").clicked() {
                self.save();
            }
        });
    }

    fn models_page(&mut self, ui: &mut egui::Ui) {
        self.header(ui, "模型映射");
        Self::card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Claude 模型别名").strong());
                ui.label(RichText::new("上游模型").strong());
            });
            ui.separator();
            let mut remove = None;
            for (alias, target) in &mut self.config.models {
                ui.horizontal(|ui| {
                    ui.add_sized([210.0, 28.0], egui::Label::new(alias));
                    ui.add_sized([250.0, 28.0], egui::TextEdit::singleline(target));
                    if ui.small_button("删除").clicked() {
                        remove = Some(alias.clone());
                    }
                });
            }
            if let Some(alias) = remove {
                self.config.models.remove(&alias);
            }
            if ui.button("+ 添加模型映射").clicked() {
                self.config.models.insert(
                    "claude-sonnet-4-6".into(),
                    self.config.upstream.default_model.clone(),
                );
            }
            ui.add_space(10.0);
            if ui.button("保存模型映射").clicked() {
                self.save();
            }
        });
    }

    fn keys_page(&mut self, ui: &mut egui::Ui) {
        self.header(ui, "Gateway Keys");
        Self::card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("本地网关密钥").size(15.0).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("+ 生成密钥").clicked() {
                        let secret = format!("local_{}", Uuid::new_v4().simple());
                        let id = format!("key_{}", Uuid::new_v4().simple());
                        let now = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|value| value.as_secs() as i64)
                            .unwrap_or_default();
                        match self
                            .storage
                            .upsert_key(&id, "Gateway Key", &secret, &[], now)
                        {
                            Ok(()) => {
                                ui.ctx().copy_text(secret.clone());
                                self.status = format!("密钥已生成并复制: {secret}");
                                self.refresh_dashboard();
                            }
                            Err(error) => self.status = format!("生成密钥失败: {error:#}"),
                        }
                    }
                });
            });
            ui.label(
                RichText::new(
                    "每枚 key 可独立限制模型并统计请求、token 和错误。密钥明文只在创建时展示。",
                )
                .size(12.0)
                .color(Color32::from_rgb(110, 121, 137)),
            );
            ui.add_space(12.0);
            if self.dashboard.keys.is_empty() {
                empty_state(
                    ui,
                    "当前还没有独立 Gateway key",
                    "保存现有 Desktop key 后会显示默认密钥。",
                );
            } else {
                let mut disable_key = None;
                for key in &self.dashboard.keys {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&key.name).strong());
                        status_badge(ui, if key.enabled { "启用" } else { "已禁用" }, key.enabled);
                        ui.label(format!(
                            "{} 请求 · {} tokens",
                            key.requests,
                            key.input_tokens + key.output_tokens
                        ));
                        if key.enabled && ui.small_button("禁用").clicked() {
                            disable_key = Some(key.id.clone());
                        }
                    });
                    ui.separator();
                }
                if let Some(id) = disable_key {
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|value| value.as_secs() as i64)
                        .unwrap_or_default();
                    let _ = self.storage.set_key_enabled(&id, false, now);
                    self.refresh_dashboard();
                }
            }
        });
    }

    fn requests_page(&mut self, ui: &mut egui::Ui) {
        self.header(ui, "最近请求");
        Self::card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label("筛选");
                ui.add_sized(
                    [300.0, 28.0],
                    egui::TextEdit::singleline(&mut self.request_filter)
                        .hint_text("模型、key、协议或状态"),
                );
                ui.label(format!("{} 条记录", self.dashboard.requests.len()));
            });
            ui.add_space(10.0);
            if self.dashboard.requests.is_empty() {
                empty_state(
                    ui,
                    "暂无请求记录",
                    "Gateway 处理请求后，最近请求会出现在这里。",
                );
                return;
            }
            egui::Grid::new("recent-requests")
                .striped(true)
                .min_col_width(72.0)
                .show(ui, |ui| {
                    for heading in [
                        "时间", "协议", "Key", "模型", "上游", "状态", "延迟", "Tokens",
                    ] {
                        ui.label(RichText::new(heading).strong());
                    }
                    ui.end_row();
                    let filter = self.request_filter.to_lowercase();
                    for request in self
                        .dashboard
                        .requests
                        .iter()
                        .filter(|request| {
                            filter.is_empty()
                                || format!(
                                    "{} {} {} {} {}",
                                    request.protocol,
                                    request.key,
                                    request.model,
                                    request.upstream,
                                    request.status
                                )
                                .to_lowercase()
                                .contains(&filter)
                        })
                        .take(100)
                    {
                        ui.label(&request.time);
                        ui.label(&request.protocol);
                        ui.label(&request.key);
                        ui.label(&request.model);
                        ui.label(&request.upstream);
                        let status_color = if request.status < 400 {
                            Color32::from_rgb(35, 145, 95)
                        } else if request.status < 500 {
                            Color32::from_rgb(190, 120, 25)
                        } else {
                            Color32::from_rgb(205, 65, 65)
                        };
                        ui.label(RichText::new(request.status.to_string()).color(status_color));
                        ui.label(format!("{} ms", request.latency_ms));
                        ui.label(format!(
                            "{} / {}",
                            request.input_tokens, request.output_tokens
                        ));
                        ui.end_row();
                    }
                });
        });
    }

    fn usage_page(&mut self, ui: &mut egui::Ui) {
        self.header(ui, "用量统计");
        ui.columns(3, |columns| {
            self.stat_card(
                &mut columns[0],
                "今天",
                &format!("{} tokens", self.dashboard.usage.today_tokens),
                Color32::from_rgb(30, 111, 220),
            );
            self.stat_card(
                &mut columns[1],
                "7 天",
                &format!("{} tokens", self.dashboard.usage.week_tokens),
                Color32::from_rgb(110, 76, 180),
            );
            self.stat_card(
                &mut columns[2],
                "30 天",
                &format!("{} tokens", self.dashboard.usage.month_tokens),
                Color32::from_rgb(35, 145, 95),
            );
        });
        ui.add_space(14.0);
        Self::card(ui, |ui| {
            ui.label(RichText::new("请求概览").size(15.0).strong());
            ui.add_space(10.0);
            usage_row(
                ui,
                "今日请求",
                self.dashboard.request_count_today.to_string(),
                self.dashboard.request_count_today > 0,
            );
            usage_row(
                ui,
                "今日错误",
                self.dashboard.error_count_today.to_string(),
                self.dashboard.error_count_today == 0,
            );
            usage_row(
                ui,
                "平均延迟",
                format!("{} ms", self.dashboard.average_latency_ms),
                true,
            );
            usage_row(
                ui,
                "今日成本",
                format!("${:.4}", self.dashboard.usage.today_cost),
                true,
            );
        });
        ui.add_space(14.0);
        Self::card(ui, |ui| {
            ui.label(RichText::new("模型排行").size(15.0).strong());
            ui.add_space(10.0);
            if self.dashboard.models.is_empty() {
                empty_state(ui, "暂无模型统计", "模型请求产生后会在这里汇总。");
            } else {
                for model in &self.dashboard.models {
                    ui.horizontal(|ui| {
                        ui.label(&model.id);
                        ui.label(
                            RichText::new(format!("{} · {}", model.protocol, model.upstream))
                                .color(Color32::from_rgb(110, 121, 137)),
                        );
                    });
                }
            }
        });
    }

    fn runtime_page(&mut self, ui: &mut egui::Ui) {
        self.header(ui, "运行设置");
        Self::card(ui, |ui| {
            ui.label(RichText::new("启动和窗口").size(15.0).strong());
            ui.add_space(10.0);
            ui.checkbox(&mut self.config.runtime.light_mode, "轻量模式");
            ui.checkbox(&mut self.config.runtime.auto_start, "开机自启");
            ui.horizontal(|ui| {
                ui.label("关闭窗口行为");
                egui::ComboBox::from_id_salt("close-behavior")
                    .selected_text(match self.config.runtime.close_behavior {
                        CloseBehavior::Tray => "隐藏到托盘",
                        CloseBehavior::Exit => "退出程序",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut self.config.runtime.close_behavior,
                            CloseBehavior::Tray,
                            "隐藏到托盘",
                        );
                        ui.selectable_value(
                            &mut self.config.runtime.close_behavior,
                            CloseBehavior::Exit,
                            "退出程序",
                        );
                    });
            });
            ui.horizontal(|ui| {
                ui.label("日志级别");
                egui::ComboBox::from_id_salt("log-level")
                    .selected_text(&self.config.runtime.log_level)
                    .show_ui(ui, |ui| {
                        for level in ["error", "warn", "info", "debug"] {
                            ui.selectable_value(
                                &mut self.config.runtime.log_level,
                                level.into(),
                                level,
                            );
                        }
                    });
            });
            ui.add_space(10.0);
            if ui.button("保存运行设置").clicked() {
                self.save();
            }
            ui.horizontal(|ui| {
                if ui.button("打开配置目录").clicked() {
                    open_path(self.config_path.parent());
                }
                if ui.button("打开日志目录").clicked() {
                    open_path(self.config_path.parent());
                }
            });
        });
    }

    fn about_page(&self, ui: &mut egui::Ui) {
        self.header(ui, "关于");
        Self::card(ui, |ui| {
            ui.add(egui::Image::from_texture(&self.logo).fit_to_exact_size(Vec2::splat(110.0)));
            ui.add_space(10.0);
            ui.label(RichText::new(APP_NAME).size(20.0).strong());
            ui.label("跨平台 Claude Messages Gateway");
            ui.label("Rust + Axum + egui + tray-icon");
            ui.add_space(12.0);
            ui.label(RichText::new("将 Claude Messages API 转换为 OpenAI Chat Completions。支持流式响应、工具调用、图片和模型映射。").color(Color32::from_rgb(100, 112, 130)));
        });
    }
}

impl eframe::App for GatewayApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if !self.theme_applied {
            self.theme_applied = true;
            Self::apply_theme(&ctx);
        }
        if self.first_frame {
            self.first_frame = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        }
        self.handle_tray_events(&ctx);
        self.refresh_dashboard();
        self.handle_close_request(&ctx);
        if !self.show_window && !self.force_exit {
            ctx.request_repaint_after(Duration::from_millis(300));
            return;
        }
        if self.force_exit {
            if let Some(server) = self.server.take() {
                self.runtime.block_on(server.shutdown());
            }
            return;
        }
        egui::Panel::left("navigation")
            .resizable(false)
            .default_size(210.0)
            .show(ui, |ui| self.navigation(ui));
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| match self.page {
                    Page::Overview => self.overview_page(ui),
                    Page::Gateway => self.gateway_page(ui),
                    Page::Upstream => self.upstream_page(ui),
                    Page::Models => self.models_page(ui),
                    Page::Keys => self.keys_page(ui),
                    Page::Requests => self.requests_page(ui),
                    Page::Usage => self.usage_page(ui),
                    Page::Runtime => self.runtime_page(ui),
                    Page::About => self.about_page(ui),
                });
        });
    }
}

fn empty_state(ui: &mut egui::Ui, title: &str, detail: &str) {
    ui.vertical_centered(|ui| {
        ui.add_space(20.0);
        ui.label(
            RichText::new(title)
                .size(15.0)
                .strong()
                .color(Color32::from_rgb(65, 78, 96)),
        );
        ui.label(
            RichText::new(detail)
                .size(12.0)
                .color(Color32::from_rgb(125, 135, 148)),
        );
        ui.add_space(20.0);
    });
}

fn usage_row(ui: &mut egui::Ui, label: &str, value: String, healthy: bool) {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(RichText::new(value).strong().color(if healthy {
                Color32::from_rgb(35, 145, 95)
            } else {
                Color32::from_rgb(205, 65, 65)
            }));
        });
    });
    ui.separator();
}

fn dashboard_snapshot(storage: &Storage, config: &Config) -> DashboardSnapshot {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_secs() as i64)
        .unwrap_or_default();
    let stats = storage.summary_since(now - 86_400).unwrap_or_default();
    let keys = storage
        .list_keys()
        .unwrap_or_default()
        .into_iter()
        .map(|key| KeySummary {
            id: key.id,
            name: key.name,
            enabled: key.enabled,
            models: key.models.len(),
            requests: 0,
            input_tokens: 0,
            output_tokens: 0,
        })
        .collect();
    let requests = storage
        .recent_requests(100)
        .unwrap_or_default()
        .into_iter()
        .map(|request| RequestSummary {
            id: request.id,
            time: request.created_at.to_string(),
            protocol: request.client_protocol,
            key: request.gateway_key_id,
            model: request.requested_model,
            upstream: request.upstream_id,
            status: request.status_code,
            latency_ms: request.latency_ms,
            input_tokens: request.input_tokens,
            output_tokens: request.output_tokens,
            stream: request.stream,
            error: request.error_message,
        })
        .collect();
    DashboardSnapshot {
        gateway_online: true,
        active_upstreams: 1,
        model_count: config.models.len(),
        request_count_today: stats.requests,
        error_count_today: stats.errors,
        input_tokens_today: stats.input_tokens,
        output_tokens_today: stats.output_tokens,
        average_latency_ms: stats.average_latency_ms,
        models: config
            .models
            .iter()
            .map(|(id, upstream)| ui::ModelSummary {
                id: id.clone(),
                upstream: upstream.clone(),
                protocol: "openai_chat".into(),
                enabled: true,
            })
            .collect(),
        keys,
        requests,
        usage: ui::UsageSummary {
            today_tokens: stats.input_tokens + stats.output_tokens,
            ..Default::default()
        },
    }
}

fn labeled_text(ui: &mut egui::Ui, label: &str, value: &mut String, secret: bool) {
    ui.horizontal(|ui| {
        ui.label(label);
        let editor = egui::TextEdit::singleline(value).desired_width(470.0);
        if secret {
            ui.add(editor.password(true));
        } else {
            ui.add(editor);
        }
    });
}

fn status_badge(ui: &mut egui::Ui, label: &str, enabled: bool) {
    let color = if enabled {
        Color32::from_rgb(35, 145, 95)
    } else {
        Color32::from_rgb(145, 154, 167)
    };
    ui.label(RichText::new(format!("● {label}")).size(12.0).color(color));
}

fn create_tray() -> Result<TrayIcon> {
    let icon = tray_icon_from_png()?;
    let menu = Menu::new();
    for (id, text) in [
        ("show-window", "显示主窗口"),
        ("overview", "概览"),
        ("toggle-light", "切换轻量模式"),
        ("toggle-autostart", "切换开机自启"),
        ("close-tray", "关闭行为：隐藏到托盘"),
        ("close-exit", "关闭行为：退出程序"),
        ("open-config-dir", "打开配置目录"),
        ("quit", "退出"),
    ] {
        menu.append(&MenuItem::with_id(id, text, true, None))?;
    }
    Ok(TrayIconBuilder::new()
        .with_icon(icon)
        .with_menu(Box::new(menu))
        .with_tooltip(APP_NAME)
        .build()?)
}

#[allow(clippy::chunks_exact_to_as_chunks)]
fn tray_icon_from_png() -> Result<Icon> {
    let image = image::load_from_memory(ICON_BYTES)
        .context("加载 AYY 图标失败")?
        .resize_exact(64, 64, image::imageops::FilterType::Lanczos3)
        .to_rgba8();
    let mut rgba = image.into_raw();
    for pixel in rgba.chunks_exact_mut(4) {
        if pixel[0] > 245 && pixel[1] > 245 && pixel[2] > 245 {
            pixel[3] = 0;
        }
    }
    Ok(Icon::from_rgba(rgba, 64, 64)?)
}

fn open_path(path: Option<&Path>) {
    let Some(path) = path else {
        return;
    };
    #[cfg(target_os = "windows")]
    let _ = std::process::Command::new("explorer").arg(path).spawn();
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(path).spawn();
    #[cfg(target_os = "linux")]
    let _ = std::process::Command::new("xdg-open").arg(path).spawn();
}
