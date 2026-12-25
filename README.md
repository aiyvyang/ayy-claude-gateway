# AYY Claude Gateway

Rust 实现的跨平台 Claude Gateway。它在本机提供 Anthropic Messages API，将请求转换为 OpenAI Chat Completions，并通过托盘管理轻量模式、配置和开机自启。

## 当前能力

- Windows、macOS、Linux 单二进制运行
- `POST /v1/messages` 非流式和 SSE 流式转换
- 文本、图片 URL/base64、工具声明、tool use、tool result
- Claude 模型别名到 OpenAI 模型映射
- `GET /v1/models`、`POST /v1/messages/count_tokens`、`HEAD /api/hello`
- Bearer 和 `x-api-key` 本地鉴权
- 轻量模式默认开启，启动后只显示托盘，不打开主窗口
- 当前用户开机自启，不需要管理员权限
- egui 配置窗口和 TOML 配置
- 系统凭据库保存 API key，支持环境变量回退

Claude Desktop 的 Gateway 地址必须提供 Anthropic Messages API。OpenAI Chat Completions 上游需要经过本程序转换。

## 构建

需要 Rust stable。

```powershell
cargo build --release
cargo test
cargo clippy --all-targets --all-features -- -D warnings
```

Windows 发布版使用无控制台子系统。调试时可以运行：

```powershell
cargo run -- --foreground
```

## 配置

默认数据目录为当前用户的 `.ayy-cg`，例如 Windows 为 `C:\Users\ayy\.ayy-cg`。其中包含 `config.toml`、`gateway.db` 和 `logs\gateway.log`。可以使用 `AYY_CLAUDE_GATEWAY_HOME` 或 `--config` 自定义目录和配置文件。

可以复制 [config.example.toml](config.example.toml) 到配置目录后修改：

```toml
[server]
bind = "127.0.0.1"
port = 8000
require_client_key = true

[upstream]
base_url = "http://127.0.0.1:59999/v1"
default_model = "gpt-4o-mini"
timeout_seconds = 180
verify_tls = true

[runtime]
light_mode = true
auto_start = true
close_behavior = "tray"
log_level = "warn"
server_side_auto_mode_checks = false

[models]
"claude-sonnet-4-6" = "gpt-4o-mini"
```

密钥默认保存在 `C:\Users\<当前用户>\.ayy-cg\config.toml` 的 `[credentials]` 区域。也可以使用环境变量覆盖：

```text
AYY_CLAUDE_GATEWAY_API_KEY
AYY_CLAUDE_GATEWAY_UPSTREAM_API_KEY
OPENAI_API_KEY
```

第一次启动会自动生成 Desktop 使用的本地 Gateway key。托盘菜单的配置窗口会显示并提供复制按钮。

## 启动模式

```powershell
# 托盘轻量模式
ayy-claude-gateway.exe --tray

# 前台调试模式
ayy-claude-gateway.exe --foreground

# 指定配置文件
ayy-claude-gateway.exe --tray --config C:\path\config.toml
```

在 Claude Desktop 的 Gateway 配置中填写：

```text
Gateway base URL: http://127.0.0.1:8000
Gateway auth scheme: Bearer
Gateway API key: 本程序生成的 client_api_key
```

基础地址不要加 `/v1`，桌面端会自动请求 `/v1/messages`。

## 桌面和托盘行为

双击程序时显示现代化配置窗口。开机自启使用 `--tray`，启动后只保留托盘和 Gateway。窗口最小化保留在任务栏，关闭按钮默认隐藏到托盘。

`close_behavior` 支持两种值：

```toml
close_behavior = "tray" # 隐藏到托盘
close_behavior = "exit"  # 退出程序
```

托盘菜单支持显示主窗口、概览、轻量模式、开机自启、关闭行为、打开配置目录和退出。轻量模式只改变本程序的窗口和日志行为，不修改已经运行的 Claude Desktop 环境变量。界面采用浅色卡片布局，使用 AYY 品牌图标和分区导航。

## 目录结构

```text
src/main.rs       进程入口和运行模式
src/gateway.rs    Axum HTTP Gateway
src/conversion.rs Anthropic 与 OpenAI 请求/响应转换
src/config.rs     TOML 配置和平台配置路径
src/secrets.rs    系统凭据库和环境变量密钥
src/tray.rs       托盘菜单和 egui 配置窗口
src/autostart.rs  当前用户开机自启
```\n
## Magpie 风格 Gateway 控制台

界面包含概览、Gateway、上游服务、模型路由、Gateway Keys、最近请求、用量统计、运行设置和关于页面。SQLite 保存 Gateway key、请求元数据和 token 统计，日志不保存 prompt、回复正文、工具参数或图片。

当前支持 Gateway key 的生成、鉴权、模型 allowlist、禁用和最近请求展示。Gateway 入口包括 Anthropic Messages、OpenAI Chat Completions 和 OpenAI Responses。
