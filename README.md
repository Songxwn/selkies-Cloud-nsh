# Selkies Cloud NSH

`selkies-cloud-nsh` 是 [Selkies Cloud](https://github.com/Songxwn/selkies-Cloud) 的原生客户端，采用 **NSH（Native Shell）** 架构。

## 架构

```text
┌─────────────────────────────────────────────┐
│ Rust process                                 │
│                                              │
│  tao + wry native window                     │
│       │ http://127.0.0.1:<ui>                │
│       ▼                                      │
│  local Axum app server (random loopback port)│
│       │ reqwest (self-signed friendly)       │
│       ▼                                      │
│  Selkies Cloud :8443                         │
│                                              │
│  desktop window                              │
│       │ http://127.0.0.1:<tunnel>            │
│       ▼                                      │
│  local TCP → remote TLS tunnel               │
│       │ wss / https                          │
│       ▼                                      │
│  Selkies Cloud per-desktop proxy :20000+     │
└─────────────────────────────────────────────┘
```

设计要点：

1. **WebView 不直接访问 HTTPS。** 本地 Axum 服务承载 UI，`reqwest` 可选忽略自签证书，完成登录和 API 调用。
2. **桌面流使用本地 TCP → 远端 TLS 隧道。** WebView 打开 `http://127.0.0.1:<随机端口>`，隧道把 HTTP 与 WebSocket 原样转发到服务器为实例分配的 HTTPS 端口，不修改协议、不解析内容。
3. **桌面独立原生窗口。** 管理窗口保留，连接失败不会破坏主界面。
4. **凭据只保存在内存。** 不在磁盘保存 token 或密码；服务器地址与 TLS 校验选项保存到系统配置目录。
5. **UI token。** 本地回环 HTTP 服务使用一次性随机 token，避免同机其他进程直接调用控制接口。

## 功能

- 服务器地址配置、自签证书兼容；
- 本地账号 / AD/LDAP 登录；
- 桌面列表、状态、资源与空闲策略展示；
- 新建桌面（选择有权限的模板）；
- 开机、关机、重启；
- 内嵌原生窗口连接桌面；
- 查看容器日志；
- 10 秒自动刷新。

## 构建

要求 Rust 1.85+。

### Linux

```bash
sudo apt-get install -y libwebkit2gtk-4.1-dev libgtk-3-dev \
  libssl-dev pkg-config libx11-dev libxkbcommon-dev libwayland-dev librsvg2-dev
cargo build --release
```

CI 在 Ubuntu 24.04 上构建，Linux 产物需要 glibc 2.39+ 与 WebKitGTK 4.1。

### Windows

```powershell
cargo build --release
```

需要 WebView2 Runtime（Windows 10/11 通常已内置）。

### macOS

```bash
cargo build --release
```

### GitHub Actions

矩阵全部在 GitHub 编译：

- Linux `x86_64` / `aarch64`
- Windows `x86_64`
- macOS `x86_64` / `aarch64`

## 使用

1. 启动客户端，输入服务器地址（例如 `https://192.168.1.10:8443`）。
2. 自签证书默认不校验；如使用正式证书，勾选「校验服务器 TLS 证书」。
3. 登录后选择桌面，点击「连接桌面」。
4. 桌面在独立窗口打开。

如果服务器在 NAT 后，服务器返回的桌面 URL 可能包含内部主机名；客户端会自动用「服务器地址」中的主机替换主机部分，只保留每实例端口。因此请确保 20000-40000 端口可从客户端访问。

## 配置文件

- Linux: `~/.config/selkies-cloud-nsh/config.json`
- macOS: `~/Library/Application Support/selkies-cloud-nsh/config.json`
- Windows: `%APPDATA%\selkies-cloud-nsh\config.json`

只保存：

```json
{
  "server_url": "https://cloud.example.com:8443",
  "verify_tls": false
}
```

## License

MIT.