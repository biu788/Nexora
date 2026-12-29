<p align="center">
  <img src="assets/logo.svg" width="88" height="88" alt="Nexora">
</p>

<h1 align="center">Nexora</h1>

<p align="center">
  <strong>自托管、纯中继的虚拟局域网组网工具</strong>
</p>

<p align="center">
  海内存知己，天涯若比邻。<br>
  跑得快不一定赢，不跌跟头才是成功。
</p>

<p align="center">
  <a href="https://github.com/biu788/Nexora/releases/latest"><img src="https://img.shields.io/github/v/release/biu788/Nexora?label=release&color=526bea" alt="最新版本"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-AGPLv3-108979" alt="AGPL-3.0-only"></a>
</p>

<p align="center"><strong>简体中文</strong> · <a href="README.en.md">English</a></p>

<p align="center">
  <a href="https://github.com/biu788/Nexora/releases/download/v0.5.2/Nexora.0.5.2.zip"><strong>下载客户端</strong></a> ·
  <a href="https://github.com/biu788/Nexora/releases/download/v0.5.2/Nexora.Server.0.5.2.zip"><strong>下载服务端</strong></a> ·
  <a href="#第一次联机">第一次联机</a> ·
  <a href="docs/guide.md">使用手册</a> ·
  <a href="https://github.com/biu788/Nexora/releases">版本记录</a> ·
  <a href="https://github.com/biu788/Nexora/issues">反馈问题</a>
</p>

<p align="center">
  <img src="docs/members.png" width="45%" alt="深色界面，六名玩家的虚拟 IP、延迟、丢包和本机流量">
  &nbsp;
  <img src="docs/manage.png" width="45%" alt="浅色界面，管理员查看成员地址及踢出和封禁操作">
</p>

<p align="center"><sub>成员列表与管理员视图，图中使用示例数据。</sub></p>

## 第一次联机

> [!IMPORTANT]
> **先连接成功，再启动游戏。** 房主和每位玩家都要等 Nexora 右下角显示「已连接」后再打开游戏。若已提前启动游戏，请完全退出游戏，等连接成功后重新启动游戏。

Nexora 是一款用于 Windows x64 的自托管虚拟局域网工具。所有玩家连接同一台中继，就能用虚拟 IP 联机。

| 谁来操作 | 需要准备 | 怎么做 |
| --- | --- | --- |
| 架设中继的人 | `Nexora Server 0.5.2.zip` | 解压运行 `Nexora Server.exe`，让朋友能访问这台机器的 UDP 2304 端口，把服务器地址发给他们。 |
| 每位玩家 | `Nexora 0.5.2.zip` | 解压运行 `Nexora.exe`，输入服务器地址、昵称和约定的密码。点击连接，允许 Windows 创建虚拟网卡。 |
| 游戏房主和其他玩家 | 已连接的 Nexora 客户端 | 确认显示「已连接」后再启动游戏。房主创建局域网房间，其他人搜索房间，或复制房主的虚拟 IP 直连。 |

**中继和游戏房主可以分开。** 比如，中继运行在一台 Windows 云主机上，你在家开游戏房间。朋友在 Nexora 里填云主机地址，在游戏里填你的虚拟 IP，例如 `10.1.0.1`。

服务端默认没有密码。准备通过公网邀请朋友时，先[设置服务器密码](docs/guide.md#设置密码)，把管理员密钥留给管理成员的人。

## 为什么用 Nexora

- **一台中继就能组网。** 每位玩家主动连接中继，玩家之间无需 P2P 打洞。联机质量取决于各自到中继的线路和中继带宽。
- **随进随出。** 默认网段为 `10.1.0.0/24`，默认同时在线上限为 128 人。新成员拿到最小的空闲 IP，离线后地址释放，其他玩家的地址保持不变。
- **游戏中也能看线路。** 每个人到中继的延迟和上行丢包率分别显示。本机面板记录本次连接的流量与实时上下行速度。
- **自己管理房间。** 服务端在托盘运行。管理员可以查看来源 IP、踢出成员或封禁设备。配置、凭据和日志都在程序旁边，无需数据库或平台注册。

<table>
  <tr>
    <td width="50%" align="center"><img src="docs/copy.png" width="88%" alt="成员行右侧的地址复制按钮与复制成功提示"></td>
    <td width="50%" align="center"><img src="docs/settings.png" width="88%" alt="语言、主题和关闭到托盘选项"></td>
  </tr>
  <tr>
    <td align="center"><strong>一键复制地址</strong><br>鼠标移到成员行，点虚拟 IP 旁的复制按钮。</td>
    <td align="center"><strong>收进托盘，继续联机</strong><br>隐藏窗口后暂停动效，保留连接。</td>
  </tr>
</table>

## 常见问题

**朋友也要在路由器上开端口吗？**

普通玩家只需能主动访问中继。中继服务器需要一个所有玩家都能访问的 IPv4 地址或域名，默认使用 UDP 2304。服务端在家用路由器后面时，可能需要端口转发。

**哪些游戏可以用？**

适合通过 IPv4 单播或 UDP 广播联机的游戏。若游戏支持输入 IP，优先尝试游戏房主的虚拟 IP。Nexora 目前不转发组播、二层帧或 IPv4 分片。只依赖这些机制发现房间的游戏可能无法自动搜房。

**谁能看到我的真实 IP？**

普通成员列表只显示虚拟 IP。中继及管理员可查看来源 IP，服务端日志也可能记录昵称和 IP。QUIC 加密每位玩家与中继之间的流量，中继会读取并转发内层数据包。请选择可信的中继。

**能把自己用过的客户端目录直接发给朋友吗？**

请分享原始压缩包。运行过的目录可能包含设备身份、凭据和日志。复制整个目录会让两台电脑共用身份。

更多说明见[更换网段](docs/guide.md#更换网段)、[管理成员](docs/guide.md#管理成员)和[连接排障](docs/guide.md#常见问题)。

## 从源码构建

在 Windows x64 上安装 Rust stable（MSVC 工具链）、Visual Studio C++ 构建工具和 Windows SDK。退出正在运行的便携版，然后在项目根目录执行以下命令。

```sh
cargo xtask
```

打包工具会下载并校验 Wintun 0.14.1，构建客户端和服务端，更新 `portable/` 目录，并在项目根目录生成两个 ZIP。首次构建需要联网。发布包只收录指定程序文件、许可证和依赖清单。

| 路径 | 内容 |
| --- | --- |
| [src](src) | 中继、客户端网络逻辑、通信协议与虚拟网卡 |
| [client](client) · [server](server) | GPUI 客户端和托盘服务端 |
| [xtask](xtask) | Rust 打包工具 |
| [tests](tests) | 局域网集成测试 |

## 参与贡献

反馈联机问题时，请附上两端版本、Windows 版本、游戏名称和复现步骤。说明是连不上中继、搜不到房间，还是进入房间后掉线。公开前请遮盖昵称、地址、设备标识和密钥，不要上传配置文件。

## 致谢与许可

Nexora 使用 [GPUI](https://www.gpui.rs/) 和 [GPUI Component](https://github.com/longbridge/gpui-component) 构建界面，使用 [Quinn](https://github.com/quinn-rs/quinn) 实现 QUIC 通信，通过 [Wintun](https://www.wintun.net/) 创建虚拟网卡。

Copyright © 2026 biu788。Nexora 源码采用 [GNU Affero General Public License v3.0](LICENSE)（`AGPL-3.0-only`）。第三方组件保留各自的许可证。客户端随附的 Wintun 预编译库适用同目录的 `LICENSE.txt`。
